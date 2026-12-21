use std::fs;
use std::path::Path;

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use tempfile::TempDir;

const JAIL: &str = "/etc/fail2ban/jail.d/50-dotm-sshd.local";
const UNIT: &str = "/etc/systemd/system/fail2ban.service.d/50-dotm-sshd.conf";
const PORTS: &str = "/run/fail2ban/dotm-sshd-ports.local";
const HELPER: &str = "/etc/fail2ban/jail.d/dotm-sshd.sh";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn host(root: &Path, content: &str) {
    fs::write(root.join("hosts/lab.rb"), content).unwrap();
}

fn file<'a>(items: &'a [Declaration<FileContent>], path: &str) -> &'a Declaration<FileContent> {
    items
        .iter()
        .find(|item| item.kind == "file" && item.arguments == [json!(path)])
        .unwrap()
}

fn action<'a>(items: &'a [Declaration<FileContent>], name: &str) -> &'a Declaration<FileContent> {
    items
        .iter()
        .find(|item| item.kind == "action" && item.arguments == [json!(name)])
        .unwrap()
}

fn rendered(file: &Declaration<FileContent>) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected literal configuration");
    };
    std::str::from_utf8(bytes).unwrap()
}

fn assert_native_unit(items: &[Declaration<FileContent>]) {
    assert!(!items.iter().any(|item| item.arguments == [json!(UNIT)]));
    assert!(!items.iter().any(|item| item.arguments == [json!(HELPER)]));
}

