use std::fs;
use std::path::Path;

use dotm::build::evaluate;
use dotm::bundle::{BlobData, Cache, VerifiedBundle, read_verified};
use serde_json::json;
use tempfile::TempDir;

const CONFIG: &str = "/etc/systemd/timesyncd.conf.d/60-dotm-timesyncd.conf";
const SERVICE: &str = "systemd-timesyncd.service";

fn host(root: &Path, code: &str) {
    fs::create_dir_all(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), code).unwrap();
}

fn bundle(root: &Path, code: &str) -> VerifiedBundle {
    host(root, code);
    assert!(evaluate(root, "lab").unwrap().inputs.reusable);
    let built = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
}

#[test]
fn timesyncd_leaves_unspecified_resources_untouched() {
    let root = TempDir::new().unwrap();
    assert!(
        bundle(root.path(), "use_module 'builtin/timesyncd'")
            .manifest
            .declarations
            .is_empty()
    );
    let disabled = bundle(
        root.path(),
        "use_module 'builtin/timesyncd', enabled: false",
    );
    let [unit] = disabled.manifest.declarations.as_slice() else {
        panic!("expected only the disablement declaration");
    };
    assert_eq!(unit.arguments, [SERVICE]);
    assert_eq!(unit.attributes["enabled"], false);
    assert_eq!(unit.attributes["running"], false);
    assert!(!unit.attributes.contains_key("refuse_if_active"));
}

#[test]
fn timesyncd_renders_layered_lists_and_guards_enablement() {
    let root = TempDir::new().unwrap();
    let built = bundle(
        root.path(),
        r##"
default_user 'alice'
use_module 'builtin/timesyncd',
           ntp_servers: ['192.0.2.2', '2001:db8::5', '192.0.2.2', 'ntp.example.org'],
           fallback_ntp_servers: 'fallback.example.org',
           enabled: true,
           extra_config: ["# Extra settings", "PollIntervalMinSec=16"]
"##,
    );
    assert_eq!(
        built.manifest.required_capabilities,
        [
            "action",
            "module_resource_resolution",
            "systemd_unit",
            "systemd_unit_refuse_if_active"
        ]
    );
    let declarations = &built.manifest.declarations;
    assert_eq!(declarations.len(), 3);
    let file = declarations
        .iter()
        .find(|item| item.kind == "file")
        .unwrap();
    assert_eq!(file.arguments, [CONFIG]);
    assert_eq!(file.target_user, None);
    assert_eq!(file.attributes["owner"], "root");
    assert_eq!(file.attributes["group"], "root");
    assert_eq!(file.attributes["mode"], 0o644);
    let BlobData::Plain { blob } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    assert_eq!(
        std::str::from_utf8(&built.blobs[blob]).unwrap(),
        concat!(
            "# Managed by dotm (builtin/timesyncd)\n",
            "[Time]\nNTP=\nNTP=192.0.2.2 2001:db8::5 ntp.example.org\n",
            "FallbackNTP=\nFallbackNTP=fallback.example.org\n",
            "# Extra settings\nPollIntervalMinSec=16\n"
        )
    );
    let unit = declarations
        .iter()
        .find(|item| item.kind == "systemd_unit")
        .unwrap();
    assert_eq!(unit.arguments, [SERVICE]);
    assert_eq!(unit.attributes["scope"], "system");
    assert_eq!(unit.attributes["enabled"], true);
    assert_eq!(
        unit.attributes["refuse_if_active"],
        json!(["chronyd.service", "ntpd.service", "openntpd.service"])
    );
    let action = declarations
        .iter()
        .find(|item| item.kind == "action")
        .unwrap();
    assert_eq!(action.target_user, None);
    assert_eq!(action.attributes["watch"], json!([CONFIG]));
    assert!(
        action.attributes["command"]
            .to_string()
            .contains("try-restart")
    );
}

#[test]
fn timesyncd_config_only_uses_a_watched_action_and_preserves_omitted_list() {
    let root = TempDir::new().unwrap();
    let built = bundle(
        root.path(),
        "use_module 'builtin/timesyncd', fallback_ntp_servers: 'ntp.example.org', enabled: nil",
    );
    assert_eq!(built.manifest.declarations.len(), 2);
    let content = std::str::from_utf8(built.blobs.values().next().unwrap()).unwrap();
    assert_eq!(
        content,
        "# Managed by dotm (builtin/timesyncd)\n[Time]\nFallbackNTP=\nFallbackNTP=ntp.example.org\n"
    );
    assert!(
        built
            .manifest
            .declarations
            .iter()
            .any(|item| item.kind == "action")
    );
}

