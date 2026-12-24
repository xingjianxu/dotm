#[path = "support/state.rs"]
mod test_state;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use dotm::apply;
use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use dotm::state::StatePaths;
use nix::unistd::geteuid;
use rusqlite::Connection;
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    state: StatePaths,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("state");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o2775)).unwrap();
        fs::create_dir(root.path().join("hosts")).unwrap();
        let state = test_state::paths(&target);
        // System installations initialize these files for non-root callers.
        if !geteuid().is_root() {
            fs::write(&state.apply_lock, []).unwrap();
            fs::set_permissions(&state.apply_lock, fs::Permissions::from_mode(0o660)).unwrap();
            fs::write(&state.database, []).unwrap();
            fs::set_permissions(&state.database, fs::Permissions::from_mode(0o664)).unwrap();
        }
        Self { root, state }
    }

    fn path(&self, relative: &str) -> std::path::PathBuf {
        self.root.path().join(relative)
    }

    fn package(&self, declaration: String) -> VerifiedBundle {
        fs::write(self.path("hosts/lab.rb"), declaration).unwrap();
        let output = Cache::at(self.path("cache"))
            .build(self.root.path(), "lab")
            .unwrap();
        read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap()
    }

    fn package_config(&self, declaration: String) -> VerifiedBundle {
        // Exercise the target on temporary paths. Bundle tests verify that the real
        // build entry accepts the marker only from built-in modules and features.
        let mut bundle = self.package(declaration);
        bundle.manifest.declarations[0].attributes.insert(
            "package_config".to_owned(),
            serde_json::json!({"package": null, "service": null}),
        );
        bundle
    }

    fn prepare<'a>(&'a self, bundle: &'a VerifiedBundle) -> apply::PreparedApply<'a> {
        apply::prepare(
            bundle,
            &self.state,
            Path::new("/nonexistent/dotm/config.toml"),
        )
        .unwrap()
    }
}

#[test]
fn explicit_symlink_ownership_requires_the_capability_and_changes_only_the_link() {
    let fixture = Fixture::new();
    let link = fixture.path("alias");
    let referent = fixture.path("referent");
    fs::write(&referent, "original").unwrap();
    symlink("referent", &link).unwrap();
    let original = fs::metadata(&referent).unwrap();
    let link_inode = fs::symlink_metadata(&link).unwrap().ino();
    let legacy = fixture.package(format!("symlink {link:?}, to: 'referent'"));
    assert_eq!(legacy.manifest.format_version, 1);
    assert!(legacy.manifest.required_capabilities.is_empty());

    // A non-root caller must learn that elevation is needed before binding the host.
    let uid = if original.uid() == 0 { 65534 } else { 0 };
    let gid = if original.gid() == 0 { 65534 } else { 0 };
    let bundle = fixture.package(format!(
        "symlink {link:?}, to: 'referent', owner: {uid}, group: {gid}"
    ));
    assert_eq!(bundle.manifest.required_capabilities, ["symlink_ownership"]);
    assert_eq!(bundle.manifest.format_version, 2);
    let prepared = fixture.prepare(&bundle);
    let changes = &prepared.plan().resources[0].diff;
    assert_eq!(
        changes.iter().map(|v| v.attribute).collect::<Vec<_>>(),
        ["owner", "group"]
    );
    if geteuid().is_root() {
        assert_eq!(prepared.execute().exit_code, 0);
        let changed = fs::symlink_metadata(&link).unwrap();
        assert_eq!(
            (changed.uid(), changed.gid(), changed.ino()),
            (uid, gid, link_inode)
        );

        // Updating the target string keeps undeclared ownership of the previous link.
        let changed_target =
            fixture.package(format!("symlink {link:?}, to: 'dangling', owner: {uid}"));
        assert_eq!(fixture.prepare(&changed_target).execute().exit_code, 0);
        let changed = fs::symlink_metadata(&link).unwrap();
        assert_eq!((changed.uid(), changed.gid()), (uid, gid));
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("dangling"));
    } else {
        assert_eq!(prepared.exit_code(), 3, "{:?}", prepared.plan());
        assert_eq!(prepared.execute().exit_code, 3);
        assert_eq!(fixture.state.read_binding().unwrap(), None);
        assert_eq!(fs::symlink_metadata(&link).unwrap().ino(), link_inode);
    }
    let untouched = fs::metadata(&referent).unwrap();
    assert_eq!(
        (untouched.uid(), untouched.gid(), untouched.ino()),
        (original.uid(), original.gid(), original.ino())
    );
    assert_eq!(fs::read(&referent).unwrap(), b"original");
}

fn test_program(name: &str) -> std::path::PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(name))
        .find(|path| path.is_absolute() && path.is_file())
        .unwrap()
}

#[test]
fn symlink_validation_checks_the_staged_relative_link_before_backup_or_publish() {
    let fixture = Fixture::new();
    let link = fixture.path("localtime");
    let referent = fixture.path("zone");
    fs::write(&link, "original").unwrap();
    let inode = fs::symlink_metadata(&link).unwrap().ino();
    let test = test_program("test");
    let bundle = fixture.package(format!(
        "symlink {link:?}, to: 'zone', validate: [{test:?}, '-f', '%s']"
    ));
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(bundle.manifest.required_capabilities, ["symlink_validate"]);
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 0);
    assert_ne!(prepared.execute().exit_code, 0);
    assert_eq!(fs::symlink_metadata(&link).unwrap().ino(), inode);
    assert_eq!(fs::read(&link).unwrap(), b"original");
    assert!(!fixture.path("localtime.bak").exists());
    assert!(fs::read_dir(fixture.root.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".dotm-")
    }));

    fs::write(&referent, "timezone").unwrap();
    let applied = fixture.prepare(&bundle).execute();
    assert_eq!(applied.exit_code, 0);
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("zone"));
    assert_eq!(fs::read(&link).unwrap(), b"timezone");
    assert_eq!(fs::read(&applied.backups[&link]).unwrap(), b"original");
    let inode = fs::symlink_metadata(&link).unwrap().ino();
    fs::remove_file(&referent).unwrap();
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    assert_eq!(fs::symlink_metadata(&link).unwrap().ino(), inode);

    let cleared = fixture.package(format!(
        "symlink {link:?}, to: 'missing', validate: default([{test:?}, '-f', '%s'])\n\
         symlink {link:?}, to: 'missing', validate: nil"
    ));
    assert_eq!(cleared.manifest.required_capabilities, ["symlink_validate"]);
    assert_eq!(fixture.prepare(&cleared).execute().exit_code, 0);
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("missing"));
}

