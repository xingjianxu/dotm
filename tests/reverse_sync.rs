use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use dotm::bundle::{InstallationBundle, encode_sync};
use dotm::config::{self, ConfigPaths};
use dotm::state::StatePaths;
use dotm::sync::{Request, Status};
use dotm::target::sync::scan;
use nix::unistd::geteuid;
use serde_json::{Value, json};
use tempfile::TempDir;

#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;

// Carry the real scan result through the CLI while keeping network and machine state isolated.
const SSH_FIXTURE: &str = r#"#!/usr/bin/env ruby
require "json"
require "digest"
abort "wrong target command" unless ARGV.last(2) == ["/usr/bin/dotm", "__sync-read"]
File.write(ENV.fetch("DOTM_TEST_SELECTOR"), STDIN.readline)
frame = JSON.parse(STDIN.readline)
archive = STDIN.binmode.read
abort "invalid archive length" unless archive.bytesize == frame.fetch("bundle_size")
digest = Digest::SHA256.hexdigest(archive)
abort "invalid archive digest" unless digest == frame.fetch("expect_sha256")
puts JSON.generate(bundle_sha256: digest, entries: JSON.parse(File.read(ENV.fetch("DOTM_TEST_RESPONSE"))))
"#;

struct Fixture {
    root: TempDir,
    repo: PathBuf,
    target: PathBuf,
    state: StatePaths,
    host: String,
    manifest: PathBuf,
    sources: PathBuf,
    search: std::ffi::OsString,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let repo = root.join("workspace");
        let target = root.join("target");
        let state_dir = root.join("state");
        let bin = root.join("bin");
        for directory in [&repo.join("hosts"), &target, &state_dir, &bin] {
            fs::create_dir_all(directory).unwrap();
        }
        fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o2775)).unwrap();
        let state = StatePaths {
            database: state_dir.join("state.db"),
            apply_lock: state_dir.join("apply.lock"),
        };
        if !geteuid().is_root() {
            for (path, mode) in [(&state.database, 0o664), (&state.apply_lock, 0o660)] {
                fs::write(path, []).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            }
        }
        // The scan honors machine binding. Reuse the configured logical name if present.
        let machine_path = Path::new(ConfigPaths::MACHINE);
        let host = config::load_machine(machine_path)
            .unwrap()
            .host
            .unwrap_or_else(|| "reverse-test".into());
        let manifest = repo.join("hosts").join(format!("{host}.rb"));
        let sources = repo.join("hosts").join(&host);
        fs::create_dir(&sources).unwrap();
        let ssh = bin.join("ssh");
        fs::write(&ssh, SSH_FIXTURE).unwrap();
        fs::set_permissions(ssh, fs::Permissions::from_mode(0o755)).unwrap();
        let search = std::env::var_os("PATH").unwrap();
        let search =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&search)))
                .unwrap();
        Self {
            root: temp,
            repo,
            target,
            state,
            host,
            manifest,
            sources,
            search,
        }
    }

    fn bundle(&self) -> InstallationBundle {
        encode_sync(&self.repo, &self.host).unwrap()
    }

    fn apply(&self) {
        let bundle = self.bundle();
        let outcome = dotm::apply::prepare(
            &bundle.verified,
            &self.state,
            Path::new(ConfigPaths::MACHINE),
        )
        .unwrap()
        .execute();
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
    }

    fn command(&self) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_dotm"));
        let root = self.root.path();
        cli.current_dir(&self.repo)
            .env("PATH", &self.search)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("DOTM_TEST_SELECTOR", root.join("selector.json"))
            .env("DOTM_TEST_RESPONSE", root.join("response.json"))
            .stdin(Stdio::null());
        cli
    }

    fn capture(&self, path: Option<&Path>) {
        let bundle = self.bundle();
        let request = Request {
            path: path.map(Path::to_owned),
            secret: false,
        };
        let entries = scan(&bundle.verified, &self.state, &request).unwrap();
        fs::write(
            self.root.path().join("response.json"),
            serde_json::to_vec(&entries).unwrap(),
        )
        .unwrap();
    }

    fn exchange(&self, command: &str, args: &[&str], path: Option<&Path>, code: i32) -> Value {
        let mut cli = self.command();
        cli.args([command, "--host", &self.host, "--json"])
            .args(args);
        if let Some(path) = path {
            cli.arg(path);
        }
        let output = cli.output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let sent: Request =
            serde_json::from_slice(&fs::read(self.root.path().join("selector.json")).unwrap())
                .unwrap();
        assert_eq!(sent.path.as_deref(), path);
        assert!(!sent.secret);
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn run(&self, command: &str, args: &[&str], path: Option<&Path>, code: i32) -> Value {
        self.capture(path);
        self.exchange(command, args, path, code)
    }
}