#[test]
fn omitted_jail_manages_only_the_service_and_package() {
    let root = workspace();
    host(
        root.path(),
        "default_user 'alice'\nuse_module 'network/fail2ban'",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let declarations: Vec<_> = evaluation
        .declarations
        .iter()
        .filter(|item| {
            item.module_origin
                .as_ref()
                .is_some_and(|origin| origin.name == "builtin/network/fail2ban")
        })
        .collect();
    assert_eq!(declarations.len(), 2);
    assert!(evaluation.ports.is_empty());
    assert!(declarations.iter().all(|item| item.target_user.is_none()));
    assert!(
        evaluation
            .declarations
            .iter()
            .any(|item| item.kind == "packages" && item.arguments == [json!("fail2ban")])
    );
    assert!(
        evaluation.declarations.iter().any(
            |item| item.kind == "systemd_unit" && item.arguments == [json!("fail2ban.service")]
        )
    );
}

#[test]
fn omitted_ports_use_the_host_sshd_port_table_without_dropin_or_helper() {
    let root = workspace();
    host(
        root.path(),
        "use_module 'network/fail2ban', sshd: {enabled: true}",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let items = &evaluation.declarations;
    assert!(evaluation.inputs.reusable);
    let jail = file(items, JAIL);
    assert!(!rendered(jail).contains(PORTS));
    assert!(!rendered(jail).contains("dotm_sshd_ports"));
    assert!(rendered(jail).contains("port = 22\n"));
    assert!(rendered(jail).contains("backend = systemd\n"));
    assert!(rendered(jail).contains("action = nftables["));
    assert_native_unit(items);
    assert_eq!(
        action(items, "reload-fail2ban").attributes["watch"],
        json!([JAIL])
    );
    assert_eq!(jail.attributes["mode"], 0o644);
    assert_eq!(jail.attributes["owner"], "root");
    assert_eq!(jail.attributes["group"], "root");
    assert!(
        jail.attributes["validate"]
            .as_array()
            .unwrap()
            .contains(&json!("%s"))
    );

    host(
        root.path(),
        "use_module 'network/sshd', ports: [22, 2222]\nuse_module 'network/fail2ban', sshd: {enabled: true}",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(rendered(file(&evaluation.declarations, JAIL)).contains("port = 22,2222\n"));
    assert_native_unit(&evaluation.declarations);

    host(
        root.path(),
        "port :sshd, [22, 2222]\nuse_module 'network/fail2ban', sshd: {enabled: true}",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(rendered(file(&evaluation.declarations, JAIL)).contains("port = 22,2222\n"));
    assert_native_unit(&evaluation.declarations);

    host(
        root.path(),
        "use_module 'network/fail2ban', package: nil, sshd: {enabled: false}",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        rendered(file(&evaluation.declarations, JAIL)),
        "# Managed by dotm (builtin/network/fail2ban)\n[sshd]\nenabled = false\n"
    );
    assert_native_unit(&evaluation.declarations);
    assert!(evaluation.ports.is_empty());
    assert!(
        evaluation
            .declarations
            .iter()
            .all(|item| item.kind != "packages")
    );
}

#[test]
fn host_overrides_only_selected_jail_fields() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/remote.rb"),
        "use_module 'network/fail2ban', sshd: {enabled: true, ports: 22, ignore_ips: ['192.0.2.1', '2001:db8::1/64', '::ffff:192.0.2.1', '::ffff:198.51.100.5/120'], max_retry: 4}",
    ).unwrap();
    host(
        root.path(),
        r#"use_feature 'remote'
use_module 'network/fail2ban', package: nil, sshd: {ports: [2222, 2200, 2222]},
  extra_config: ['# site policy', 'bantime.increment = true', 'bantime.maxtime = 001200']"#,
    );
    let output = evaluate(root.path(), "lab").unwrap();
    assert!(output.inputs.reusable);
    assert!(output.ports.is_empty());
    assert!(
        output
            .declarations
            .iter()
            .all(|item| item.kind != "packages")
    );
    let config = rendered(file(&output.declarations, JAIL));
    assert!(config.contains("port = 2200,2222\n"));
    assert!(
        config.contains("ignoreip = 127.0.0.0/8 ::1 192.0.2.1 2001:db8::/64 198.51.100.0/24\n")
    );
    assert!(config.contains("maxretry = 4\n"));
    assert!(config.ends_with("# site policy\nbantime.increment = true\nbantime.maxtime = 1200\n"));
    assert_native_unit(&output.declarations);

    host(
        root.path(),
        "use_feature 'remote'\nuse_module 'network/fail2ban', sshd: {ports: nil, enabled: nil}",
    );
    let output = evaluate(root.path(), "lab").unwrap();
    assert!(output.declarations.iter().all(|item| item.kind != "file"));
    assert!(output.ports.is_empty());
}

#[test]
fn rejects_invalid_jail_fields_and_unsafe_escape_hatch() {
    let root = workspace();
    for (arguments, key) in [
        ("sshd: true", "sshd"),
        ("sshd: {enabled: :yes}", "enabled"),
        ("sshd: {port: 22}", "port"),
        ("sshd: {ports: []}", "ports"),
        ("sshd: {ports: false}", "ports"),
        ("sshd: {ignore_ips: false}", "ignore_ips"),
        ("sshd: {ports: [22, 65536]}", "ports"),
        ("sshd: {enabled: true, 'enabled' => false}", "enabled"),
        ("sshd: {ignore_ips: '192.0.2.1/33'}", "ignore_ips"),
        ("sshd: {ignore_ips: '2001:db8::1%eth0'}", "ignore_ips"),
        ("sshd: {max_retry: 0}", "max_retry"),
        ("sshd: {bantime_sec: -1}", "bantime_sec"),
        ("extra_config: '[DEFAULT]'", "extra_config"),
        ("extra_config: 'action = iptables'", "extra_config"),
        (
            "extra_config: ['bantime.increment = true', 'BANTIME.INCREMENT = false']",
            "extra_config",
        ),
        ("extra_config: 'bantime.maxtime = %(name)s'", "extra_config"),
        ("package: 'other'", "package"),
    ] {
        host(
            root.path(),
            &format!("use_module 'network/fail2ban', {arguments}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(key), "{arguments}: {error}");
        assert!(
            !error.contains("no built-in module"),
            "{arguments}: {error}"
        );
    }
}