#[test]
fn symlink_validator_uses_the_open_directory_if_the_public_ancestor_is_replaced() {
    let fixture = Fixture::new();
    let parent = fixture.path("configured");
    let moved = fixture.path("moved");
    let substitute = fixture.path("substitute");
    fs::create_dir(&parent).unwrap();
    fs::create_dir(&substitute).unwrap();
    fs::write(substitute.join("zone"), "different referent").unwrap();
    fs::write(parent.join("alias"), "original").unwrap();
    let path = parent.join("alias");

    let sh = test_program("sh");
    let mv = test_program("mv");
    let ln = test_program("ln");
    let swap_parent = r#"
      "$2" -- "$3" "$4"
      "$2" -- "$5" "$3"
      "$6" -s zone "$3/${1##*/}"
      test -f "$1"
    "#;
    let bundle = fixture.package(format!(
        "symlink {path:?}, to: 'zone', validate: [\
          {sh:?}, '-ec', {swap_parent:?}, 'validate', '%s', {mv:?}, {parent:?}, {moved:?}, {substitute:?}, {ln:?}]"
    ));

    assert_ne!(fixture.prepare(&bundle).execute().exit_code, 0);
    assert_eq!(fs::read(moved.join("alias")).unwrap(), b"original");
    assert!(!moved.join("alias.bak").exists());
}

#[test]
fn applies_and_adopts_without_replacing_existing_content() {
    let fixture = Fixture::new();
    let matching = fixture.path("matching");
    let new = fixture.path("new");
    fs::write(&matching, b"match").unwrap();
    let before = fs::metadata(&matching).unwrap();
    let bundle = fixture.package(format!(
        "file {:?}, content: 'match', mode: 0o600\nfile {:?}, content: 'create', mode: 0o640\n",
        matching, new,
    ));

    assert_eq!(fixture.prepare(&bundle).exit_code(), 0);
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    let applied = fs::metadata(&matching).unwrap();
    assert_eq!(applied.ino(), before.ino());
    assert_eq!(applied.mtime_nsec(), before.mtime_nsec());
    assert_eq!(applied.mode() & 0o7777, 0o600);
    assert_eq!(fs::read(&new).unwrap(), b"create");
    assert_eq!(
        fixture.state.read_binding().unwrap().as_deref(),
        Some("lab")
    );
    assert_eq!(fixture.state.read_managed_resources().unwrap().len(), 2);
    assert!(!fixture.path("matching.bak").exists());
    assert!(!fixture.path("new.bak").exists());
    let new_before = fs::metadata(&new).unwrap();
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    assert_eq!(fs::metadata(&new).unwrap().ino(), new_before.ino());
    let db = Connection::open(&fixture.state.database).unwrap();
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
}

