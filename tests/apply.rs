use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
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
        let state = StatePaths {
            database: target.join("state.db"),
            apply_lock: target.join("apply.lock"),
        };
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
fn backup_required_rejects_all_operations_before_binding() {
    let fixture = Fixture::new();
    let first = fixture.path("a-first");
    let original = fixture.path("z-existing");
    fs::write(&original, b"original").unwrap();
    let bundle = fixture.package(format!(
        "file {:?}, content: 'skip'\nfile {:?}, content: 'replacement'\n",
        first, original,
    ));

    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 4);
    assert_eq!(prepared.execute().exit_code, 4);
    assert!(!first.exists());
    assert_eq!(fs::read(&original).unwrap(), b"original");
    assert_eq!(fixture.state.read_binding().unwrap(), None);
}

#[test]
fn apply_json_errors_have_a_single_apply_report() {
    let output = Command::new(env!("CARGO_BIN_EXE_dotm"))
        .args(["apply", "--json", "--unsupported"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["command"], "apply");
    assert_eq!(report["hosts"], serde_json::json!([]));
    assert!(!output.stderr.is_empty());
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
        "file {:?}, content: 'replace'\nfile {:?}, content: mkforce('a')\nfile {:?}, content: mkforce('b')\n",
        trap.join("secret"), fixture.path("forced"), fixture.path("forced")
    ));

    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 4);
    assert!(!format!("{:?}", prepared.plan()).contains("sentinel"));
    assert_eq!(prepared.execute().exit_code, 4);
    assert_eq!(fs::read(outside.join("secret")).unwrap(), b"sentinel");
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
        .args(["--exact", "hot_journal_worker", "--nocapture"])
        .env("DOTM_TEST_CRASH_DATABASE", &fixture.state.database)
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
fn hot_journal_worker() {
    let Some(database) = std::env::var_os("DOTM_TEST_CRASH_DATABASE") else {
        return;
    };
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
}
