use super::{build, info, put};
use dotm::bundle::{BlobData, VerifiedBundle, read_verified};
use std::fs;
use tempfile::TempDir;

#[path = "bundle_assertions.rs"]
mod bundle_assertions;

fn unit_text<'a>(bundle: &'a VerifiedBundle, unit: &str, fragment: Option<&str>) -> &'a str {
    let entry = bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| {
            entry.kind == "systemd_service"
                && entry.arguments[0].as_str() == Some(unit)
                && entry.arguments.get(1).and_then(|value| value.as_str()) == fragment
        })
        .unwrap();
    assert_eq!(entry.attributes["scope"], "system");
    assert!(entry.target_user.is_none());
    let BlobData::Plain { blob } = &entry.content.as_ref().unwrap().data else {
        panic!("expected a plain systemd unit");
    };
    std::str::from_utf8(&bundle.blobs[blob]).unwrap()
}

#[test]
fn service_identity_fields_render_native_systemd_directives() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
default_user "alice", nopasswd: false
systemd.service "dynamic.service", scope: :system do
  dynamic_user true
  user "preferred"
  exec_start ["/usr/bin/true"]
end

systemd.dropin "existing.service", "40-static.conf", scope: :system do
  dynamic_user false
end
"#,
    );
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.required_capabilities, ["systemd_service"]);
    assert_eq!(
        unit_text(&bundle, "dynamic.service", None),
        "[Service]\nDynamicUser=yes\nExecStart=:\"/usr/bin/true\"\nUser=preferred\n"
    );
    assert_eq!(
        unit_text(&bundle, "existing.service", Some("40-static.conf")),
        "[Service]\nDynamicUser=no\n"
    );
}

#[test]
fn sysuser_declares_a_shared_identity_and_requires_target_support() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
systemd.service "worker.service" do
  sysuser "_my-worker"
  exec_start ["/usr/bin/true"]
end

systemd.dropin "existing.service", "50-user.conf" do
  sysuser "_my-worker"
end
"#,
    );
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["systemd_service", "systemd_sysusers"]
    );
    bundle_assertions::assert_capability_is_required(&bundle, "systemd_sysusers");
    let identities: Vec<_> = bundle
        .manifest
        .declarations
        .iter()
        .filter(|entry| entry.kind == "systemd_sysuser")
        .collect();
    assert!(!identities.is_empty());
    for identity in identities {
        assert_eq!(identity.arguments, [serde_json::json!("_my-worker")]);
        assert!(identity.attributes.is_empty());
        assert!(identity.content.is_none());
        assert!(identity.target_user.is_none());
    }
    assert_eq!(
        unit_text(&bundle, "worker.service", None),
        "[Service]\nDynamicUser=no\nExecStart=:\"/usr/bin/true\"\nGroup=_my-worker\nUser=_my-worker\n"
    );
    assert_eq!(
        unit_text(&bundle, "existing.service", Some("50-user.conf")),
        "[Service]\nDynamicUser=no\nGroup=_my-worker\nUser=_my-worker\n"
    );
}

#[test]
fn service_identity_rejects_invalid_names_scopes_and_conflicting_fields() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    for body in [
        "dynamic_user 'yes'",
        "dynamic_user true; service 'DynamicUser' => false",
        "service 'DynamicUser' => false; dynamic_user true",
        "dynamic_user true; dynamic_user false",
        "sysuser '0'",
        "sysuser 'root'",
        "sysuser 'nobody'",
        "sysuser 'x.y'",
        "sysuser '../escape'",
        "sysuser 'abcdefghijklmnopqrstuvwxyz012345'",
        "sysuser 'worker'; user 'old'",
        "group 'old'; sysuser 'worker'",
        "sysuser 'worker'; dynamic_user false",
        "dynamic_user true; sysuser 'worker'",
        "sysuser 'worker'; sysuser 'worker'",
        "sysuser 'worker'; service 'Group' => 'old'",
        "service 'User' => 'old'; sysuser 'worker'",
    ] {
        let declaration = format!(
            "systemd.dropin('worker.service', '50-identity.conf', scope: :system) {{ {body} }}"
        );
        put(
            workspace.path(),
            "hosts/lab.rb",
            format!("\n{declaration}\n"),
        );
        let output = build(workspace.path(), home.path(), false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{declaration}");
        assert!(stderr.contains("hosts/lab.rb:2"), "{stderr}");
    }

    for body in ["dynamic_user true", "sysuser 'worker'"] {
        put(
            workspace.path(),
            "hosts/lab.rb",
            format!(
                "default_user 'alice'\nsystemd.service('worker.service') {{ {body}; exec_start ['/usr/bin/true'] }}\n"
            ),
        );
        let output = build(workspace.path(), home.path(), false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{body}");
        assert!(stderr.contains("hosts/lab.rb:2"), "{stderr}");
    }
}

#[test]
fn sysuser_cannot_also_be_managed_with_account() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        "account 'worker', system: true\nsystemd.dropin('worker.service', '50-identity.conf') { sysuser 'worker' }\n",
    );
    let output = build(workspace.path(), home.path(), false);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for diagnostic in [
        "worker",
        "conflicts with account",
        "hosts/lab.rb:1",
        "hosts/lab.rb:2",
    ] {
        assert!(stderr.contains(diagnostic), "{stderr}");
    }
}