#[test]
fn restores_the_first_binary_original_after_unchanged_takeover_and_updates() {
    use dotm::target::withdrawal::{Decision, Resolution};

    let fixture = Fixture::new();
    let original = fixture.path("app.conf");
    let previous_backup = fixture.path("app.conf.bak");
    let original_bytes = b"original\0\xff\n";
    fs::write(&original, original_bytes).unwrap();
    fs::set_permissions(&original, fs::Permissions::from_mode(0o440)).unwrap();
    fs::write(&previous_backup, b"previous").unwrap();
    let bundle = fixture.package(format!("file {original:?}, mode: 0o440"));
    let outcome = fixture.prepare(&bundle).execute();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
    let backup = &outcome.backups[&original];
    assert_eq!(fs::read(backup).unwrap(), original_bytes);
    assert_eq!(fs::metadata(backup).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(fs::read(&previous_backup).unwrap(), b"previous");

    let update = fixture.package(format!(
        "file {original:?}, content: 'updated', mode: 0o644"
    ));
    assert!(fixture.prepare(&update).execute().backups.is_empty());
    assert_eq!(fs::read(&original).unwrap(), b"updated");
    let empty = fixture.package("# withdraw".into());
    let deferred = fixture.prepare(&empty).execute();
    assert!(matches!(
        deferred.withdrawals[&original],
        Resolution::Deferred
    ));
    let restored = withdraw(&fixture, &empty, Decision::Restore);
    assert_eq!(restored.exit_code, 0, "{:?}", restored.plan);
    assert!(matches!(
        restored.withdrawals[&original],
        Resolution::Restored
    ));
    assert_eq!(fs::read(&original).unwrap(), original_bytes);
    assert_eq!(fs::metadata(&original).unwrap().mode() & 0o7777, 0o440);
    assert!(!backup.exists());
    assert_eq!(fs::read(&previous_backup).unwrap(), b"previous");
}

fn withdraw(
    fixture: &Fixture,
    bundle: &VerifiedBundle,
    decision: dotm::target::withdrawal::Decision,
) -> apply::ApplyOutcome {
    use dotm::target::withdrawal::Decisions;
    let prepared = fixture.prepare(bundle);
    let candidate = &prepared.plan().delete_candidates[0];
    let decisions =
        Decisions::for_bundle(bundle.sha256(), vec![candidate.confirm(decision)]).unwrap();
    drop(prepared);
    apply::prepare_with_decisions(
        bundle,
        &fixture.state,
        Path::new("/nonexistent/dotm/config.toml"),
        Some(&decisions),
    )
    .unwrap()
    .execute_with_decisions(&decisions)
}

#[test]
fn original_store_failure_leaves_original_inode_and_registration_untouched() {
    let fixture = Fixture::new();
    let original = fixture.path("config");
    fs::write(&original, b"original").unwrap();
    fs::write(
        fixture.state.database.with_file_name("originals"),
        b"occupied",
    )
    .unwrap();
    let before = fs::metadata(&original).unwrap();
    let bundle = fixture.package(format!("file {original:?}, content: 'replacement'"));
    let outcome = fixture.prepare(&bundle).execute();
    assert_eq!((outcome.exit_code, outcome.completed), (1, 0));
    assert!(outcome.backups.is_empty());
    assert_eq!(fs::read(&original).unwrap(), b"original");
    assert_eq!(fs::metadata(&original).unwrap().ino(), before.ino());
    assert!(fixture.state.read_managed_resources().unwrap().is_empty());
}

#[test]
fn restores_a_dangling_symlink_and_rejects_changed_confirmation() {
    use dotm::target::withdrawal::{Decision, Decisions, Resolution};
    let fixture = Fixture::new();
    let path = fixture.path("config");
    symlink("original-missing", &path).unwrap();
    let bundle = fixture.package(format!("file {path:?}, content: 'managed'"));
    let applied = fixture.prepare(&bundle).execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    let empty = fixture.package("# withdraw".into());
    let prepared = fixture.prepare(&empty);
    let decisions = Decisions::for_bundle(
        empty.sha256(),
        vec![prepared.plan().delete_candidates[0].confirm(Decision::Restore)],
    )
    .unwrap();
    drop(prepared);
    fs::write(&path, b"edited after confirmation").unwrap();
    let skipped = fixture.prepare(&empty).execute_with_decisions(&decisions);
    assert!(matches!(
        skipped.withdrawals[&path],
        Resolution::SkippedChanged
    ));
    assert_eq!(fs::read(&path).unwrap(), b"edited after confirmation");
    let restored = withdraw(&fixture, &empty, Decision::Restore);
    assert_eq!(restored.exit_code, 0, "{:?}", restored.plan);
    assert_eq!(fs::read_link(path).unwrap(), Path::new("original-missing"));
}

#[test]
fn a_restore_triggers_only_a_watch_that_is_still_declared() {
    use dotm::target::withdrawal::Decision;

    let fixture = Fixture::new();
    let path = fixture.path("config");
    let log = fixture.path("calls");
    let user = nix::unistd::User::from_uid(geteuid())
        .unwrap()
        .unwrap()
        .name;
    fs::write(&path, b"original").unwrap();
    let command = format!(
        "IFS= read -r data < '{}' || :; printf '%s' \"$data\" >> '{}'",
        path.display(),
        log.display(),
    );
    let current_watch = format!(
        "for_user({user:?}) {{ action 'read', watch: {path:?}, command: ['/bin/sh', '-ec', {command:?}] }}"
    );
    let removed_watch = format!(
        "for_user({user:?}) {{ action 'removed', watch: {path:?}, command: ['/bin/sh', '-ec', 'true'] }}"
    );
    let take_over = fixture.package(format!(
        "file {path:?}, content: 'managed'\n{current_watch}\n{removed_watch}"
    ));
    let prepared = fixture.prepare(&take_over);
    if prepared.needs_privilege() && !geteuid().is_root() {
        return;
    }
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    assert_eq!(fs::read(&log).unwrap(), b"managed");
    let withdrawal = fixture.package(current_watch);
    let result = withdraw(&fixture, &withdrawal, Decision::Restore);
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    assert_eq!(result.plan.actions.len(), 1);
    assert_eq!(fs::read(&log).unwrap(), b"managedoriginal");
    assert_eq!(fixture.prepare(&withdrawal).execute().exit_code, 0);
    assert_eq!(fs::read(&log).unwrap(), b"managedoriginal");
}

#[test]
fn corrupt_original_cannot_replace_the_live_file_and_keep_archives_it() {
    use dotm::target::withdrawal::{Decision, Resolution};
    let fixture = Fixture::new();
    let path = fixture.path("config");
    fs::write(&path, b"previous").unwrap();
    let bundle = fixture.package(format!("file {path:?}, content: 'managed'"));
    let first = fixture.prepare(&bundle).execute();
    assert_eq!(first.exit_code, 0, "{:?}", first.plan);
    let backup = &first.backups[&path];
    fs::write(backup, b"damaged").unwrap();
    let empty = fixture.package("# withdraw".into());
    assert!(
        fixture.prepare(&empty).plan().delete_candidates[0]
            .original
            .as_ref()
            .unwrap()
            .unavailable
            .is_some()
    );
    let failed = withdraw(&fixture, &empty, Decision::Restore);
    assert!(matches!(failed.withdrawals[&path], Resolution::Failed));
    assert_eq!(fs::read(&path).unwrap(), b"managed");
    assert_eq!(withdraw(&fixture, &empty, Decision::Keep).exit_code, 0);
    assert!(backup.exists());
    let db = Connection::open(&fixture.state.database).unwrap();
    let status: String = db
        .query_row("SELECT status FROM file_originals", [], |row| row.get(0))
        .unwrap();
    assert_eq!(status, "archived");
}

#[test]
fn a_restoration_interrupted_before_recording_is_completed_on_retry() {
    use dotm::target::withdrawal::Decision;
    let fixture = Fixture::new();
    let path = fixture.path("config");
    fs::write(&path, b"previous").unwrap();
    let bundle = fixture.package(format!("file {path:?}, content: 'managed'"));
    let first = fixture.prepare(&bundle).execute();
    let backup = &first.backups[&path];
    let db = Connection::open(&fixture.state.database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_finish BEFORE DELETE ON managed_resources
        BEGIN SELECT RAISE(ABORT, 'injected restore finishing failure'); END;",
    )
    .unwrap();
    let empty = fixture.package("# withdraw".into());
    assert_eq!(withdraw(&fixture, &empty, Decision::Restore).exit_code, 1);
    assert_eq!(fs::read(&path).unwrap(), b"previous");
    assert!(backup.exists());
    db.execute_batch("DROP TRIGGER fail_finish").unwrap();
    let prepared = fixture.prepare(&empty);
    assert!(
        prepared.plan().delete_candidates.is_empty(),
        "{:?}",
        prepared.plan()
    );
    assert_eq!(prepared.execute().exit_code, 0);
    assert!(!backup.exists());
}

#[test]
fn preflight_does_not_preview_bytes_through_symlink_ancestors() {
    let fixture = Fixture::new();
    let outside = fixture.path("outside");
    let trap = fixture.path("trap");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), b"sentinel").unwrap();
    std::os::unix::fs::symlink(&outside, &trap).unwrap();
    let bundle = fixture.package(format!(
        "file {:?}, content: 'replace'\nfile {:?}, content: force('a')\nfile {:?}, content: force('b')\n",
        trap.join("secret"), fixture.path("forced"), fixture.path("forced")
    ));

    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 4);
    assert!(!format!("{:?}", prepared.plan()).contains("sentinel"));
    assert_eq!(prepared.execute().exit_code, 4);
    assert_eq!(fs::read(outside.join("secret")).unwrap(), b"sentinel");
}

