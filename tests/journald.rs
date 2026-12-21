use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use std::fs;
use tempfile::TempDir;

const DROPIN: &str = "/etc/systemd/journald.conf.d/60-dotm-journald.conf";
const HEADER: &str = "# Managed by dotm (builtin/systemd/journald)\n[Journal]\n";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn host(root: &TempDir, content: &str) {
    fs::write(root.path().join("hosts/lab.rb"), content).unwrap();
}

fn rendered(file: &Declaration<FileContent>) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn renders_one_system_dropin_and_watches_it_for_persistent_activation() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/baseline.rb"),
        r#"use_module "systemd/journald", storage: :auto, system_max_use_mib: 128,
  runtime_max_use_mib: 24, extra_config: "Compress=no""#,
    )
    .unwrap();

    for options in [
        r##"storage: :persistent, system_max_use_mib: 64, max_retention_sec: 0,
  extra_config: ["# compression", "Compress=yes", "SplitMode=none"]"##,
        r##"max_retention_sec: 0, storage: :persistent, system_max_use_mib: 64,
  extra_config: "# compression\nCompress=yes\nSplitMode=none""##,
    ] {
        host(
            &root,
            &format!(
                "default_user 'operator'\nuse_feature 'baseline'\nuse_module 'systemd/journald', {options}"
            ),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        assert!(evaluation.inputs.reusable);
        let declarations: Vec<_> = evaluation
            .declarations
            .iter()
            .filter(|item| item.module_origin.is_some())
            .collect();
        let [file, action] = declarations.as_slice() else {
            panic!("expected a file and an action");
        };
        assert_eq!(file.kind, "file");
        assert_eq!(file.arguments, [json!(DROPIN)]);
        assert_eq!(file.attributes["owner"], "root");
        assert_eq!(file.attributes["group"], "root");
        assert_eq!(file.attributes["mode"], 0o644);
        assert!(!file.attributes.contains_key("validate"));
        assert!(file.target_user.is_none());
        assert_eq!(
            rendered(file),
            format!(
                "{HEADER}Storage=persistent\nSystemMaxUse=64M\nRuntimeMaxUse=24M\nMaxRetentionSec=0\n# compression\nCompress=yes\nSplitMode=none\n"
            )
        );
        assert_eq!(action.kind, "action");
        assert!(action.target_user.is_none());
        assert_eq!(action.attributes["watch"], json!([DROPIN]));
        assert_eq!(
            action.attributes["command"],
            json!([
                "/usr/bin/sh",
                "-ec",
                "/usr/bin/systemctl restart systemd-journald.service\n/usr/bin/journalctl --flush"
            ])
        );
    }
}

#[test]
fn writes_only_requested_directives_and_flushes_only_explicit_persistent_storage() {
    let root = workspace();
    for (args, expected) in [
        ("", ""),
        (", storage: nil, extra_config: ['# comment', '']", ""),
        (", storage: :auto", "Storage=auto\n"),
        (", storage: :volatile", "Storage=volatile\n"),
        (
            ", system_max_use_mib: 17_592_186_044_415",
            "SystemMaxUse=17592186044415M\n",
        ),
        (
            ", max_retention_sec: 18_446_744_073_709",
            "MaxRetentionSec=18446744073709\n",
        ),
        (
            ", extra_config: ['RateLimitIntervalSec=0', 'RateLimitBurst=4294967295']",
            "RateLimitIntervalSec=0\nRateLimitBurst=4294967295\n",
        ),
    ] {
        host(&root, &format!("use_module 'systemd/journald'{args}"));
        let evaluation = evaluate(root.path(), "lab").unwrap();
        assert!(evaluation.inputs.reusable);
        if expected.is_empty() {
            assert!(evaluation.declarations.is_empty());
            continue;
        }
        let [file, action] = evaluation.declarations.as_slice() else {
            panic!("expected a file and an action");
        };
        assert_eq!(rendered(file), format!("{HEADER}{expected}"));
        assert_eq!(
            action.attributes["command"],
            json!(["/usr/bin/systemctl", "restart", "systemd-journald.service"])
        );
    }
}

#[test]
fn rejects_invalid_values_and_bypasses_of_managed_directives() {
    let root = workspace();
    for (args, reason) in [
        ("storage: 'persistent'", "storage"),
        ("storage: :none", "storage"),
        ("system_max_use_mib: 0", "system_max_use_mib"),
        (
            "system_max_use_mib: 17_592_186_044_416",
            "system_max_use_mib",
        ),
        ("runtime_max_use_mib: -1", "runtime_max_use_mib"),
        ("runtime_max_use_mib: 1.5", "runtime_max_use_mib"),
        ("runtime_max_use_mib: '1'", "runtime_max_use_mib"),
        ("max_retention_sec: false", "max_retention_sec"),
        ("max_retention_sec: -1", "max_retention_sec"),
        ("max_retention_sec: 18_446_744_073_710", "max_retention_sec"),
        ("extra_config: 0", "extra_config"),
        (
            "extra_config: ['#' * 1_048_576, 'Compress=yes']",
            "shorter than 1 MiB",
        ),
        ("extra_config: '[Journal]'", "extra_config"),
        (
            r#"extra_config: ["Compress=yes\nStorage=none"]"#,
            "extra_config",
        ),
        (
            r#"extra_config: "Compress=yes\\\nStorage=none""#,
            "extra_config",
        ),
        ("extra_config: 'Storage=volatile'", "Storage"),
        ("extra_config: 'systemmaxuse=30M'", "systemmaxuse"),
        ("extra_config: 'RuntimeMaxUse=25M'", "RuntimeMaxUse"),
        ("extra_config: 'MaxRetentionSec=600'", "MaxRetentionSec"),
        (
            "extra_config: 'ForwardToSocket=/run/other'",
            "ForwardToSocket",
        ),
        ("extra_config: 'Compress=maybe'", "Compress"),
        ("extra_config: 'SplitMode=yes'", "SplitMode"),
        ("extra_config: 'RateLimitBurst=-1'", "RateLimitBurst"),
        (
            "extra_config: 'RateLimitBurst=4294967296'",
            "RateLimitBurst",
        ),
        (
            "extra_config: 'RateLimitIntervalSec=18446744073710'",
            "RateLimitIntervalSec",
        ),
        (
            "extra_config: 'RateLimitIntervalSec=5x'",
            "RateLimitIntervalSec",
        ),
        ("extra_config: ['Compress=yes', 'Compress=no']", "duplicate"),
        ("extra_config: ['Compress=yes', 'compress=no']", "duplicate"),
    ] {
        host(&root, &format!("use_module 'systemd/journald', {args}"));
        let err = evaluate(root.path(), "lab")
            .err()
            .unwrap_or_else(|| panic!("accepted {args}"))
            .to_string();
        assert!(
            err.contains(reason) && err.contains("builtin/modules/systemd/journald/"),
            "{args}: {err}"
        );
    }
}
