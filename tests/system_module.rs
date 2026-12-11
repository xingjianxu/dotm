use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const SYSCTL: &str = "/etc/sysctl.d/60-dotm-system.conf";
const HEADER: &str = "# Managed by dotm (builtin/system)\n";

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn find<'a>(
    declarations: &'a [Declaration<FileContent>],
    kind: &str,
    first: &str,
) -> &'a Declaration<FileContent> {
    declarations
        .iter()
        .find(|d| d.kind == kind && d.arguments.first() == Some(&json!(first)))
        .unwrap_or_else(|| panic!("missing {kind} {first}"))
}

fn rendered<'a>(declarations: &'a [Declaration<FileContent>], path: &str) -> &'a str {
    let file = find(declarations, "file", path);
    assert_eq!(file.attributes["mode"], 0o644);
    assert_eq!(file.attributes["owner"], "root");
    assert_eq!(file.attributes["group"], "root");
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn builds_system_resources_from_host_and_feature_with_deterministic_output() {
    let root = TempDir::new().unwrap();
    let path = root.path();
    put(
        path,
        "features/baseline.rb",
        r#"use_module "system", hostname: "from-feature",
          sysctl: {"vm.swappiness" => 20, "fs.inotify.max_user_watches" => 4096}"#,
    );
    for sysctl in [
        r#""vm.swappiness" => 10, "fs.inotify.max_user_watches" => nil,
           "net.ipv4.conf.Eth0/200.forwarding" => false, "net.ipv4.ip_forward" => true"#,
        r#""net.ipv4.ip_forward" => true, "net.ipv4.conf.Eth0/200.forwarding" => false,
           "fs.inotify.max_user_watches" => nil, "vm.swappiness" => 10"#,
    ] {
        put(
            path,
            "hosts/lab.rb",
            &format!(
                r##"default_user "someone"
use_feature "baseline"
use_module "builtin/system", hostname: "arch-lab.example", timezone: "Asia/Shanghai",
  sysctl: {{{sysctl}}}, extra_config: ["# tuning", "; optional setting", "-vm.dotm_optional_key = 1"]
"##,
            ),
        );
        let evaluated = evaluate(path, "lab").unwrap();
        assert!(evaluated.inputs.reusable);
        let ds = &evaluated.declarations;
        assert_eq!(ds.len(), 5);
        assert!(ds.iter().all(|d| d.target_user.is_none()));
        assert_eq!(
            rendered(ds, "/etc/hostname"),
            format!("{HEADER}arch-lab.example\n")
        );
        assert_eq!(
            rendered(ds, SYSCTL),
            format!(
                "{HEADER}net.ipv4.ip_forward = 1\nnet.ipv4.conf.Eth0/200.forwarding = 0\nvm.swappiness = 10\n# tuning\n# optional setting\n-vm.dotm_optional_key = 1\n"
            )
        );
        let link = find(ds, "symlink", "/etc/localtime");
        assert_eq!(link.attributes["to"], "/usr/share/zoneinfo/Asia/Shanghai");
        assert_eq!(link.attributes["owner"], "root");
        assert_eq!(link.attributes["group"], "root");
        assert!(
            link.attributes["validate"]
                .as_array()
                .unwrap()
                .contains(&json!("%s"))
        );
        let load = ds
            .iter()
            .find(|d| d.attributes.get("watch") == Some(&json!([SYSCTL])))
            .unwrap();
        let args = load.attributes["command"].as_array().unwrap();
        for flag in [
            "--strict",
            "--prefix=/net/ipv4/ip_forward",
            "--prefix=/net/ipv4/conf/all/forwarding",
            "--prefix=/net/ipv4/conf/Eth0.200/forwarding",
            "--prefix=/vm/swappiness",
            "--prefix=/vm/dotm_optional_key",
        ] {
            assert!(args.contains(&json!(flag)), "{args:?}");
        }
    }
}

#[test]
fn each_system_setting_is_opt_in() {
    let root = TempDir::new().unwrap();
    for (args, count) in [
        ("", 0),
        (", hostname: 'lab'", 2),
        (", timezone: 'Etc/GMT+5'", 1),
        (", sysctl: {'vm.swappiness' => 10}", 2),
        (", extra_config: 'vm.swappiness = 10'", 2),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            &format!("use_module 'system'{args}"),
        );
        assert_eq!(
            evaluate(root.path(), "lab").unwrap().declarations.len(),
            count
        );
    }
}

#[test]
fn forwarding_alias_is_applied_before_other_ipv4_settings() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_module "system", sysctl: {
          "net.ipv4.conf.all.accept_redirects" => true, "net.ipv4.conf.all.forwarding" => true
        }"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        rendered(&evaluation.declarations, SYSCTL),
        format!(
            "{HEADER}net.ipv4.conf.all.forwarding = 1\nnet.ipv4.conf.all.accept_redirects = 1\n"
        )
    );
}

#[test]
fn rejects_ambiguous_keys_and_invalid_system_values() {
    let root = TempDir::new().unwrap();
    for (args, reason) in [
        ("hostname: 'Invalid'", "hostname"),
        ("hostname: 'lab.'", "hostname"),
        ("hostname: 'a' * 64", "hostname"),
        ("timezone: '../UTC'", "timezone"),
        ("timezone: '/etc/passwd'", "timezone"),
        (
            "sysctl: {'vm.swappiness' => 0, 'vm/swappiness' => 1}",
            "duplicate",
        ),
        (
            "sysctl: {'vm.swappiness' => 0, :'vm.swappiness' => nil}",
            "duplicate",
        ),
        ("sysctl: {'net/ipv4/conf/../forwarding' => 1}", "sysctl"),
        (
            "sysctl: {'kernel/hostname' => 'unmanaged'}",
            "kernel.hostname",
        ),
        (
            r#"sysctl: {'vm.swappiness' => "1\nvm.overcommit_memory = 0"}"#,
            "sysctl",
        ),
        ("sysctl: {'vm.swappiness' => []}", "sysctl"),
        (
            "sysctl: {'vm.swappiness' => 1}, extra_config: '-vm/swappiness = 2'",
            "duplicate",
        ),
        (
            "extra_config: 'net.ipv4.conf.*.forwarding = 1'",
            "extra_config",
        ),
        (
            "extra_config: 'kernel/hostname = another-host'",
            "kernel.hostname",
        ),
        (
            "sysctl: {'net.ipv4.ip_forward' => 1, 'net/ipv4/conf/all/forwarding' => 0}",
            "duplicate",
        ),
        (
            "extra_config: 'net.ipv4.conf.all.forwarding = 1'",
            "sysctl:",
        ),
        ("extra_config: ['not an assignment']", "extra_config"),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            &format!("use_module 'builtin/system', {args}"),
        );
        let err = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            err.contains(reason) && err.contains("builtin/modules/system"),
            "{args}: {err}"
        );
    }
}
