use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn run(workspace: &Path, arguments: &[&str]) -> Output {
    let path = std::env::join_paths(
        std::iter::once(workspace.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_dotm"))
        .args(arguments)
        .current_dir(workspace)
        .env("PATH", path)
        .env("XDG_CACHE_HOME", workspace.join("cache"))
        .env("XDG_CONFIG_HOME", workspace.join("config"))
        .output()
        .unwrap()
}

#[test]
fn ssh_uses_current_address_and_package_and_reports_each_target() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    fs::create_dir(workspace.join("hosts")).unwrap();
    fs::write(workspace.join("hosts/lab.rb"), "# empty configuration\n").unwrap();
    fs::write(workspace.join("hosts/denied.rb"), "# empty configuration\n").unwrap();
    fs::write(
        workspace.join("ssh"),
        r#"#!/usr/bin/env ruby
require 'json'
require 'digest'
File.write('ssh-argv.json', JSON.generate(ARGV))
host = ARGV[ARGV.index('--') + 1]
if host == 'denied'
  warn 'sudo: a password is required'
  exit 1
end
header = JSON.parse(STDIN.gets)
bytes = STDIN.read
exit 19 unless header['bundle_size'] == bytes.bytesize && header['expect_sha256'] == Digest::SHA256.hexdigest(bytes)
puts File.read('target-report.json')
"#,
    )
    .unwrap();
    fs::set_permissions(workspace.join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();

    let built = run(workspace, &["build", "--host", "lab"]);
    assert!(built.status.success(), "{built:?}");
    let build: Value = serde_json::from_slice(&built.stdout).unwrap();
    let mut target = serde_json::json!({
        "schema_version": 1,
        "command": "plan",
        "hosts": [{
            "host": "lab", "status": "complete", "exit_code": 0,
            "bundle_sha256": build["sha256"],
            "workspace_fingerprint": build["workspace_fingerprint"],
            "changes": [], "delete_candidates": [], "actions": [],
            "incomplete_reasons": [], "errors": [],
            "will_bind": true,
        }]
    });
    let target_path = workspace.join("target-report.json");
    fs::write(&target_path, target.to_string()).unwrap();
    let addresses = workspace.join("hosts.rb");
    fs::write(
        &addresses,
        "puts 'mapping log'\nhost 'lab', ip: '192.0.2.20'\n",
    )
    .unwrap();
    let output = run(workspace, &["plan", "--host", "lab", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("mapping log"));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report, target);
    let argv: Vec<String> =
        serde_json::from_slice(&fs::read(workspace.join("ssh-argv.json")).unwrap()).unwrap();
    assert_eq!(&argv[..5], ["-T", "-o", "HostName=192.0.2.20", "--", "lab"]);
    let remote = argv[5..].join(" ");
    assert_eq!(remote, "/usr/bin/dotm plan --bundle - --json");
    assert!(!remote.contains(build["sha256"].as_str().unwrap()));

    fs::remove_file(&addresses).unwrap();
    let output = run(
        workspace,
        &[
            "plan", "--host", "lab", "--host", "denied", "--sudo", "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("a password is required"));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["hosts"][0], target["hosts"][0]);
    assert_eq!(report["hosts"][1]["host"], "denied");
    assert_eq!(report["hosts"][1]["exit_code"], 1);
    assert!(report["hosts"][1]["bundle_sha256"].is_null());
    let argv: Vec<String> =
        serde_json::from_slice(&fs::read(workspace.join("ssh-argv.json")).unwrap()).unwrap();
    assert_eq!(&argv[..3], ["-T", "--", "denied"]);
    assert_eq!(
        argv[3..].join(" "),
        "sudo -n -- /usr/bin/dotm plan --bundle - --json"
    );

    let mut wrong_status = target.clone();
    wrong_status["hosts"][0]["status"] = Value::String("failed".into());
    fs::write(&target_path, wrong_status.to_string()).unwrap();
    let output = run(workspace, &["plan", "--host", "lab", "--json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");

    target["hosts"][0]["bundle_sha256"] = Value::String("different".into());
    fs::write(target_path, target.to_string()).unwrap();
    let output = run(workspace, &["plan", "--host", "lab", "--json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["hosts"][0]["bundle_sha256"].is_null());
}