#[test]
fn target_comparison_and_workspace_pull_use_the_last_successful_apply() {
    let fixture = Fixture::new();
    let Fixture {
        target,
        state,
        manifest,
        sources,
        ..
    } = &fixture;
    let mut ruby = String::new();
    let add_file = |ruby: &mut String, name: &str| {
        let path = target.join(name);
        ruby.push_str(&format!("file {path:?}, source: {name:?}\n"));
        fs::write(sources.join(name), b"baseline\n").unwrap();
    };
    for name in ["untouched", "workspace", "target", "same", "conflict"] {
        add_file(&mut ruby, name);
    }
    fs::write(manifest, &ruby).unwrap();
    fixture.apply();
    let state_before = fs::read(&state.database).unwrap();

    fs::write(sources.join("workspace"), b"workspace edit\n").unwrap();
    let target_edit = b"target edit\0\xff\n";
    fs::write(target.join("target"), target_edit).unwrap();
    for directory in [&sources, &target] {
        fs::write(directory.join("same"), b"same edit\n").unwrap();
    }
    fs::write(sources.join("conflict"), b"workspace edit\n").unwrap();
    fs::write(target.join("conflict"), b"target edit\n").unwrap();
    add_file(&mut ruby, "unknown");
    fs::write(manifest, &ruby).unwrap();
    fs::write(target.join("unknown"), b"no recorded apply\n").unwrap();

    // A database from before reverse sync records a deployment without file digests.
    let legacy_state = StatePaths {
        database: fixture.root.path().join("state/legacy.db"),
        apply_lock: state.apply_lock.clone(),
    };
    fs::copy(&state.database, &legacy_state.database).unwrap();
    rusqlite::Connection::open(&legacy_state.database)
        .unwrap()
        .execute("DROP TABLE sync_baselines", [])
        .unwrap();
    let current = fixture.bundle();
    let legacy_entries = scan(
        &current.verified,
        &legacy_state,
        &Request {
            path: Some(target.join("target")),
            secret: false,
        },
    )
    .unwrap();
    assert_eq!(legacy_entries.len(), 1);
    assert_eq!(legacy_entries[0].status, Status::Unknown);

    let run = |command, args: &[&str], path: Option<PathBuf>, code| {
        fixture.run(command, args, path.as_deref(), code)
    };
    let report = run("diff", &[], None, 0);
    let report_entries = report["entries"].as_array().unwrap();
    for (name, status) in [
        ("untouched", Status::Unchanged),
        ("workspace", Status::Workspace),
        ("target", Status::Target),
        ("same", Status::Converged),
        ("conflict", Status::Conflict),
        ("unknown", Status::Unknown),
    ] {
        let path = target.join(name);
        let status = serde_json::to_value(status).unwrap();
        assert!(
            report_entries
                .iter()
                .any(|row| { row["path"].as_str() == path.to_str() && row["status"] == status }),
            "{name}: {report}"
        );
    }

    let refused = run("pull", &[], None, 4);
    let refused = refused["entries"].as_array().unwrap();
    for name in ["conflict", "unknown"] {
        let path = target.join(name);
        assert!(
            refused.iter().any(|entry| {
                entry["path"].as_str() == path.to_str() && entry["blocked"] == true
            }),
            "{name}: {refused:?}"
        );
    }
    assert_eq!(fs::read(sources.join("target")).unwrap(), b"baseline\n");
    let path = target.join("target");
    let dry_run = run("pull", &["--dry-run"], Some(path.clone()), 0);
    assert_eq!(dry_run["entries"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read(sources.join("target")).unwrap(), b"baseline\n");
    run("pull", &[], Some(path), 0);
    assert_eq!(fs::read(sources.join("target")).unwrap(), target_edit);
    assert_eq!(
        fs::read(sources.join("conflict")).unwrap(),
        b"workspace edit\n"
    );
    assert_eq!(fs::read(sources.join("unknown")).unwrap(), b"baseline\n");
    assert_eq!(fs::read(target.join("target")).unwrap(), target_edit);
    assert_eq!(fs::read(&state.database).unwrap(), state_before);
}

#[test]
fn apply_preserves_managed_files_changed_after_preflight() {
    for (operation, after_prepare) in [
        ("deleted", None),
        ("edited", Some(b"operator edit".as_slice())),
        ("recreated", Some(b"operator replacement".as_slice())),
    ] {
        let fixture = Fixture::new();
        let path = fixture.target.join("managed");
        let source = fixture.sources.join("original");
        fs::write(
            &fixture.manifest,
            format!("file {path:?}, source: 'original'\n"),
        )
        .unwrap();
        fs::write(&source, b"deployed content").unwrap();
        fixture.apply();
        let state = rusqlite::Connection::open(&fixture.state.database).unwrap();
        let last_success = || -> String {
            state
                .query_row("SELECT bundle_sha256 FROM last_success", [], |row| {
                    row.get(0)
                })
                .unwrap()
        };
        let previous = last_success();
        if operation == "recreated" {
            fs::remove_file(&path).unwrap();
        }
        fs::write(&source, b"proposed replacement").unwrap();
        let candidate = fixture.bundle();
        let prepared = dotm::apply::prepare(
            &candidate.verified,
            &fixture.state,
            Path::new(ConfigPaths::MACHINE),
        )
        .unwrap();
        assert_eq!(
            prepared.exit_code(),
            0,
            "{operation}: {:?}",
            prepared.plan()
        );
        if let Some(bytes) = after_prepare {
            fs::write(&path, bytes).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        let outcome = prepared.execute();
        assert_eq!(outcome.exit_code, 1, "{operation}: {outcome:?}");
        assert_eq!(
            outcome.results.get(&path),
            Some(&dotm::apply::ResourceResult::Failed)
        );
        assert_eq!(last_success(), previous);
        if let Some(bytes) = after_prepare {
            assert_eq!(fs::read(&path).unwrap(), bytes);
        } else {
            assert_eq!(
                fs::read(&path).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
        }
    }
}

#[test]
fn recursive_source_used_by_resource_text_requires_consent_and_cannot_be_deleted() {
    let fixture = Fixture::new();
    let tree = fixture.target.join("tree");
    let path = tree.join("key");
    let derived = fixture.target.join("derived");
    let source = fixture.sources.join("tree/key");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, b"original\n").unwrap();
    fs::write(
        &fixture.manifest,
        format!("directory {tree:?}, source: 'tree'\nfile {derived:?}, content: resource_text('tree/key')\n"),
    )
    .unwrap();
    fixture.apply();
    fs::write(&path, b"target edit\n").unwrap();
    let report = fixture.run("pull", &[], Some(&path), 4);
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "target");
    assert_eq!(entry["blocked"], true);
    assert!(
        entry["message"]
            .as_str()
            .unwrap()
            .contains("--allow-shared"),
        "{report}"
    );
    assert_eq!(fs::read(&source).unwrap(), b"original\n");

    fixture.run("pull", &["--allow-shared"], Some(&path), 0);
    assert_eq!(fs::read(&source).unwrap(), b"target edit\n");
    fixture.apply();
    assert_eq!(fs::read(&derived).unwrap(), b"target edit\n");
    fs::remove_file(&path).unwrap();
    let report = fixture.run("pull", &["--delete", "--allow-shared"], Some(&path), 4);
    let entry = &report["entries"][0];
    assert_eq!(entry["status"], "deleted");
    assert_eq!(entry["blocked"], true);
    assert_eq!(fs::read(&source).unwrap(), b"target edit\n");
    fixture.bundle();
}

#[test]
fn pull_recovers_a_partially_published_secret_transaction_before_reading_the_workspace() {
    use sha2::{Digest, Sha256};

    let fixture = Fixture::new();
    let ordinary = fixture.target.join("ordinary");
    let protected = fixture.target.join("protected");
    let source = fixture.sources.join("source");
    let initial = format!("file {ordinary:?}, source: 'source'\n");
    fs::write(&source, b"baseline\n").unwrap();
    fs::write(&fixture.manifest, &initial).unwrap();
    fixture.apply();
    fs::write(&ordinary, b"target edit\n").unwrap();

    let identity = fixture.root.path().join("identity.txt");
    age_fixture::workspace_identity(&fixture.repo, &identity);
    let original = age_fixture::seal(&fixture.repo, "token", b"original synthetic token");
    let replacement = age_fixture::seal(&fixture.repo, "token", b"replacement synthetic token");
    let metadata = fixture.repo.join("secrets/metadata.json");
    let next_metadata = fs::read(&metadata).unwrap();
    fs::write(
        &fixture.manifest,
        format!("{initial}file {protected:?}, content: secret('token')\n"),
    )
    .unwrap();
    fixture.capture(Some(&ordinary));

    // Simulate interruption after publishing metadata and before replacing the ciphertext.
    let journal = fixture.repo.join(".dotm-secrets-transaction");
    fs::create_dir(&journal).unwrap();
    let mut operations = serde_json::Map::new();
    for (path, bytes) in [
        ("secrets/metadata.json", &next_metadata),
        ("secrets/token.age", &replacement),
    ] {
        let digest = format!("{:x}", Sha256::digest(bytes));
        fs::write(journal.join(&digest), bytes).unwrap();
        operations.insert(path.to_owned(), json!(digest));
    }
    fs::write(
        journal.join("operations.json"),
        json!(operations).to_string(),
    )
    .unwrap();
    let token = fixture.repo.join("secrets/token.age");
    fs::write(&token, &original).unwrap();

    for command in [&["diff"][..], &["pull", "--dry-run"][..]] {
        let result = fixture
            .command()
            .args(command)
            .args(["--host", &fixture.host, "--json"])
            .arg(&ordinary)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{command:?}: {result:?}");
        assert!(journal.join("operations.json").is_file());
        assert_eq!(fs::read(&token).unwrap(), original);
        assert_eq!(fs::read(&metadata).unwrap(), next_metadata);
        assert_eq!(fs::read(&source).unwrap(), b"baseline\n");
        assert!(!fixture.root.path().join("selector.json").exists());
    }

    fixture.exchange("pull", &[], Some(&ordinary), 0);
    assert_eq!(fs::read(&source).unwrap(), b"target edit\n");
    assert_eq!(fs::read(&token).unwrap(), replacement);
    assert_eq!(fs::read(&metadata).unwrap(), next_metadata);
    assert!(!journal.exists());
    let decrypted = fixture
        .command()
        .arg("decrypt")
        .arg(&token)
        .arg("-i")
        .arg(identity)
        .output()
        .unwrap();
    assert!(decrypted.status.success(), "{decrypted:?}");
    assert_eq!(decrypted.stdout, b"replacement synthetic token");
}

#[test]
fn target_scan_waits_for_an_active_apply_before_reading_target_files() {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::Duration;

    let fixture = Fixture::new();
    let path = fixture.target.join("managed");
    fs::write(
        &fixture.manifest,
        format!("file {path:?}, content: 'deployed'\n"),
    )
    .unwrap();
    fixture.apply();
    let bundle = fixture.bundle();
    let lock = fixture.state.lock_apply().unwrap();
    let state = StatePaths {
        database: fixture.state.database.clone(),
        apply_lock: fixture.state.apply_lock.clone(),
    };
    let request = Request {
        path: Some(path.clone()),
        secret: false,
    };
    let (started, wait_for_start) = mpsc::channel();
    let (finished, wait_for_scan) = mpsc::channel();
    let thread = thread::spawn(move || {
        started.send(()).unwrap();
        let entries = scan(&bundle.verified, &state, &request);
        let _ = finished.send(entries);
    });
    wait_for_start.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(
        wait_for_scan.recv_timeout(Duration::from_millis(200)),
        Err(RecvTimeoutError::Timeout)
    ));
    fs::write(&path, b"edit made while apply holds the lock").unwrap();
    drop(lock);
    let entries = wait_for_scan
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap();
    thread.join().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].status, Status::Target);
}
