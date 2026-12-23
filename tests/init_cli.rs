use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

fn dotm() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command.env_remove("DOTM_WORKSPACE");
    command
}

fn init_report(output: &Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stdout.ends_with(b"\n"), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], "init");
    assert_eq!(report["exit_code"], code);
    report
}

fn create_bare_repo(dir: &Path, with_public_key: Option<&str>) -> std::path::PathBuf {
    let work = dir.join("work");
    let bare = dir.join("remote.git");
    fs::create_dir_all(work.join("hosts")).unwrap();
    fs::write(work.join("hosts/lab.rb"), "# lab host\n").unwrap();
    if let Some(public_key) = with_public_key {
        fs::create_dir_all(work.join("keys")).unwrap();
        fs::write(work.join("keys/dotm.pub"), format!("{public_key}\n")).unwrap();
    }

    let run = |args: &[&str], cwd: &Path| {
        let status = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };

    run(&["init", "-b", "main"], &work);
    run(&["add", "."], &work);
    run(&["commit", "-m", "init"], &work);
    let status = Command::new("git")
        .args(["clone", "--bare"])
        .arg(&work)
        .arg(&bare)
        .status()
        .unwrap();
    assert!(status.success());
    bare
}

#[test]
fn init_clones_custom_path_and_writes_user_repo_config() {
    let temp = tempfile::tempdir().unwrap();
    let bare = create_bare_repo(temp.path(), None);
    let dest = temp.path().join("my-dotm");
    let xdg = temp.path().join("xdg");

    let output = dotm()
        .args(["init", "--json"])
        .arg(format!("file://{}", bare.display()))
        .arg(&dest)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    let report = init_report(&output, 0);
    assert_eq!(report["mode"], "clone");
    assert_eq!(report["workspace"], dest.to_str().unwrap());
    assert_eq!(report["repo_updated"], true);
    assert!(dest.join("hosts/lab.rb").is_file());
    let user_config = fs::read_to_string(xdg.join("dotm/config.toml")).unwrap();
    let expected = fs::canonicalize(&dest).unwrap();
    assert!(
        user_config.contains(&expected.to_string_lossy().to_string()),
        "config was: {user_config}"
    );
}

#[test]
fn init_requires_a_file_url_for_a_local_git_repository() {
    let area = tempfile::tempdir().unwrap();
    let bare = create_bare_repo(area.path(), None);
    let destination = area.path().join("checkout");
    let xdg = area.path().join("xdg");
    for url in [bare.as_os_str(), OsStr::new("remote.git")] {
        let output = dotm()
            .current_dir(area.path())
            .args(["init", "--json"])
            .arg(url)
            .arg(&destination)
            .env("XDG_CONFIG_HOME", &xdg)
            .output()
            .unwrap();
        let report = init_report(&output, 2);
        assert!(
            report["errors"][0].as_str().unwrap().contains("file://"),
            "{report}"
        );
        assert!(!destination.exists());
        assert!(!xdg.exists());
    }
}

