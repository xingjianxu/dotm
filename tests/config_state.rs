use std::fs::{self, File};
use std::path::Path;

use dotm::config::{self, ConfigPaths, HostSource, WorkspaceSource};
use dotm::state::StatePaths;
use rusqlite::Connection;

fn fixtures(root: &Path) -> (ConfigPaths, StatePaths) {
    let run = root.join("run/dotm");
    fs::create_dir_all(&run).unwrap();
    File::open(&run)
        .unwrap()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o2775))
        .unwrap();
    File::create(run.join("apply.lock"))
        .unwrap()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o660))
        .unwrap();
    (
        ConfigPaths {
            machine: root.join("etc/dotm/config.toml"),
            user: root.join("home/.config/dotm/config.toml"),
        },
        StatePaths {
            database: root.join("state.db"),
            apply_lock: run.join("apply.lock"),
        },
    )
}

fn seed_binding(state: &StatePaths, host: &str) {
    let connection = Connection::open(&state.database).unwrap();
    connection
        .execute_batch(dotm::state::HOST_BINDING_SCHEMA)
        .unwrap();
    connection
        .execute(
            "INSERT INTO host_binding (singleton, host) VALUES (1, ?)",
            [host],
        )
        .unwrap();
}

#[test]
fn workspace_ancestors_win_over_configured_repo_and_defaults() {
    let root = tempfile::tempdir().unwrap();
    let (paths, state) = fixtures(root.path());
    let configured = root.path().join("configured");
    let current = root.path().join("current");
    let nested = current.join("nested/further");
    for directory in [
        configured.join("hosts"),
        current.join("hosts"),
        nested.clone(),
    ] {
        fs::create_dir_all(directory).unwrap();
    }
    paths.update(&state, "repo", configured.to_str()).unwrap();
    let settings = paths.load().unwrap();
    assert_eq!(settings.user.jobs(), 4);
    let found = settings.user.workspace(&nested).unwrap().unwrap();
    assert_eq!(found.root, current);
    assert_eq!(found.source, WorkspaceSource::CurrentDirectory);
    let found = settings.user.workspace(root.path()).unwrap().unwrap();
    assert_eq!(found.root, configured);
    assert_eq!(found.source, WorkspaceSource::Config);
}

#[test]
fn bound_host_keeps_its_identity_after_unset_and_rejects_preset_conflicts() {
    let root = tempfile::tempdir().unwrap();
    let (paths, state) = fixtures(root.path());
    let workspace = root.path().join("project");
    fs::create_dir_all(workspace.join("hosts/lab")).unwrap();
    fs::write(workspace.join("hosts/lab/host.rb"), "").unwrap();

    paths.update(&state, "host", Some("lab")).unwrap();
    assert!(!state.database.exists());
    let settings = paths.load().unwrap();
    let selected = config::select_local_host(&workspace, &settings.machine, &state).unwrap();
    assert_eq!(selected.entry, "hosts/lab/host.rb");
    assert_eq!(selected.host.source, HostSource::Preset);

    seed_binding(&state, "lab");
    let error = paths.update(&state, "host", Some("other")).unwrap_err();
    assert_eq!(error.exit_code(), 4);
    let error = paths.update(&state, "host", Some("../other")).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert_eq!(paths.load().unwrap().machine.host.as_deref(), Some("lab"));
    paths.update(&state, "host", Some("lab")).unwrap();
    paths.update(&state, "host", None).unwrap();
    let settings = paths.load().unwrap();
    let selected = config::select_local_host(&workspace, &settings.machine, &state).unwrap();
    assert_eq!(selected.host.name, "lab");
    assert_eq!(selected.host.source, HostSource::Binding);
    assert_eq!(state.read_binding().unwrap().as_deref(), Some("lab"));

    fs::write(&paths.machine, "host = 'other'\n").unwrap();
    let settings = paths.load().unwrap();
    let error = config::select_local_host(&workspace, &settings.machine, &state).unwrap_err();
    let message = error.to_string();
    assert_eq!(error.exit_code(), 4);
    assert!(
        message.contains("lab") && message.contains("other"),
        "{message}"
    );
    let error = config::check_target_host("remote", Some("other"), Some("lab")).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("lab") && message.contains("other"),
        "{message}"
    );
}

