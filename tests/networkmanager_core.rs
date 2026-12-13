#[path = "support/bundle_assertions.rs"]
mod bundle_assertions;
use bundle_assertions::assert_capability_is_required;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use dotm::apply::{PreparedApply, prepare};
use dotm::build::evaluate;
use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use dotm::state::StatePaths;
use dotm::target::{Plan, plan};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    state: StatePaths,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        fs::create_dir(root.path().join("hosts")).unwrap();
        let state = StatePaths {
            database: root.path().join("state.db"),
            apply_lock: root.path().join("apply.lock"),
        };
        fs::write(&state.database, []).unwrap();
        fs::write(&state.apply_lock, []).unwrap();
        Self { root, state }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn bundle(&self, source: &str) -> VerifiedBundle {
        fs::write(self.path("hosts/lab.rb"), source).unwrap();
        let built = Cache::at(self.path("cache"))
            .build(self.root.path(), "lab")
            .unwrap();
        read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
    }

    fn prepare<'a>(&'a self, bundle: &'a VerifiedBundle) -> PreparedApply<'a> {
        prepare(bundle, &self.state, &self.path("machine.toml")).unwrap()
    }
}

#[test]
fn hidden_backup_plan_and_apply_share_the_numbered_same_directory_policy() {
    let fixture = Fixture::new();
    let target = fixture.path("wired.nmconnection");
    let old = b"pre-existing profile";
    fs::write(&target, old).unwrap();
    fs::write(fixture.path(".wired.nmconnection.bak"), b"keep").unwrap();
    let preview_path = fixture.path(".wired.nmconnection.bak.1");
    let actual_path = fixture.path(".wired.nmconnection.bak.2");

    let legacy = fixture.bundle(&format!("file {target:?}, content: 'legacy'"));
    assert_eq!(legacy.manifest.format_version, 1);
    assert!(legacy.manifest.required_capabilities.is_empty());
    assert_eq!(
        fixture.prepare(&legacy).plan().resources[0].backup_path,
        Some(fixture.path("wired.nmconnection.bak"))
    );

    let bundle = fixture.bundle(&format!(
        "file {target:?}, content: 'managed profile', backup: :hidden"
    ));
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["file_hidden_backup"]
    );
    assert_capability_is_required(&bundle, "file_hidden_backup");
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    assert_eq!(
        prepared.plan().resources[0].backup_path.as_ref(),
        Some(&preview_path)
    );
    assert!(!preview_path.exists());

    // The observed backup slot becomes occupied after planning.
    fs::write(&preview_path, b"keep after plan").unwrap();
    let outcome = prepared.execute();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
    assert_eq!(outcome.backups.get(&target), Some(&actual_path));
    assert_eq!(fs::read(&actual_path).unwrap(), old);
    assert_eq!(fs::read(&target).unwrap(), b"managed profile");
    assert_eq!(fs::read(preview_path).unwrap(), b"keep after plan");
    assert_eq!(
        fs::read(fixture.path(".wired.nmconnection.bak")).unwrap(),
        b"keep"
    );
    assert!(!fixture.path("wired.nmconnection.bak").exists());

    let retry = fixture.prepare(&bundle).execute();
    assert_eq!(retry.exit_code, 0, "{:?}", retry.plan);
    assert!(retry.backups.is_empty());
}

#[test]
fn hidden_backup_redacts_previous_profile_in_plan_and_apply() {
    let fixture = Fixture::new();
    let target = fixture.path("wifi.nmconnection");
    let backup = fixture.path(".wifi.nmconnection.bak");
    let content_diff = |plan: &Plan, before: &str, after: &str, stage: &str| {
        let [resource] = plan.resources.as_slice() else {
            panic!("expected one planned profile during {stage}");
        };
        let diff = resource
            .diff
            .iter()
            .find(|diff| diff.attribute == "content")
            .unwrap();
        assert!(
            diff.before == before,
            "unexpected preview of previous content during {stage}"
        );
        assert_eq!(diff.after, after, "{stage}");
    };
    let first_profile = "[wifi-security]\npsk=old-fixture-password\n";
    for (index, old, new) in [
        (0, first_profile, "[wifi]\nssid=Open Guest\n"),
        (
            1,
            "[wifi-security]\npsk=changed-fixture-password\n",
            "[wifi]\nssid=Another Guest\n",
        ),
    ] {
        fs::write(&target, old).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let managed = fixture.state.read_managed_resources().unwrap();
        let source = format!("file {target:?}, content: {new:?}, mode: 0o600");
        let ordinary = fixture.bundle(&source);
        content_diff(&plan(&ordinary, Some(&managed)), old, new, "ordinary plan");

        let hidden = fixture.bundle(&format!("{source}, backup: :hidden"));
        let preview = plan(&hidden, Some(&managed));
        content_diff(&preview, "redacted", new, "hidden plan");
        assert!(!format!("{preview:?}").contains("fixture-password"));
        assert_eq!(
            preview.resources[0].backup_path.as_ref(),
            (index == 0).then_some(&backup)
        );
        assert!(!preview.resources[0].encrypted_backup());

        let applied = fixture.prepare(&hidden).execute();
        assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
        content_diff(&applied.plan, "redacted", new, "hidden apply");
        assert!(!format!("{applied:?}").contains("fixture-password"));
        assert_eq!(
            applied.backups.get(&target),
            (index == 0).then_some(&backup)
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), new);
        assert!(fs::read(&backup).unwrap() == first_profile.as_bytes());
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(!fixture.path(".wifi.nmconnection.bak.1").exists());
}

#[test]
fn hidden_backup_supports_attribute_priority_and_rejects_unknown_styles() {
    let fixture = Fixture::new();
    let ordinary = fixture.path("ordinary");
    let hidden = fixture.path("hidden");
    for path in [&ordinary, &hidden] {
        fs::write(path, b"original").unwrap();
    }
    let bundle = fixture.bundle(&format!(
        "file {ordinary:?}, content: 'managed', backup: default(:hidden)\n\
         file {ordinary:?}, backup: nil\n\
         file {hidden:?}, content: 'managed', backup: nil\n\
         file {hidden:?}, backup: force(:hidden)\n"
    ));
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["file_hidden_backup"]
    );
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    for (target, expected) in [
        (&ordinary, fixture.path("ordinary.bak")),
        (&hidden, fixture.path(".hidden.bak")),
    ] {
        let plan = prepared
            .plan()
            .resources
            .iter()
            .find(|item| &item.desired.path == target)
            .unwrap();
        assert_eq!(plan.backup_path.as_ref(), Some(&expected));
    }
    let result = prepared.execute();
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    assert_eq!(result.backups[&ordinary], fixture.path("ordinary.bak"));
    assert_eq!(result.backups[&hidden], fixture.path(".hidden.bak"));

    for bad in ["'hidden'", ":plain", "true"] {
        fs::write(
            fixture.path("hosts/lab.rb"),
            format!("file {ordinary:?}, backup: {bad}"),
        )
        .unwrap();
        let error = evaluate(fixture.root.path(), "lab")
            .unwrap_err()
            .to_string();
        assert!(error.contains("file backup"), "{error}");
    }
}
