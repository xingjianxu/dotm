#[path = "support/workspace.rs"]
mod test_workspace;

use std::fs;
use std::path::Path;

use dotm::build::evaluate;
use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use dotm::target::actions::ActionStatus;
use dotm::target::plan;
use serde_json::json;
use tempfile::TempDir;

use test_workspace::host;

fn bundle(root: &Path, code: &str) -> VerifiedBundle {
    host(root, code);
    assert!(evaluate(root, "lab").unwrap().inputs.reusable);
    let built = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
}

#[test]
fn systemd_enable_packages_trigger_lists_and_capability() {
    let root = TempDir::new().unwrap();
    let plain = bundle(
        root.path(),
        "systemd.enable 'plain.service', scope: :system",
    );
    assert_eq!(plain.manifest.required_capabilities, ["systemd_unit"]);

    let built = bundle(
        root.path(),
        r#"
systemd(scope: :system) do
  enable 'app.service', 'worker.service',
         reload_on: '/etc/app/reload.conf',
         try_restart_on: ['/etc/app/try.conf', '/etc/app/try.conf'],
         restart_on: ['/etc/app/restart.conf', '/etc/app/reload.conf']
end
"#,
    );
    assert_eq!(
        built.manifest.required_capabilities,
        ["systemd_unit", "systemd_unit_triggers"]
    );
    assert_eq!(built.manifest.declarations.len(), 2);
    for declaration in &built.manifest.declarations {
        assert_eq!(
            declaration.attributes["reload_on"],
            json!(["/etc/app/reload.conf"])
        );
        assert_eq!(
            declaration.attributes["try_restart_on"],
            json!(["/etc/app/try.conf"])
        );
        assert_eq!(
            declaration.attributes["restart_on"],
            json!(["/etc/app/restart.conf", "/etc/app/reload.conf"])
        );
    }
}

#[test]
fn systemd_enable_allows_home_relative_triggers_in_user_scope() {
    let root = TempDir::new().unwrap();
    let built = bundle(
        root.path(),
        r#"
default_user 'alice', nopasswd: false
systemd.enable 'agent.service', reload_on: '~/.config/agent/config.toml'
"#,
    );
    assert_eq!(
        built.manifest.required_capabilities,
        ["systemd_unit", "systemd_unit_triggers"]
    );
    let declaration = &built.manifest.declarations[0];
    assert_eq!(declaration.attributes["scope"], "user");
    assert_eq!(
        declaration.attributes["reload_on"],
        json!(["~/.config/agent/config.toml"])
    );
}

#[test]
fn systemd_enable_rejects_invalid_trigger_inputs() {
    let root = TempDir::new().unwrap();
    for code in [
        "systemd.enable 'app.service', scope: :system, restart_on: []",
        "systemd.enable 'app.service', scope: :system, restart_on: 123",
        "systemd.enable 'app.service', scope: :system, restart_on: [123]",
        "systemd.enable 'app.service', scope: :system, restart_on: '/'",
        "systemd.enable 'app.service', scope: :system, restart_on: '/etc/../etc/app.conf'",
        "systemd.enable 'app.service', scope: :system, restart_on: '~/.config/app.conf'",
        "systemd.enable 'app.service', scope: :system, restart_on: default('/etc/app.conf')",
        "systemd.enable 'app@.service', scope: :system, restart_on: '/etc/app.conf'",
        "systemd.disable 'app.service', scope: :system, restart_on: '/etc/app.conf'",
        "default_user 'alice'; systemd.enable 'app.service', reload_on: '~/'",
    ] {
        host(root.path(), code);
        assert!(
            evaluate(root.path(), "lab").is_err(),
            "expected evaluation error for: {code}"
        );
    }
}

#[test]
fn target_rejects_triggers_on_disablement_and_invalid_paths() {
    let root = TempDir::new().unwrap();
    let mut built = bundle(
        root.path(),
        "systemd.enable 'app.service', scope: :system, restart_on: '/etc/app.conf'",
    );
    built.manifest.declarations[0]
        .attributes
        .insert("enabled".into(), json!(false));
    built.manifest.declarations[0]
        .attributes
        .insert("running".into(), json!(false));
    let report = plan(&built, None);
    assert!(
        report.errors.iter().any(|issue| issue
            .message
            .contains("restart_on/reload_on/try_restart_on")),
        "{:?}",
        report.errors
    );

    let mut bad_path = bundle(
        root.path(),
        "systemd.enable 'app.service', scope: :system, reload_on: '/etc/app.conf'",
    );
    bad_path.manifest.declarations[0]
        .attributes
        .insert("reload_on".into(), json!(["relative/app.conf"]));
    let report = plan(&bad_path, None);
    assert!(
        report.errors.iter().any(|issue| issue
            .message
            .contains("restart_on/reload_on/try_restart_on")),
        "{:?}",
        report.errors
    );
}

#[test]
fn target_merges_multiple_trigger_modes_and_respects_disable_override() {
    let root = TempDir::new().unwrap();
    let reload_file = root.path().join("reload.conf");
    let try_file = root.path().join("try.conf");
    let restart_file = root.path().join("restart.conf");
    let code = format!(
        r#"
file '{reload}', content: "a=1\n", owner: 'root', group: 'root', mode: 0644
file '{try_f}', content: "b=1\n", owner: 'root', group: 'root', mode: 0644
file '{restart}', content: "c=1\n", owner: 'root', group: 'root', mode: 0644
systemd.enable 'app.service', scope: :system,
               reload_on: '{reload}',
               try_restart_on: '{try_f}',
               restart_on: '{restart}'
"#,
        reload = reload_file.display(),
        try_f = try_file.display(),
        restart = restart_file.display()
    );
    let built = bundle(root.path(), &code);
    let report = plan(&built, None);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let action = report
        .actions
        .iter()
        .find(|item| item.name == "restart app.service")
        .expect("expected merged restart action");
    assert_eq!(action.status, Some(ActionStatus::Pending));
    assert_eq!(action.paths.len(), 3);

    // Disablement override suppresses the trigger action entirely.
    let disabled_code = format!(
        r#"
file '{reload}', content: "a=1\n", owner: 'root', group: 'root', mode: 0644
systemd.enable 'app.service', scope: :system, priority: :default, restart_on: '{reload}'
systemd.disable 'app.service', scope: :system, priority: :force
"#,
        reload = reload_file.display()
    );
    let disabled_bundle = bundle(root.path(), &disabled_code);
    let disabled_report = plan(&disabled_bundle, None);
    assert!(
        disabled_report.errors.is_empty(),
        "{:?}",
        disabled_report.errors
    );
    assert!(
        !disabled_report
            .actions
            .iter()
            .any(|item| item.name.contains("app.service")),
        "{:?}",
        disabled_report.actions
    );
}