#[test]
fn retries_first_takeover_without_another_backup_after_sqlite_failure() {
    let fixture = Fixture::new();
    let original = fixture.path("app.conf");
    fs::write(&original, b"original").unwrap();
    let old = fixture.package(format!(
        "file {:?}, content: 'old'\n",
        fixture.path("other")
    ));
    assert_eq!(fixture.prepare(&old).execute().exit_code, 0);
    let db = Connection::open(&fixture.state.database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_record BEFORE INSERT ON apply_run_resources
        WHEN NEW.path LIKE '%/app.conf' AND NEW.status = 'completed'
        BEGIN SELECT RAISE(ABORT, 'injected recording failure'); END;",
    )
    .unwrap();
    let last_success = || {
        db.query_row("SELECT bundle_sha256 FROM last_success", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    let bundle = fixture.package(format!("file {:?}, content: 'replacement'\n", original));
    let failed = fixture.prepare(&bundle).execute();
    assert_eq!((failed.exit_code, failed.completed), (1, 0));
    let backup = &failed.backups[&original];
    assert_eq!(fs::read(backup).unwrap(), b"original");
    assert_eq!(fs::read(&original).unwrap(), b"replacement");
    assert!(
        !fixture
            .state
            .read_managed_resources()
            .unwrap()
            .contains_key(&original)
    );
    assert_eq!(last_success(), old.sha256());

    let before = fs::metadata(&original).unwrap();
    db.execute_batch("DROP TRIGGER fail_record").unwrap();
    let retried = fixture.prepare(&bundle).execute();
    assert_eq!((retried.exit_code, retried.completed), (0, 1));
    assert!(retried.backups.is_empty());
    assert_eq!(fs::metadata(&original).unwrap().ino(), before.ino());
    assert_eq!(fs::read(backup).unwrap(), b"original");
    assert!(!fixture.path("app.conf.bak.1").exists());
    assert!(
        fixture
            .state
            .read_managed_resources()
            .unwrap()
            .contains_key(&original)
    );
    assert_eq!(last_success(), bundle.sha256());
}

#[test]
fn retries_recording_a_resource_when_sqlite_failed_after_its_write() {
    let fixture = Fixture::new();
    let first = fixture.path("a-first");
    let second = fixture.path("b-second");
    let declarations = |content: &str| {
        format!(
            "file {:?}, content: {content:?}\nfile {:?}, content: {content:?}\n",
            first, second
        )
    };
    let old = fixture.package(declarations("old"));
    assert_eq!(fixture.prepare(&old).execute().exit_code, 0);
    let db = Connection::open(&fixture.state.database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_record BEFORE INSERT ON apply_run_resources
        WHEN NEW.path LIKE '%/b-second' AND NEW.status = 'completed'
        BEGIN SELECT RAISE(ABORT, 'injected disk-to-database interruption'); END;",
    )
    .unwrap();
    let last_success = || {
        db.query_row("SELECT bundle_sha256 FROM last_success", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    let new = fixture.package(declarations("new"));

    let failed = fixture.prepare(&new).execute();
    assert_eq!((failed.exit_code, failed.completed), (1, 1));
    assert_eq!(fs::read(&first).unwrap(), b"new");
    assert_eq!(fs::read(&second).unwrap(), b"new");
    assert_eq!(last_success(), old.sha256());
    let before = fs::metadata(&second).unwrap();
    db.execute_batch("DROP TRIGGER fail_record").unwrap();
    let prepared = fixture.prepare(&new);
    assert!(
        prepared
            .plan()
            .resources
            .iter()
            .all(|resource| resource.change == dotm::target::Change::Unchanged)
    );
    assert_eq!(prepared.execute().exit_code, 0);
    let after = fs::metadata(&second).unwrap();
    assert_eq!(
        (after.ino(), after.mtime(), after.mtime_nsec()),
        (before.ino(), before.mtime(), before.mtime_nsec())
    );
    assert_eq!(last_success(), new.sha256());
}

#[test]
fn crashed_sqlite_transaction_is_rolled_back_by_apply() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    const CRASH_DATABASE: &str = "DOTM_TEST_CRASH_DATABASE";
    if let Some(database) = std::env::var_os(CRASH_DATABASE) {
        let db = Connection::open(database).unwrap();
        db.execute_batch(
            "PRAGMA cache_size = 4;
             BEGIN IMMEDIATE;
             UPDATE apply_runs SET status = 'failed';
             UPDATE padding SET data = randomblob(3900);",
        )
        .unwrap();
        println!("transaction spilled");
        std::thread::park();
        return;
    }

    let fixture = Fixture::new();
    let bundle = fixture.package(format!(
        "file {:?}, content: 'managed'\n",
        fixture.path("managed")
    ));
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    let db = Connection::open(&fixture.state.database).unwrap();
    db.execute_batch(
        "CREATE TABLE padding (data BLOB);
         WITH RECURSIVE idx(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM idx WHERE n < 100)
         INSERT INTO padding SELECT zeroblob(3900) FROM idx;",
    )
    .unwrap();
    drop(db);
    let mut crash = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "crashed_sqlite_transaction_is_rolled_back_by_apply",
            "--nocapture",
        ])
        .env(CRASH_DATABASE, &fixture.state.database)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(crash.stdout.take().unwrap());
    let ready = stdout
        .lines()
        .map_while(Result::ok)
        .any(|line| line == "transaction spilled");
    crash.kill().unwrap();
    crash.wait().unwrap();
    assert!(ready);
    assert!(fixture.state.read_binding().is_err());
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    let db = Connection::open(&fixture.state.database).unwrap();
    let survived: i64 = db
        .query_row(
            "SELECT count(*) FROM apply_runs WHERE status = 'succeeded'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(survived, 2);
}

#[test]
fn withdrawing_last_declaration_defers_until_a_matching_confirmation() {
    use dotm::target::withdrawal::{Decision, Decisions};

    let fixture = Fixture::new();
    let path = fixture.path("managed");
    let link = fixture.path("dangling");
    let directory = fixture.path("preserved");
    let first = fixture.package(format!(
        "file {:?}, content: 'first'\nsymlink {:?}, to: 'missing'\ndirectory {:?}\n",
        path, link, directory,
    ));
    assert_eq!(fixture.prepare(&first).execute().exit_code, 0);
    let empty = fixture.package("# empty\n".into());
    let deferred = fixture.prepare(&empty).execute();
    assert_eq!(deferred.exit_code, 0);
    assert_eq!(deferred.plan.delete_candidates.len(), 2);
    let db = Connection::open(&fixture.state.database).unwrap();
    let count = |table: &str| {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get::<_, u64>(0)
        })
        .unwrap()
    };
    assert_eq!(count("pending_withdrawals"), 2);
    assert_eq!(count("deletion_events"), 0);

    let prepared = fixture.prepare(&empty);
    let decisions = Decisions::for_bundle(
        empty.sha256(),
        prepared
            .plan()
            .delete_candidates
            .iter()
            .map(|candidate| candidate.confirm(Decision::Delete))
            .collect(),
    )
    .unwrap();
    drop(prepared);
    fs::write(&path, b"user edit").unwrap();
    let result = fixture.prepare(&empty).execute_with_decisions(&decisions);
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    assert_eq!(fs::read(&path).unwrap(), b"user edit");
    assert!(fs::symlink_metadata(&link).is_err());
    assert!(directory.is_dir());
    assert_eq!(count("pending_withdrawals"), 1);
    assert_eq!(count("deletion_events"), 1);

    let new = fixture.package("# new package\n".into());
    assert_eq!(
        fixture
            .prepare(&new)
            .execute_with_decisions(&decisions)
            .exit_code,
        4
    );
    let prepared = fixture.prepare(&empty);
    let candidate = &prepared.plan().delete_candidates[0];
    assert!(candidate.locally_modified.unwrap());
    let decisions =
        Decisions::for_bundle(empty.sha256(), vec![candidate.confirm(Decision::Keep)]).unwrap();
    assert_eq!(prepared.execute_with_decisions(&decisions).exit_code, 0);
    assert!(path.is_file());
    assert_eq!(count("pending_withdrawals"), 0);
    assert_eq!(count("deletion_events"), 1);
    assert!(fixture.prepare(&empty).plan().delete_candidates.is_empty());
}

