#[path = "support/build_report.rs"]
mod build_report;

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn dotm(workspace: &Path, arguments: &[&str]) -> Command {
    let path = std::env::join_paths(
        std::iter::once(workspace.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .args(arguments)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .env("PATH", path)
        .env("XDG_CACHE_HOME", workspace.join("cache"))
        .env("XDG_CONFIG_HOME", workspace.join("config"));
    command
}

fn run(workspace: &Path, arguments: &[&str]) -> Output {
    dotm(workspace, arguments).output().unwrap()
}

#[test]
fn sshd_uses_and_validates_the_resolved_port_list() {
    use dotm::build::{FileData, PortValue, evaluate};
    let root = tempfile::tempdir().unwrap();
    let host = root.path().join("hosts/lab.rb");
    fs::create_dir(host.parent().unwrap()).unwrap();
    fs::write(
        &host,
        "port :sshd, [2222, 22, 2222]\nuse_module 'network/sshd'",
    )
    .unwrap();
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    let config = result
        .declarations
        .iter()
        .find(|d| d.arguments == ["/etc/ssh/sshd_config"])
        .unwrap();
    assert_eq!(
        config.attributes["package_config"],
        serde_json::json!({"package": "openssh", "service": "sshd.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!config.attributes.contains_key(attribute), "{attribute}");
    }
    let FileData::Plain { bytes } = &config.content.as_ref().unwrap().data else {
        panic!("expected sshd config");
    };
    assert!(String::from_utf8_lossy(bytes).contains("\nPort 22\nPort 2222\n"));
    assert_eq!(
        result.ports[0].value,
        PortValue::List {
            ports: vec![22, 2222]
        }
    );
    for (code, reason) in [
        (
            "port :sshd, (1..9).to_a\nuse_module 'network/sshd'",
            "at most 8",
        ),
        (
            "port :sshd, 2222\nuse_module 'network/sshd', ports: [22]",
            "claim and override conflict",
        ),
    ] {
        fs::write(&host, code).unwrap();
        let error = evaluate(root.path(), "lab").unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

#[test]
fn import_reads_colon_paths_locally_without_starting_ssh() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    fs::create_dir(repo.join("hosts")).unwrap();
    fs::write(repo.join("hosts/lab.rb"), "").unwrap();
    fs::write(repo.join("lab:config"), b"local bytes").unwrap();
    let ssh = repo.join("ssh");
    fs::write(&ssh, "#!/bin/sh\n: > ssh-called\nexit 90\n").unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o755)).unwrap();

    let imported = run(repo, &["import", "lab:config", "hosts/lab.rb"]);
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    assert_eq!(
        fs::read(repo.join("hosts/lab/lab:config")).unwrap(),
        b"local bytes"
    );

    let missing = run(repo, &["import", "lab:/etc/example.conf", "hosts/lab.rb"]);
    assert_eq!(missing.status.code(), Some(1));
    let diagnostic = String::from_utf8(missing.stderr).unwrap();
    assert!(
        diagnostic.contains(repo.join("lab:/etc/example.conf").to_str().unwrap()),
        "{diagnostic}"
    );
    assert!(!repo.join("ssh-called").exists());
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
host = ARGV[ARGV.index('--') + 1]
File.write("ssh-argv-#{host}.json", JSON.generate(ARGV))
if host == 'denied'
  warn 'could not connect to the target'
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

    let built = run(workspace, &["build", "--json", "--host", "lab"]);
    assert!(built.status.success(), "{built:?}");
    let report = build_report::report(&built);
    let build = &report["hosts"][0];
    let mut target = serde_json::json!({
        "schema_version": 1,
        "command": "plan",
        "exit_code": 0,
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
    let output = run(
        workspace,
        &[
            "-C",
            workspace.to_str().unwrap(),
            "plan",
            "-H",
            "lab",
            "--json",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("mapping log"));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report, target);
    let argv: Vec<String> =
        serde_json::from_slice(&fs::read(workspace.join("ssh-argv-lab.json")).unwrap()).unwrap();
    assert_eq!(
        &argv[..7],
        [
            "-T",
            "-o",
            "HostName=192.0.2.20",
            "-o",
            "ControlPath=none",
            "--",
            "lab"
        ]
    );
    let remote = argv[7..].join(" ");
    assert_eq!(remote, "/usr/bin/dotm __target --mode plan --json");
    assert!(!remote.contains(build["sha256"].as_str().unwrap()));

    fs::remove_file(&addresses).unwrap();
    let output = run(
        workspace,
        &["plan", "--host", "lab", "--host", "denied", "--json"],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not connect to the target"));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["hosts"][0], target["hosts"][0]);
    assert_eq!(report["hosts"][1]["host"], "denied");
    assert_eq!(report["hosts"][1]["exit_code"], 1);
    assert!(report["hosts"][1]["bundle_sha256"].is_null());
    let argv: Vec<String> =
        serde_json::from_slice(&fs::read(workspace.join("ssh-argv-denied.json")).unwrap()).unwrap();
    let alias = argv.iter().position(|argument| argument == "--").unwrap() + 1;
    assert_eq!(argv[0], "-T");
    assert_eq!(argv[alias], "denied");
    assert_eq!(
        argv[alias + 1..].join(" "),
        "/usr/bin/dotm __target --mode plan --json"
    );

    for (selector, strict, decision, code) in [
        (build["sha256"].as_str().unwrap(), true, "matched", 0),
        (build["path"].as_str().unwrap(), true, "matched", 0),
        ("missing.tar.zst", false, "fallback_missing_or_stale", 0),
        ("missing.tar.zst", true, "rejected", 4),
    ] {
        let mut args = vec!["plan", "--json", "--host", "lab", "--bundle", selector];
        if strict {
            args.push("--strict-bundle");
        }
        let out = run(workspace, &args);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        let h = &v["hosts"][0];
        assert_eq!(h["bundle_selection"]["requested"], selector);
        assert_eq!(h["bundle_selection"]["decision"], decision);
        if code == 0 {
            assert_eq!(h["bundle_sha256"], build["sha256"]);
        }
    }

    for exit_code in [Some(1), None] {
        let mut invalid_exit = target.clone();
        if let Some(code) = exit_code {
            invalid_exit["exit_code"] = serde_json::json!(code);
        } else {
            invalid_exit.as_object_mut().unwrap().remove("exit_code");
        }
        fs::write(&target_path, invalid_exit.to_string()).unwrap();
        let output = run(workspace, &["plan", "--host", "lab", "--json"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["exit_code"], 1);
        assert_eq!(report["hosts"][0]["exit_code"], 1);
    }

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

fn apply_preview_fixture() -> (tempfile::TempDir, Value) {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    fs::create_dir(workspace.join("hosts")).unwrap();
    fs::write(workspace.join("hosts/lab.rb"), "# empty configuration\n").unwrap();
    fs::write(workspace.join("hosts/idle.rb"), "# empty configuration\n").unwrap();
    fs::write(
        workspace.join("ssh"),
        r#"#!/usr/bin/env ruby
require 'json'
sep = ARGV.index('--')
abort 'expected -- separator' unless sep
prefix = ARGV[0...sep]
rest = ARGV[(sep + 1)..]
host = rest.first
abort 'expected a single apply request' unless ['lab', 'idle'].include?(host) &&
  (prefix == ['-T'] || prefix == ['-T', '-o', 'BatchMode=yes']) &&
  rest == [host, '/usr/bin/dotm', '__target', '--mode', 'apply', '--json']
header = JSON.parse(STDIN.gets)
STDIN.read
report = JSON.parse(File.read(host == 'lab' ? 'target-report.json' : 'target-idle-report.json'))
if header['frame_version'] == 2
  STDOUT.sync = true
  preview = {
    host: host, bundle_sha256: header.fetch('expect_sha256'),
    preview_report: report.fetch('hosts').first.merge(
      'status' => 'complete', 'exit_code' => 0, 'errors' => [],
      'changes' => [
        { 'path' => '/target/demo', 'change' => 'add',
          'sources' => { 'content' => [{ 'path' => 'features/visible.rb', 'line' => 2 }] } },
        { 'path' => '/target/unchanged', 'change' => 'unchanged' }
      ]
    )
  }
  if File.exist?('invalid-preview')
    field = File.read('invalid-preview')
    if field == 'null'
      preview[:preview_report] = nil
    else
      preview[:preview_report][field] = 'does not match'
    end
  end
  puts JSON.generate(preview)
  200.times do
    break if File.exist?('plan-seen')
    sleep 0.05
  end
  abort 'initiator did not show the plan before completion' unless File.exist?('plan-seen')
end
puts JSON.generate(report)
code = report.fetch('hosts').first.fetch('exit_code')
warn 'fixture: write failed' if code == 1
exit code
"#,
    )
    .unwrap();
    fs::set_permissions(workspace.join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();
    let built = run(workspace, &["build", "--json", "--host", "lab"]);
    assert!(built.status.success(), "{built:?}");
    let report = build_report::report(&built);
    let build = &report["hosts"][0];
    let report = serde_json::json!({
        "schema_version": 1, "command": "apply", "exit_code": 0,
        "hosts": [{
            "host": "lab", "status": "succeeded", "exit_code": 0,
            "bundle_sha256": build["sha256"],
            "workspace_fingerprint": build["workspace_fingerprint"],
            "changes": [{"path": "/target/demo", "change": "add", "result": "completed"}],
            "delete_candidates": [], "actions": [], "incomplete_reasons": [], "errors": [],
        }]
    });
    fs::write(workspace.join("target-report.json"), report.to_string()).unwrap();
    (temp, report)
}

#[test]
fn text_apply_displays_the_locked_plan_while_ssh_is_still_running() {
    let (temp, report) = apply_preview_fixture();
    let workspace = temp.path();
    for verbose in [false, true] {
        let mut args = vec!["apply", "--host", "lab", "--icons", "emoji"];
        if verbose {
            args.push("--verbose");
        }
        let mut child = dotm(workspace, &args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                send.send(line.unwrap()).unwrap();
            }
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut preview = Vec::new();
        let expected = if verbose {
            "features/visible.rb:2"
        } else {
            "/target/demo"
        };
        let mut timely = false;
        while let Ok(line) =
            receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            timely = line.contains(expected);
            preview.push(line);
            if timely || Instant::now() >= deadline {
                break;
            }
        }
        // The fake target blocks until the initiator displays the locked preview.
        fs::write(workspace.join("plan-seen"), "").unwrap();
        let output = child.wait_with_output().unwrap();
        reader.join().unwrap();
        let lines: Vec<_> = receive.try_iter().collect();
        assert!(output.status.success(), "{output:?}");
        assert!(
            timely,
            "missing {expected:?} before apply completed: {preview:?} {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("应用成功")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("🖥️ 主机 lab")),
            "{lines:?}"
        );
        assert!(
            preview.iter().any(|line| line.contains("🖥️ 主机 lab")),
            "{preview:?}"
        );
        if verbose {
            let text = preview
                .iter()
                .chain(&lines)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains("/target/demo"), "{text}");
            assert!(text.contains("/target/unchanged"), "{text}");
        }
        fs::remove_file(workspace.join("plan-seen")).unwrap();
    }
    fs::create_dir_all(workspace.join("config/dotm")).unwrap();
    fs::write(
        workspace.join("config/dotm/config.toml"),
        "confirm = true\n",
    )
    .unwrap();
    let output = run(
        workspace,
        &[
            "apply",
            "--host",
            "lab",
            "--json",
            "--no-confirm",
            "--icons",
            "emoji",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        report
    );
}

#[test]
fn invalid_structured_preview_is_rejected_without_showing_changes() {
    let (temp, _) = apply_preview_fixture();
    let workspace = temp.path();
    fs::write(workspace.join("plan-seen"), "").unwrap();
    for invalid_field in ["host", "bundle_sha256", "workspace_fingerprint", "null"] {
        fs::write(workspace.join("invalid-preview"), invalid_field).unwrap();
        let output = run(workspace, &["apply", "--host", "lab"]);
        assert_eq!(output.status.code(), Some(1), "{invalid_field}: {output:?}");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(!text.contains("/target/demo"), "{text}");
        assert!(!text.contains("应用成功"), "{text}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("SSH apply preview does not match the request"),
            "{invalid_field}: {error}"
        );
    }
}

#[test]
fn partial_apply_reports_pending_resources_even_if_their_content_is_unchanged() {
    let (temp, mut partial) = apply_preview_fixture();
    let workspace = temp.path();
    partial["exit_code"] = serde_json::json!(1);
    let host = &mut partial["hosts"][0];
    host["status"] = serde_json::json!("failed");
    host["exit_code"] = serde_json::json!(1);
    host["changes"] = serde_json::json!([
        {"path": "/target/demo", "change": "add", "result": "completed"},
        {"path": "/target/mid", "change": "update", "result": "failed",
            "actual_backup_path": "/target/mid.bak"},
        {"path": "/target/last", "change": "unchanged", "result": "pending"},
    ]);
    host["errors"] = serde_json::json!([{"message": "fixture: write failed"}]);
    fs::write(workspace.join("target-report.json"), partial.to_string()).unwrap();
    fs::write(workspace.join("plan-seen"), "").unwrap();
    let output = run(workspace, &["apply", "--host", "lab"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let (_, result) = text.split_once("准备应用").unwrap();
    for (path, status) in [
        ("/target/demo", "已创建"),
        ("/target/mid", "失败"),
        ("/target/last", "未执行"),
    ] {
        assert!(
            result
                .lines()
                .any(|line| line.contains(path) && line.ends_with(status)),
            "{path}: {status} missing from {result}"
        );
    }
    for part in [
        "应用失败",
        "完成 1",
        "失败 1",
        "未执行 1",
        "/target/mid.bak",
    ] {
        assert!(result.contains(part), "{part:?} missing from {result}");
    }
    assert!(!result.contains("应用成功"), "{result}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("fixture: write failed"));

    let built = run(workspace, &["build", "--json", "--host", "idle"]);
    assert!(built.status.success(), "{built:?}");
    let report = build_report::report(&built);
    let build = &report["hosts"][0];
    let idle = serde_json::json!({
        "schema_version": 1, "command": "apply", "exit_code": 0,
        "hosts": [{
            "host": "idle", "status": "succeeded", "exit_code": 0,
            "bundle_sha256": build["sha256"], "workspace_fingerprint": build["workspace_fingerprint"],
            "changes": [], "delete_candidates": [], "actions": [],
            "incomplete_reasons": [], "errors": []
        }]
    });
    fs::write(workspace.join("target-idle-report.json"), idle.to_string()).unwrap();
    let output = run(workspace, &["apply", "--host", "idle", "--host", "lab"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let (_, summary) = text.split_once("部署汇总").unwrap();
    let mut lines = summary.lines().filter(|line| !line.trim().is_empty());
    let header = lines.next().unwrap();
    let pending_column = header
        .split_whitespace()
        .position(|column| column == "未执行")
        .unwrap();
    for (expected_host, expected_pending) in [("idle", "0"), ("lab", "1")] {
        let row = lines.next().unwrap().split_whitespace().collect::<Vec<_>>();
        assert_eq!(row[0], expected_host, "{summary}");
        // The status symbol occupies a display column of its own.
        assert_eq!(row[pending_column + 1], expected_pending, "{summary}");
    }
}

#[test]
fn batch_obeys_jobs_and_reports_hosts_in_request_order() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    fs::create_dir(workspace.join("hosts")).unwrap();
    let hosts = ["node-a", "node-b", "node-c", "node-d", "node-e", "node-f"];
    for host in hosts {
        fs::write(
            workspace.join("hosts").join(format!("{host}.rb")),
            "# empty\n",
        )
        .unwrap();
        let built = run(workspace, &["build", "--json", "--host", host]);
        assert!(built.status.success(), "{built:?}");
        fs::write(workspace.join(format!("{host}.json")), built.stdout).unwrap();
    }
    fs::write(
        workspace.join("ssh"),
        r#"#!/usr/bin/env ruby
require 'json'
host = ARGV[ARGV.index('--') + 1]
header = JSON.parse(STDIN.gets)
STDIN.read
limit = File.read('expected-jobs').to_i
File.open('workers.lock', 'a+') do |lock|
  lock.flock(File::LOCK_EX)
  active = File.exist?('active') ? File.read('active').to_i : 0
  peak = File.exist?('peak') ? File.read('peak').to_i : 0
  File.write('active', active + 1)
  File.write('peak', [peak, active + 1].max)
end
deadline = Process.clock_gettime(Process::CLOCK_MONOTONIC) + 2
loop do
  break if File.read('peak').to_i >= limit
  break if Process.clock_gettime(Process::CLOCK_MONOTONIC) >= deadline
  sleep 0.01
end
sleep(host == 'node-a' ? 0.25 : 0.1)
File.open('workers.lock', 'a+') do |lock|
  lock.flock(File::LOCK_EX)
  File.write('active', File.read('active').to_i - 1)
  File.open('finished', 'a') { |out| out.puts host }
end
build = JSON.parse(File.read(host + '.json'))['hosts'].fetch(0)
puts JSON.generate(schema_version: 1, command: 'apply', exit_code: 0, hosts: [
  {host: host, status: 'succeeded', exit_code: 0, bundle_sha256: header['expect_sha256'],
   workspace_fingerprint: build['workspace_fingerprint'], changes: [], delete_candidates: [],
   actions: [], incomplete_reasons: [], errors: []}
])
"#,
    )
    .unwrap();
    fs::set_permissions(workspace.join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut arguments = vec!["apply", "--json"];
    for host in hosts {
        arguments.extend(["--host", host]);
    }
    for limit in [1, 4] {
        if limit == 1 {
            let configured = run(workspace, &["config", "set", "jobs", "1"]);
            assert!(configured.status.success(), "{configured:?}");
        } else {
            let configured = run(workspace, &["config", "unset", "jobs"]);
            assert!(configured.status.success(), "{configured:?}");
        }
        fs::write(workspace.join("expected-jobs"), limit.to_string()).unwrap();
        fs::write(workspace.join("peak"), "0").unwrap();
        fs::write(workspace.join("finished"), "").unwrap();
        let output = run(workspace, &arguments);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read_to_string(workspace.join("peak")).unwrap(),
            limit.to_string()
        );
        let finished = fs::read_to_string(workspace.join("finished")).unwrap();
        if limit == 1 {
            assert_eq!(finished.lines().collect::<Vec<_>>(), hosts);
        } else {
            assert_ne!(finished.lines().next(), Some(hosts[0]));
        }
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let reported: Vec<_> = report["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["host"].as_str().unwrap())
            .collect();
        assert_eq!(reported, hosts);
    }
}

#[test]
fn lost_ssh_connection_after_sending_a_bundle_does_not_repeat_apply() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path();
    fs::create_dir(workspace.join("hosts")).unwrap();
    for host in ["node-a", "node-b"] {
        fs::write(
            workspace.join("hosts").join(format!("{host}.rb")),
            "# empty\n",
        )
        .unwrap();
        let built = run(workspace, &["build", "--json", "--host", host]);
        assert!(built.status.success(), "{built:?}");
        fs::write(workspace.join(format!("{host}.json")), built.stdout).unwrap();
    }
    fs::write(
        workspace.join("ssh"),
        r#"#!/usr/bin/env ruby
require 'json'
separator = ARGV.index('--')
host = ARGV[separator + 1]
abort 'wrong target command' unless ARGV[separator + 2..] == ['/usr/bin/dotm', '__target', '--mode', 'apply', '--json']
abort 'worker could prompt' unless ARGV.include?('BatchMode=yes') && ENV['SSH_ASKPASS'] == ''
header = STDIN.gets
File.open(host + '-calls', 'a') { |out| out.puts(header.nil? ? 'probe' : 'apply') }
exit 4 if header.nil?
header = JSON.parse(header)
STDIN.read
exit 255 if host == 'node-a'
build = JSON.parse(File.read(host + '.json'))['hosts'].fetch(0)
puts JSON.generate(schema_version: 1, command: 'apply', exit_code: 0, hosts: [
  {host: host, status: 'succeeded', exit_code: 0, bundle_sha256: header['expect_sha256'],
   workspace_fingerprint: build['workspace_fingerprint'], changes: [], delete_candidates: [],
   actions: [], incomplete_reasons: [], errors: []}
])
"#,
    )
    .unwrap();
    fs::set_permissions(workspace.join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();
    let output = dotm(
        workspace,
        &["apply", "--host", "node-a", "--host", "node-b", "--json"],
    )
    .env("SSH_ASKPASS_REQUIRE", "force")
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["hosts"][0]["exit_code"], 1);
    assert_eq!(report["hosts"][1]["exit_code"], 0);
    for host in ["node-a", "node-b"] {
        assert_eq!(
            fs::read_to_string(workspace.join(format!("{host}-calls"))).unwrap(),
            "probe\napply\n"
        );
    }
}
