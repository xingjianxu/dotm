use std::fs;
use std::path::Path;
use std::process::Command;

fn dotm() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dotm"))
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
        .args(["init"])
        .arg(&bare)
        .arg(&dest)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dest.join("hosts/lab.rb").is_file());
    let user_config = fs::read_to_string(xdg.join("dotm/config.toml")).unwrap();
    let expected = fs::canonicalize(&dest).unwrap();
    assert!(
        user_config.contains(&expected.to_string_lossy().to_string()),
        "config was: {user_config}"
    );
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
        .arg(&bare)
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
    let missing_url = dotm().args(["init"]).output().unwrap();
    assert_eq!(missing_url.status.code(), Some(2));

    let empty_url = dotm().args(["init", ""]).output().unwrap();
    assert_eq!(empty_url.status.code(), Some(2));

    let dash_host = dotm()
        .args(["init", "https://example.com/repo.git", "--host", "-bad"])
        .output()
        .unwrap();
    assert_eq!(dash_host.status.code(), Some(2));
}

#[test]
fn init_rejects_identity_when_repo_lacks_public_key() {
    use age::secrecy::ExposeSecret;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let bare = create_bare_repo(temp.path(), None);
    let dest = temp.path().join("no-pub");
    let key = age::pq::Identity::generate();
    let key_path = temp.path().join("age.txt");
    fs::write(&key_path, format!("{}\n", key.to_string().expose_secret())).unwrap();
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();

    let output = dotm()
        .args(["init"])
        .arg(&bare)
        .arg(&dest)
        .arg("--identity")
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