#[test]
fn recovers_a_staged_deletion_after_its_event_transaction_fails() {
    use dotm::target::withdrawal::{Decision, Decisions};

    let fixture = Fixture::new();
    let parent = fixture.path("initial-parent");
    let moved = fixture.path("moved-parent");
    fs::create_dir(&parent).unwrap();
    let path = parent.join("withdrawn");
    let before = fixture.package(format!("file {path:?}, content: 'managed'\n"));
    assert_eq!(fixture.prepare(&before).execute().exit_code, 0);
    let withdrawn = fixture.package("# withdraw\n".to_owned());
    let prepared = fixture.prepare(&withdrawn);
    let decisions = Decisions::for_bundle(
        withdrawn.sha256(),
        vec![prepared.plan().delete_candidates[0].confirm(Decision::Delete)],
    )
    .unwrap();
    let db = Connection::open(&fixture.state.database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_deletion_event BEFORE INSERT ON deletion_events
         BEGIN SELECT RAISE(ABORT, 'injected deletion event recording failure'); END;",
    )
    .unwrap();
    let outcome = prepared.execute_with_decisions(&decisions);
    assert_eq!(outcome.exit_code, 1, "{:?}", outcome.plan);
    assert!(!path.exists());
    let (run, stage): (i64, String) = db
        .query_row("SELECT run_id, stage FROM deletion_intents", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    let stage_name = stage;
    let stage = parent.join(&stage_name);
    assert_eq!(fs::read(stage.join("entry")).unwrap(), b"managed");
    let events = || {
        db.query_row("SELECT count(*) FROM deletion_events", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    let last_success = || {
        db.query_row("SELECT bundle_sha256 FROM last_success", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(events(), 0);
    assert_eq!(last_success(), before.sha256());

    db.execute_batch("DROP TRIGGER fail_deletion_event")
        .unwrap();
    fs::rename(&parent, &moved).unwrap();
    for replacement_parent in [false, true] {
        if replacement_parent {
            fs::create_dir(&parent).unwrap();
        }
        let error = apply::prepare(
            &withdrawn,
            &fixture.state,
            Path::new("/nonexistent/dotm/config.toml"),
        )
        .err()
        .expect("lost staging location must block recovery");
        assert_eq!(error.code, 1);
        assert!(error.issue.message.contains("cannot recover withdrawal"));
        assert_eq!(events(), 0);
        assert_eq!(last_success(), before.sha256());
        assert_eq!(
            db.query_row("SELECT count(*) FROM deletion_intents", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            fs::read(moved.join(&stage_name).join("entry")).unwrap(),
            b"managed"
        );
    }
    fs::remove_dir(&parent).unwrap();
    fs::rename(&moved, &parent).unwrap();

    // Simulate an intent persisted before the rename, with the original
    // still in place. A database error clearing it must retain the empty stage.
    let parked = stage.join("entry");
    fs::rename(&parked, &path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_intent_cleanup BEFORE DELETE ON deletion_intents
         BEGIN SELECT RAISE(ABORT, 'injected intent cleanup failure'); END;",
    )
    .unwrap();
    let error = apply::prepare(
        &withdrawn,
        &fixture.state,
        Path::new("/nonexistent/dotm/config.toml"),
    )
    .err()
    .expect("intent cleanup failed");
    assert!(
        error
            .issue
            .message
            .contains("injected intent cleanup failure")
    );
    assert!(stage.is_dir());
    assert_eq!(events(), 0);
    assert_eq!(last_success(), before.sha256());
    assert_eq!(fs::read(&path).unwrap(), b"managed");
    db.execute_batch("DROP TRIGGER fail_intent_cleanup")
        .unwrap();
    fs::rename(&path, &parked).unwrap();

    let retry = fixture.prepare(&withdrawn);
    assert!(retry.plan().delete_candidates.is_empty());
    assert_eq!(retry.execute().exit_code, 0);
    assert_eq!(events(), 1);
    assert_eq!(last_success(), withdrawn.sha256());
    assert!(!stage.exists());
    assert_eq!(
        db.query_row("SELECT run_id FROM deletion_events", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        run,
    );
    assert_eq!(fixture.prepare(&withdrawn).execute().exit_code, 0);
    assert_eq!(events(), 1);
}

#[test]
fn coalesces_action_paths_and_retries_with_the_current_command() {
    let fixture = Fixture::new();
    let first = fixture.path("first-action-input");
    let second = fixture.path("second-action-input");
    let log = fixture.path("calls");
    fs::write(&first, b"one").unwrap();
    fs::write(&second, b"two").unwrap();
    let account = nix::unistd::User::from_uid(geteuid())
        .unwrap()
        .unwrap()
        .name;
    let root = geteuid().is_root();
    let declarations = |first_content, second_content, mode, command: &str, watch| {
        format!(
            "{}file {:?}, content: {:?}, mode: {}\nfile {:?}, content: {:?}\n{}\n{}",
            if root {
                String::new()
            } else {
                format!("for_user {account:?} do\n")
            },
            first,
            first_content,
            mode,
            second,
            second_content,
            if watch {
                format!(
                    "action 'refresh', watch: [{:?}, {:?}], command: ['/bin/sh', '-c', {:?}]",
                    first, second, command
                )
            } else {
                String::new()
            },
            if root { "" } else { "end\n" }
        )
    };
    let ok = format!("printf 'ok\\n' >> '{}'", log.display());
    let fails = "printf 'action stdout'; printf 'action stderr' >&2; exit 7";
    let first_apply = fixture.package(declarations("one", "two", "0o600", &ok, true));
    assert_eq!(first_apply.manifest.format_version, 2);
    assert_eq!(first_apply.manifest.required_capabilities, ["action"]);
    assert_eq!(fixture.prepare(&first_apply).execute().exit_code, 0);
    assert!(
        !log.exists(),
        "adopting matching bytes must not run an action"
    );

    let changed = fixture.package(declarations("ONE", "TWO", "0o640", fails, true));
    let prepared = fixture.prepare(&changed);
    if prepared.needs_privilege() {
        // A login's inherited groups can differ from NSS after an account update.
        assert!(!root);
        assert_eq!(prepared.exit_code(), 3, "{:?}", prepared.plan());
        assert!(
            prepared.plan().incomplete_reasons[0]
                .message
                .contains("and its groups")
        );
        return;
    }
    let result = prepared.execute();
    assert_eq!(result.exit_code, 1, "{:?}", result.plan);
    let diagnostic = format!("{:?}", result.plan.errors);
    assert!(diagnostic.contains("action stdout") && diagnostic.contains("action stderr"));
    assert_eq!(fs::read(&first).unwrap(), b"ONE");
    assert_eq!(fs::read(&second).unwrap(), b"TWO");

    let retry = fixture.package(declarations("ONE", "TWO", "0o600", &ok, true));
    let prepared = fixture.prepare(&retry);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    assert_eq!(prepared.execute().exit_code, 0);
    assert_eq!(fs::read_to_string(&log).unwrap(), "ok\n");
    assert_eq!(fixture.prepare(&retry).execute().exit_code, 0);
    assert_eq!(fs::read_to_string(&log).unwrap(), "ok\n");

    let mode_only = fixture.package(declarations("ONE", "TWO", "0o640", &ok, true));
    assert_eq!(fixture.prepare(&mode_only).execute().exit_code, 0);
    assert_eq!(fs::read_to_string(&log).unwrap(), "ok\n");
}

#[test]
fn conflicting_actions_for_a_new_account_fail_before_binding() {
    let fixture = Fixture::new();
    let account = format!("dotm-uncreated-{}", std::process::id());
    let path = fixture.path("watched");
    let bundle = fixture.package(format!(
        "account {account:?}\nfor_user {account:?} do\n\
         action 'update', watch: [{path:?}], command: ['/bin/true']\n\
         action 'update', watch: [{path:?}], command: ['/bin/false']\nend\n"
    ));
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 4, "{:?}", prepared.plan());
    let issue = &prepared.plan().errors[0];
    assert!(issue.message.contains("conflicting definitions"));
    assert_eq!(issue.sources.len(), 2);
    assert_eq!(prepared.execute().exit_code, 4);
    assert_eq!(fixture.state.read_binding().unwrap(), None);
    assert!(!path.exists());
}

#[test]
fn incompatible_install_policies_for_one_action_fail_before_binding() {
    let fixture = Fixture::new();
    let path = fixture.path("watched");
    let bundle = fixture.package(format!(
        "file {path:?}, content: 'do not write'\n\
         action 'update', watch: {path:?}, command: ['/bin/true'], on_install: :run\n\
         action 'update', watch: {path:?}, command: ['/bin/true'], on_install: :skip\n"
    ));
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 4, "{:?}", prepared.plan());
    let issue = &prepared.plan().errors[0];
    assert!(issue.message.contains("conflicting definitions for action"));
    assert_eq!(issue.sources.len(), 2);
    assert_eq!(prepared.execute().exit_code, 4);
    assert_eq!(fixture.state.read_binding().unwrap(), None);
    assert!(!path.exists());
}

#[test]
fn ordinary_apply_keeps_watch_semantics_for_both_install_policies() {
    let fixture = Fixture::new();
    let watched = fixture.path("watched");
    let log = fixture.path("calls");
    let account = nix::unistd::User::from_uid(geteuid())
        .unwrap()
        .unwrap()
        .name;
    fs::write(&watched, "first").unwrap();
    let declaration = |content| {
        let run = format!("printf 'run\\n' >> '{}'", log.display());
        let skip = format!("printf 'skip\\n' >> '{}'", log.display());
        format!(
            "for_user {account:?} do\n\
             file {watched:?}, content: {content:?}\n\
             action 'run', watch: {watched:?}, command: ['/bin/sh', '-c', {run:?}], on_install: :run\n\
             action 'skip', watch: {watched:?}, command: ['/bin/sh', '-c', {skip:?}], on_install: :skip\n\
             end\n"
        )
    };
    let first = fixture.package(declaration("first"));
    let initial = fixture.prepare(&first).execute();
    assert_eq!(initial.exit_code, 0, "{:?}", initial.plan);
    assert!(!log.exists(), "adopting matching bytes ran an action");

    let changed = fixture.package(declaration("changed"));
    let updated = fixture.prepare(&changed);
    if updated.needs_privilege() && !geteuid().is_root() {
        assert!(
            updated.plan().incomplete_reasons[0]
                .message
                .contains("and its groups")
        );
        return;
    }
    let result = updated.execute();
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    let contents = fs::read_to_string(&log).unwrap();
    let mut calls: Vec<_> = contents.lines().collect();
    calls.sort_unstable();
    assert_eq!(calls, ["run", "skip"]);
    assert_eq!(fixture.prepare(&changed).execute().exit_code, 0);
    assert_eq!(fs::read_to_string(&log).unwrap(), contents);
}

#[test]
fn recovers_only_the_published_inode_after_an_action_write_checkpoint() {
    for replace_externally in [false, true] {
        let fixture = Fixture::new();
        let target = fixture.path("watched");
        let marker = fixture.path("ran");
        let baseline = fixture.package(format!("file {target:?}, content: 'before'\n"));
        assert_eq!(fixture.prepare(&baseline).execute().exit_code, 0);
        let account = nix::unistd::User::from_uid(geteuid())
            .unwrap()
            .unwrap()
            .name;
        let action = format!(
            "action 'reload', watch: [{target:?}], command: ['/bin/sh', '-c', 'printf ran > {}']",
            marker.display()
        );
        let action = if geteuid().is_root() {
            action
        } else {
            format!("for_user {account:?} do\n{action}\nend")
        };
        let bundle = fixture.package(format!("file {target:?}, content: 'after'\n{action}\n"));
        let db = Connection::open(&fixture.state.database).unwrap();
        db.execute_batch(
            "CREATE TRIGGER file_record_failure BEFORE INSERT ON apply_run_resources
             WHEN NEW.status = 'completed' BEGIN SELECT RAISE(ABORT, 'file checkpoint'); END",
        )
        .unwrap();
        let prepared = fixture.prepare(&bundle);
        if prepared.needs_privilege() {
            assert!(!geteuid().is_root());
            assert_eq!(prepared.exit_code(), 3);
            return;
        }
        assert_eq!(prepared.execute().exit_code, 1);
        assert_eq!(fs::read(&target).unwrap(), b"after");
        assert!(!marker.exists());
        let before = fs::metadata(&target).unwrap();
        if replace_externally {
            // Keep the published inode linked, so the substitute cannot reuse it.
            fs::rename(&target, fixture.path("parked")).unwrap();
            fs::write(&target, b"after").unwrap();
            assert_ne!(fs::metadata(&target).unwrap().ino(), before.ino());
        } else {
            let times = fs::FileTimes::new()
                .set_modified(before.modified().unwrap() + std::time::Duration::from_secs(3));
            fs::File::options()
                .write(true)
                .open(&target)
                .unwrap()
                .set_times(times)
                .unwrap();
            let after = fs::metadata(&target).unwrap();
            assert_eq!(before.ino(), after.ino());
            assert_ne!(before.modified().unwrap(), after.modified().unwrap());
        }
        db.execute("DROP TRIGGER file_record_failure", []).unwrap();
        let prepared = fixture.prepare(&bundle);
        assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
        assert_eq!(prepared.execute().exit_code, 0);
        assert_eq!(marker.exists(), !replace_externally);
        let remaining = db
            .query_row("SELECT COUNT(*) FROM action_write_intents", [], |row| {
                row.get::<_, usize>(0)
            })
            .unwrap();
        assert_eq!(remaining, 0);
    }
}

#[test]
fn mixed_environment_withdrawals_report_each_attempted_path() {
    use apply::ResourceResult::{Completed, Failed};
    for failure in [None, Some("a-unit"), Some("b-assignment")] {
        let f = Fixture::new();
        let unit = f.path("a-unit");
        let ordinary = f.path("b-assignment");
        let bundle = f.package(format!(
            "file {unit:?}, content: 'one'\nfile {ordinary:?}, content: 'one'"
        ));
        assert_eq!(f.prepare(&bundle).execute().exit_code, 0);
        let db = Connection::open(&f.state.database).unwrap();
        let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(b"one"));
        for (path, artifact) in [(&unit, "UnitValues"), (&ordinary, "Assignments")] {
            let record = serde_json::json!({"artifact":artifact,"digest":digest,"account":null});
            db.execute(
                "INSERT INTO environment_files(path,published) VALUES(?1,?2)",
                [path.to_str().unwrap(), &record.to_string()],
            )
            .unwrap();
        }
        drop(db);
        let empty = f.package(String::new());
        let prepared = f.prepare(&empty);
        assert_eq!(prepared.plan().resources[0].desired.path, unit);
        if let Some(name) = failure {
            fs::write(f.path(name), "changed").unwrap();
        }
        let r = prepared.execute();
        let (statuses, contents, count) = match failure {
            None => ([Some(Completed), Some(Completed)], ["", ""], 2),
            Some("a-unit") => ([Some(Failed), Some(Completed)], ["changed", ""], 1),
            _ => ([None, Some(Failed)], ["one", "changed"], 0),
        };
        assert_eq!(r.completed, count);
        assert_eq!(r.exit_code, u8::from(failure.is_some()));
        for (i, path) in [unit, ordinary].iter().enumerate() {
            assert_eq!(r.results.get(path).copied(), statuses[i]);
            assert_eq!(fs::read_to_string(path).unwrap(), contents[i]);
        }
    }
}

#[test]
fn new_file_after_preflight_requires_review_before_backup() {
    let f = Fixture::new();
    let path = f.path("package.conf");
    let b = f.package(format!("file {path:?}, content: 'configured'"));
    let prepared = f.prepare(&b);
    fs::write(&path, "package default").unwrap();
    let r = prepared.execute();
    assert_eq!(r.exit_code, 1);
    assert!(
        r.plan.errors[0].message.contains("dotm plan"),
        "{:?}",
        r.plan.errors
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "package default");
    assert!(f.prepare(&b).plan().resources[0].backup_path.is_some());
}

#[test]
fn ordinary_apply_initializes_disk_ownership_tables_in_an_existing_database() {
    let fixture = Fixture::new();
    let connection = Connection::open(&fixture.state.database).unwrap();
    connection
        .execute_batch(dotm::state::HOST_BINDING_SCHEMA)
        .unwrap();
    drop(connection);

    let bundle = fixture.package(String::new());
    let outcome = fixture.prepare(&bundle).execute();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan.errors);

    let connection = Connection::open(&fixture.state.database).unwrap();
    let owned: u64 = connection
        .query_row("SELECT count(*) FROM managed_disks_fstab", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(owned, 0);
}

#[test]
fn package_config_keeps_original_attributes_across_overrides_drift_and_deletion() {
    let fixture = Fixture::new();
    let path = fixture.path("native.conf");
    fs::write(&path, "vendor").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o641)).unwrap();
    let original = fs::metadata(&path).unwrap();
    let attrs = || {
        let current = fs::metadata(&path).unwrap();
        (current.uid(), current.gid(), current.mode() & 0o7777)
    };
    let declaration = format!("file {path:?}, content: 'managed'\n");
    let bundle = fixture.package_config(declaration.clone());
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    assert_eq!(attrs(), (original.uid(), original.gid(), 0o641));
    assert_eq!(fs::read(&path).unwrap(), b"vendor");
    let outcome = prepared.execute();
    assert_eq!(outcome.exit_code, 0);
    let backup = &outcome.backups[&path];
    assert_eq!(fs::read(backup).unwrap(), b"vendor");
    assert_eq!(attrs(), (original.uid(), original.gid(), 0o641));

    let inode = fs::metadata(&path).unwrap().ino();
    let mode_override =
        fixture.package_config(format!("{declaration}file {path:?}, mode: 0o600\n"));
    let independent_override = if geteuid().is_root() {
        let uid = if original.uid() == 0 { 65534 } else { 0 };
        let gid = if original.gid() == 0 { 65534 } else { 0 };
        let override_all = fixture.package_config(format!(
            "{declaration}file {path:?}, owner: {uid}, group: {gid}, mode: 0o600\n"
        ));
        assert_eq!(fixture.prepare(&override_all).execute().exit_code, 0);
        assert_eq!(attrs(), (uid, gid, 0o600));

        let keep_group =
            fixture.package_config(format!("{declaration}file {path:?}, group: {gid}\n"));
        assert_eq!(fixture.prepare(&keep_group).execute().exit_code, 0);
        assert_eq!(attrs(), (original.uid(), gid, 0o641));
        keep_group
    } else {
        mode_override
    };
    assert_eq!(
        fixture.prepare(&independent_override).execute().exit_code,
        0
    );
    let prepared = fixture.prepare(&bundle);
    assert!(!prepared.plan().resources[0].diff.is_empty());
    assert_eq!(prepared.execute().exit_code, 0);
    assert_eq!(attrs(), (original.uid(), original.gid(), 0o641));
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    assert_eq!(fs::read(&path).unwrap(), b"managed");

    fs::set_permissions(&path, fs::Permissions::from_mode(0o777)).unwrap();
    let prepared = fixture.prepare(&bundle);
    let diff = &prepared.plan().resources[0].diff;
    assert_eq!(
        diff.iter().map(|entry| entry.attribute).collect::<Vec<_>>(),
        ["mode"]
    );
    assert_eq!(prepared.execute().exit_code, 0);
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    assert_eq!(attrs(), (original.uid(), original.gid(), 0o641));

    fs::remove_file(&path).unwrap();
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    assert_eq!(attrs(), (original.uid(), original.gid(), 0o641));
    assert_eq!(fs::read(&path).unwrap(), b"managed");
    assert_eq!(fs::read(backup).unwrap(), b"vendor");
    assert!(!fixture.path("native.conf.bak.1").exists());
    assert!(fixture.prepare(&bundle).plan().resources[0].diff.is_empty());
}

#[test]
fn package_config_adopts_old_state_and_rejects_invalid_inputs_before_writing() {
    let fixture = Fixture::new();
    let path = fixture.path("native.conf");
    let legacy = fixture.package(format!("file {path:?}, content: 'old', mode: 0o600"));
    assert_eq!(fixture.prepare(&legacy).execute().exit_code, 0);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o643)).unwrap();

    let declaration = format!("file {path:?}, content: 'new'");
    let invalid = fixture.package_config(format!("{declaration}, validate: ['/bin/false', '%s']"));
    assert_ne!(fixture.prepare(&invalid).execute().exit_code, 0);
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o643);
    assert!(!fixture.path("native.conf.bak").exists());

    let bundle = fixture.package_config(declaration.clone());
    let prepared = fixture.prepare(&bundle);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o645)).unwrap();
    assert_ne!(prepared.execute().exit_code, 0);
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o645);

    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o645);
    assert!(!fixture.path("native.conf.bak").exists());

    let updated = fixture.package_config(format!("file {path:?}, content: 'next'"));
    let prepared = fixture.prepare(&updated);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    let referent = fixture.path("outside");
    fs::rename(&path, &referent).unwrap();
    symlink(&referent, &path).unwrap();
    assert_ne!(prepared.execute().exit_code, 0);
    assert_eq!(fs::read_link(&path).unwrap(), referent);
    assert_eq!(fs::read(&referent).unwrap(), b"new");
}