#[test]
fn timesyncd_rejects_invalid_addresses_and_escape_hatch_injection() {
    let root = TempDir::new().unwrap();
    for (parameters, expected) in [
        ("enabled: 'false'", "enabled"),
        ("ntp_servers: []", "ntp_servers"),
        ("ntp_servers: ['ntp.example.org', nil]", "ntp_servers"),
        ("ntp_servers: 'ntp.example.org:123'", "ntp_servers"),
        ("ntp_servers: '192.0.2.999'", "ntp_servers"),
        ("ntp_servers: 'fe80::5%eth0'", "ntp_servers"),
        (
            "fallback_ntp_servers: 'ntp.example.org other.example.org'",
            "fallback_ntp_servers",
        ),
        ("ntp_servers: 'ntp.example.org/path'", "ntp_servers"),
        ("extra_config: ' NTP = rogue.example.org'", "extra_config"),
        (
            "extra_config: 'FallbackNTP=rogue.example.org'",
            "extra_config",
        ),
        ("extra_config: ' [Time]'", "extra_config"),
        (
            "extra_config: 'PollIntervalMinSec=16' + 92.chr",
            "extra_config",
        ),
        (
            "extra_config: [\"PollIntervalMinSec=16\\nNTP=rogue\"]",
            "extra_config",
        ),
    ] {
        host(
            root.path(),
            &format!("use_module 'builtin/timesyncd', {parameters}"),
        );
        let error = evaluate(root.path(), "lab")
            .expect_err(parameters)
            .to_string();
        assert!(error.contains(expected), "{parameters}: {error}");
    }
}

#[test]
fn systemd_enable_packages_guard_names_for_each_system_service() {
    let root = TempDir::new().unwrap();
    let built = bundle(
        root.path(),
        r#"
default_user 'alice'
systemd(scope: :system) do
  enable 'clock.service', 'second.service', priority: :force,
         refuse_if_active: ['other.service', 'other.service']
end
"#,
    );
    assert_eq!(
        built.manifest.required_capabilities,
        ["systemd_unit", "systemd_unit_refuse_if_active"]
    );
    for declaration in &built.manifest.declarations {
        assert_eq!(declaration.attributes["scope"], "system");
        assert_eq!(declaration.attributes["enabled"]["value"], true);
        assert_eq!(
            declaration.attributes["refuse_if_active"],
            json!(["other.service"])
        );
    }
}

#[test]
fn systemd_enable_rejects_guard_for_invalid_services_or_scope() {
    let root = TempDir::new().unwrap();
    for code in [
        "systemd.enable 'clock.service', refuse_if_active: 'other.service'",
        "systemd.enable 'clock.service', refuse_if_active: []",
        "systemd.enable 'clock.service', refuse_if_active: ['other.timer']",
        "systemd.enable 'clock.service', refuse_if_active: ['clock.service']",
        "systemd.enable 'clock.service', refuse_if_active: ['other@.service']",
        "systemd.enable 'clock.timer', refuse_if_active: ['other.service']",
        "systemd.enable 'clock@.service', refuse_if_active: ['other.service']",
        "default_user 'alice'; systemd.enable 'clock.service', refuse_if_active: ['other.service']",
    ] {
        host(root.path(), code);
        let error = evaluate(root.path(), "lab").expect_err(code).to_string();
        assert!(error.contains("refuse_if_active"), "{code}: {error}");
    }
}

#[test]
fn target_rejects_a_guard_attached_to_disablement() {
    let root = TempDir::new().unwrap();
    let mut built = bundle(
        root.path(),
        "systemd.enable 'clock.service', refuse_if_active: ['other.service']",
    );
    let attributes = &mut built.manifest.declarations[0].attributes;
    attributes.insert("enabled".into(), json!(false));
    attributes.insert("running".into(), json!(false));
    let plan = dotm::target::plan(&built, None);
    assert!(
        plan.errors.iter().any(|issue| {
            issue.message.contains("refuse_if_active") && issue.message.contains("enablement")
        }),
        "{:?}",
        plan.errors
    );
}