#[test]
fn init_refuses_non_empty_custom_target() {
    let temp = tempfile::tempdir().unwrap();
    let bare = create_bare_repo(temp.path(), None);
    let dest = temp.path().join("existing");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("keep.txt"), "do not overwrite\n").unwrap();

    let output = dotm()
        .args(["init"])
        .arg(format!("file://{}", bare.display()))
        .arg(&dest)
        .env("XDG_CONFIG_HOME", temp.path().join("xdg"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(
        fs::read_to_string(dest.join("keep.txt")).unwrap(),
        "do not overwrite\n"
    );
}

#[test]
fn init_rejects_invalid_arguments_with_exit_2() {
    let area = tempfile::tempdir().unwrap();
    let local = area.path().join("local");
    fs::create_dir(&local).unwrap();
    let output = dotm()
        .current_dir(area.path())
        .args(["init", "./local", "--json"])
        .env("XDG_CONFIG_HOME", area.path().join("xdg"))
        .output()
        .unwrap();
    let report = init_report(&output, 2);
    let diagnostic = report["errors"][0].as_str().unwrap();
    assert!(
        diagnostic.contains("--new") && diagnostic.contains("file://"),
        "{report}"
    );
    assert!(fs::read_dir(&local).unwrap().next().is_none());
    assert!(!area.path().join("xdg").exists());

    let empty_url = dotm().args(["init", ""]).output().unwrap();
    assert_eq!(empty_url.status.code(), Some(2));

    let dash_host = dotm()
        .args(["init", "https://example.com/repo.git", "--host", "-bad"])
        .output()
        .unwrap();
    assert_eq!(dash_host.status.code(), Some(2));
}

#[test]
fn init_errors_preserve_the_json_report_without_writing() {
    let area = tempfile::tempdir().unwrap();
    let workspace = area.path().join("missing");
    let xdg = area.path().join("xdg");
    let command = || {
        let mut command = dotm();
        command
            .current_dir(area.path())
            .env("XDG_CONFIG_HOME", &xdg);
        command
    };
    let invalid_arguments = command()
        .args(["init", "--new", "--json", "--host"])
        .output()
        .unwrap();
    let invalid_workspace = command()
        .arg("-C")
        .arg(&workspace)
        .args(["init", "--new", "--json", "--host", "lab"])
        .output()
        .unwrap();
    let current_dir = area.path().canonicalize().unwrap();
    for (output, host) in [
        (invalid_arguments, Value::Null),
        (invalid_workspace, json!("lab")),
    ] {
        let report = init_report(&output, 2);
        assert_eq!(report["mode"], "new", "{report}");
        assert_eq!(
            report["workspace"],
            current_dir.to_str().unwrap(),
            "{report}"
        );
        assert_eq!(report.get("host"), Some(&host), "{report}");
        assert_eq!(report.get("aur_user"), Some(&Value::Null));
        assert_eq!(report.get("recipient"), Some(&Value::Null));
        assert_eq!(report["repo_updated"], false);
        assert_eq!(report["written_files"], json!([]));
        assert!(!report["errors"].as_array().unwrap().is_empty(), "{report}");
    }
    assert_eq!(fs::read_dir(area.path()).unwrap().count(), 0);
}

#[test]
fn init_rejects_a_non_utf8_clone_destination_before_writing() {
    let area = tempfile::tempdir().unwrap();
    let bare = create_bare_repo(area.path(), None);
    let xdg = area.path().join("xdg");
    let destination = area.path().join(OsStr::from_bytes(b"checkout-\xff"));
    let output = dotm()
        .args(["init", "--json"])
        .arg(format!("file://{}", bare.display()))
        .arg(&destination)
        .current_dir(area.path())
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    let report = init_report(&output, 2);
    assert_eq!(report["repo_updated"], false);
    assert_eq!(report["written_files"], json!([]));
    assert!(!report["errors"].as_array().unwrap().is_empty(), "{report}");
    assert!(!destination.exists());
    assert!(!xdg.exists());
}

#[test]
fn init_rejects_identity_when_repo_lacks_public_key() {
    use age::secrecy::ExposeSecret;

    let temp = tempfile::tempdir().unwrap();
    let bare = create_bare_repo(temp.path(), None);
    let dest = temp.path().join("no-pub");
    let key = age::pq::Identity::generate();
    let key_path = temp.path().join("age.txt");
    fs::write(&key_path, format!("{}\n", key.to_string().expose_secret())).unwrap();
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();

    let output = dotm()
        .args(["init"])
        .arg(format!("file://{}", bare.display()))
        .arg(&dest)
        .arg("-i")
        .arg(&key_path)
        .env("XDG_CONFIG_HOME", temp.path().join("xdg"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("keys/dotm.pub"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn new_workspace_preserves_existing_gitignore_and_refuses_occupied_paths() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let dest = root.join("workspace");
    fs::create_dir(&dest).unwrap();
    let ignore = dest.join(".gitignore");
    fs::write(&ignore, b"# keep local rules\n*.log").unwrap();
    fs::set_permissions(&ignore, fs::Permissions::from_mode(0o640)).unwrap();

    let initialize = |workspace: &Path| {
        dotm()
            .current_dir(root)
            .args(["init", "--new", "--host", "lab", "--json"])
            .arg(workspace)
            .env("XDG_CONFIG_HOME", root.join("xdg"))
            .output()
            .unwrap()
    };
    let report = init_report(&initialize(&dest), 0);
    assert_eq!(report["mode"], "new");
    assert_eq!(report["host"], "lab");
    assert_eq!(report["workspace"], dest.to_str().unwrap());
    assert_eq!(report["repo_updated"], false);
    assert_eq!(
        report["written_files"],
        json!(["hosts/lab.rb", ".gitignore"])
    );
    assert_eq!(
        fs::read(&ignore).unwrap(),
        b"# keep local rules\n*.log\n/.current/\n"
    );
    assert_eq!(
        fs::metadata(&ignore).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(!root.join("xdg").exists());

    let entry = dest.join("hosts/lab.rb");
    fs::write(&entry, b"# existing host declaration\n").unwrap();
    let report = init_report(&initialize(&dest), 4);
    assert_eq!(report["written_files"], json!([]));
    assert_eq!(fs::read(&entry).unwrap(), b"# existing host declaration\n");

    let already_ignored = root.join("already-ignored");
    fs::create_dir(&already_ignored).unwrap();
    let existing = already_ignored.join(".gitignore");
    fs::write(&existing, b"before\r\n/.current/\r\nafter").unwrap();
    let unchanged = fs::metadata(&existing).unwrap().modified().unwrap();
    let report = init_report(&initialize(&already_ignored), 0);
    assert_eq!(report["written_files"], json!(["hosts/lab.rb"]));
    assert_eq!(
        fs::read(&existing).unwrap(),
        b"before\r\n/.current/\r\nafter"
    );
    assert_eq!(
        fs::metadata(&existing).unwrap().modified().unwrap(),
        unchanged
    );

    let registry = root.join("registry");
    fs::create_dir(&registry).unwrap();
    fs::write(registry.join("hosts.rb"), b"# existing registry").unwrap();
    init_report(&initialize(&registry), 4);
    assert!(!registry.join("hosts").exists() && !registry.join(".gitignore").exists());
    assert_eq!(
        fs::read(registry.join("hosts.rb")).unwrap(),
        b"# existing registry"
    );

    let linked = root.join("linked");
    fs::create_dir(&linked).unwrap();
    symlink(&ignore, linked.join(".gitignore")).unwrap();
    init_report(&initialize(&linked), 4);
    assert!(!linked.join("hosts").exists());
    assert_eq!(fs::read_link(linked.join(".gitignore")).unwrap(), ignore);
}

#[test]
fn concurrent_scaffolds_publish_a_single_host_entry_and_ignore_rule() {
    let area = tempfile::tempdir().unwrap();
    let dest = area.path().join("workspace");
    let start = |host| {
        dotm()
            .current_dir(area.path())
            .args(["init", "--new", "--json", "--host", host])
            .arg(&dest)
            .env("XDG_CONFIG_HOME", area.path().join("xdg"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start("first");
    let second = start("second");
    let mut outputs = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    outputs.sort_by_key(|output| output.status.code());
    let success = init_report(&outputs[0], 0);
    let rejected = init_report(&outputs[1], 4);
    assert_eq!(rejected["written_files"], json!([]));
    let host = success["host"].as_str().unwrap();
    let entries: Vec<_> = fs::read_dir(dest.join("hosts"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(entries, [dest.join(format!("hosts/{host}.rb"))]);
    assert_eq!(fs::read(dest.join(".gitignore")).unwrap(), b"/.current/\n");
    assert_eq!(fs::read_dir(dest).unwrap().count(), 2);
}