#[test]
fn package_config_retry_restores_baseline_after_recording_failure_with_an_override() {
    let fixture = Fixture::new();
    let path = fixture.path("native.conf");
    fs::write(&path, b"vendor").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o641)).unwrap();
    let init = fixture.package("# initialize state".to_owned());
    assert_eq!(fixture.prepare(&init).execute().exit_code, 0);
    let db = Connection::open(&fixture.state.database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_package_config_record BEFORE INSERT ON apply_run_resources
         WHEN NEW.path LIKE '%/native.conf' AND NEW.status = 'completed'
         BEGIN SELECT RAISE(ABORT, 'injected recording failure'); END;",
    )
    .unwrap();

    let declaration = format!("file {path:?}, content: 'changed'\n");
    let overridden = fixture.package_config(format!("{declaration}file {path:?}, mode: 0o600\n"));
    let failed = fixture.prepare(&overridden).execute();
    assert_eq!(failed.exit_code, 1, "{failed:?}");
    let backup = &failed.backups[&path];
    assert_eq!(fs::read(backup).unwrap(), b"vendor");
    assert_eq!(fs::read(&path).unwrap(), b"changed");
    let replaced = fs::metadata(&path).unwrap();
    assert_eq!(replaced.mode() & 0o7777, 0o600);

    db.execute_batch("DROP TRIGGER fail_package_config_record")
        .unwrap();
    let retried = fixture.prepare(&overridden).execute();
    assert_eq!(retried.exit_code, 0, "{retried:?}");
    assert!(retried.backups.is_empty());
    let bundle = fixture.package_config(declaration);
    assert_eq!(fixture.prepare(&bundle).execute().exit_code, 0);
    let restored = fs::metadata(&path).unwrap();
    assert_eq!(
        (restored.ino(), restored.mode() & 0o7777),
        (replaced.ino(), 0o641)
    );
    assert!(!fixture.path("native.conf.bak.1").exists());
}