#[test]
fn state_reader_does_not_hide_corruption_or_create_state() {
    let root = tempfile::tempdir().unwrap();
    let (_, state) = fixtures(root.path());
    assert_eq!(state.read_binding().unwrap(), None);
    assert!(!state.database.exists());
    fs::write(&state.database, b"broken SQLite state").unwrap();
    let error = state.read_binding().unwrap_err();
    assert!(error.to_string().contains("state.db"));
    assert_eq!(fs::read(&state.database).unwrap(), b"broken SQLite state");
}

#[test]
fn apply_lock_conflicts_with_an_independently_opened_descriptor() {
    let root = tempfile::tempdir().unwrap();
    let (_, state) = fixtures(root.path());
    let lock = state.lock_apply().unwrap();
    let competing_file = File::open(&state.apply_lock).unwrap();
    assert!(matches!(
        competing_file.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(lock);
    assert!(competing_file.try_lock().is_ok());
}

#[test]
fn read_binding_preserves_other_sqlite_transaction_locks() {
    // Ask a second process, since SQLite coordinates locks between connections in one process.
    const CONTENDER_DATABASE: &str = "DOTM_TEST_SQLITE_CONTENDER_DATABASE";
    if let Some(database) = std::env::var_os(CONTENDER_DATABASE) {
        let contender = Connection::open(database).unwrap();
        contender.busy_timeout(std::time::Duration::ZERO).unwrap();
        assert!(matches!(
            contender.execute_batch("BEGIN IMMEDIATE"),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::DatabaseBusy
        ));
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let (_, state) = fixtures(root.path());
    seed_binding(&state, "lab");
    let writer = Connection::open(&state.database).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(state.read_binding().unwrap().as_deref(), Some("lab"));

    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "read_binding_preserves_other_sqlite_transaction_locks",
        ])
        .env(CONTENDER_DATABASE, &state.database)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    writer.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn identity_settings_update_one_account_and_validate_scope_and_paths() {
    let root = tempfile::tempdir().unwrap();
    let (paths, state) = fixtures(root.path());
    for (key, value) in [
        ("age_identity", "/private/current.key"),
        ("host_age_identity", "/private/host.key"),
        ("user_age_identities.alice", "/private/alice.key"),
        ("user_age_identities.bob", "/private/bob.key"),
    ] {
        paths.update(&state, key, Some(value)).unwrap();
    }
    let before = fs::read_to_string(&paths.machine).unwrap();
    let error = paths
        .update(&state, "user_age_identities.alice", Some("relative.key"))
        .unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains("user_age_identities.alice"));
    assert!(error.to_string().contains(paths.machine.to_str().unwrap()));
    assert_eq!(fs::read_to_string(&paths.machine).unwrap(), before);

    paths
        .update(&state, "user_age_identities.alice", None)
        .unwrap();
    let machine = fs::read_to_string(&paths.machine).unwrap();
    assert!(machine.contains("host_age_identity = \"/private/host.key\""));
    assert!(machine.contains("bob = \"/private/bob.key\""));
    assert!(!machine.contains("alice"));
    assert!(
        fs::read_to_string(&paths.user)
            .unwrap()
            .contains("age_identity = \"/private/current.key\"")
    );
    assert!(!state.database.exists());

    fs::write(
        &paths.user,
        "[user_age_identities]\nalice = '/private/alice.key'\n",
    )
    .unwrap();
    let error = paths.load().unwrap_err().to_string();
    assert!(error.contains("user_age_identities"));
    assert!(error.contains(paths.user.to_str().unwrap()));
}
