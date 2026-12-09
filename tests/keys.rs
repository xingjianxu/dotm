use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Output};

fn dotm(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(directory)
        .env("XDG_CONFIG_HOME", directory.join("config"))
        .env_remove("VISUAL")
        .env_remove("EDITOR");
    command
}

fn successful(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    output.stdout
}

#[test]
fn key_init_uses_xdg_and_preserves_existing_identity() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let identity = root.join("config/dotm/age/keys.txt");
    let public = successful(dotm(root).args(["key", "init"]).output().unwrap());
    assert!(public.starts_with(b"age1"));
    assert_eq!(public.iter().filter(|&&byte| byte == b'\n').count(), 1);
    let before = fs::read(&identity).unwrap();
    let metadata = fs::metadata(&identity).unwrap();
    assert_eq!(metadata.mode() & 0o777, 0o600);
    assert_eq!(
        successful(dotm(root).args(["key", "public"]).output().unwrap()),
        public
    );
    assert_eq!(
        dotm(root)
            .args(["key", "init"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    assert_eq!(fs::read(&identity).unwrap(), before);
    assert_eq!(fs::metadata(&identity).unwrap().ino(), metadata.ino());
    assert_eq!(
        dotm(root)
            .args(["key", "public", "--system", "-i", "keys.txt"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn key_edit_rejects_invalid_key_and_preserves_concurrent_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let identity = root.join("keys.txt");
    successful(
        dotm(root)
            .args(["key", "init", "-i", "keys.txt"])
            .output()
            .unwrap(),
    );
    let editor = root.join("test editor.sh");
    fs::write(
        &editor,
        r#"set -eu
test "$(stat -c %a "$2")" = 600
test "$(stat -c %a "$(dirname "$2")")" = 700
case "$1" in
  good) printf '# accepted\n' >>"$2"; cp "$2" "$2.bak" ;;
  invalid) printf 'REDACTED-FIXTURE-MARKER\n' >>"$2"; cat "$2"; exit 0 ;;
  concurrent) cp keys.txt other; printf '# concurrent\n' >>other; mv other keys.txt; printf '# stale\n' >>"$2" ;;
  failure) printf '# discarded\n' >>"$2"; exit 11 ;;
esac
"#,
    )
    .unwrap();
    let edit = |action| {
        dotm(root)
            .env("VISUAL", format!("sh '{}' {action}", editor.display()))
            .env("EDITOR", "/nonexistent")
            .args(["key", "edit", "--identity", "keys.txt"])
            .output()
            .unwrap()
    };
    let original = fs::metadata(&identity).unwrap();
    assert!(successful(edit("good")).is_empty());
    let saved = fs::metadata(&identity).unwrap();
    assert_ne!(saved.ino(), original.ino());
    assert_eq!(saved.uid(), original.uid());
    assert_eq!(saved.gid(), original.gid());
    assert_eq!(saved.permissions().mode() & 0o777, 0o600);

    let before = fs::read(&identity).unwrap();
    for action in ["invalid", "failure", "concurrent"] {
        let output = edit(action);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("REDACTED-FIXTURE-MARKER"));
        if action != "concurrent" {
            assert_eq!(fs::metadata(&identity).unwrap().ino(), saved.ino());
            assert_eq!(fs::read(&identity).unwrap(), before);
        }
    }
    let mut concurrent = before;
    concurrent.extend_from_slice(b"# concurrent\n");
    assert_eq!(fs::read(&identity).unwrap(), concurrent);
    assert_eq!(
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>(),
        ["keys.txt", "test editor.sh"].map(OsString::from).into()
    );
}

#[test]
fn decrypt_rejects_non_age_input_without_creating_output() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    successful(
        dotm(root)
            .args(["key", "init", "-i", "keys.txt"])
            .output()
            .unwrap(),
    );
    fs::write(root.join("plain.bak"), b"not an age file\n".repeat(4)).unwrap();
    let output = dotm(root)
        .args(["decrypt", "plain.bak", "-i", "keys.txt", "-o", "restored"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!root.join("restored").exists());
}

#[test]
fn decrypt_preserves_binary_data_and_never_publishes_truncated_output() {
    use std::io::Write;

    use age::secrecy::ExposeSecret;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let identity = age::pq::Identity::generate();
    let key = identity.to_string();
    fs::write(root.join("keys.txt"), key.expose_secret()).unwrap();
    let recipient = identity.to_public();
    assert_eq!(
        successful(
            dotm(root)
                .args(["key", "public", "-i", "keys.txt"])
                .output()
                .unwrap()
        ),
        format!("{recipient}\n").as_bytes()
    );

    let plaintext = b"\0\xff\nplaintext fixture\n".repeat(5000);
    let mut ciphertext = Vec::new();
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .unwrap();
    let mut writer = encryptor.wrap_output(&mut ciphertext).unwrap();
    writer.write_all(&plaintext).unwrap();
    writer.finish().unwrap();
    fs::write(root.join("backup.bak.1"), &ciphertext).unwrap();

    let decrypt = |args: &[&str]| {
        dotm(root)
            .args(["decrypt", "backup.bak.1", "-i", "keys.txt"])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(successful(decrypt(&[])) == plaintext);
    successful(decrypt(&["-o", "restored"]));
    let restored = root.join("restored");
    assert!(fs::read(&restored).unwrap() == plaintext);
    assert_eq!(fs::metadata(&restored).unwrap().mode() & 0o777, 0o600);

    ciphertext.pop();
    fs::write(root.join("backup.bak.1"), &ciphertext).unwrap();
    for output in ["partial", "restored"] {
        assert_eq!(decrypt(&["-o", output]).status.code(), Some(1));
    }
    assert!(!root.join("partial").exists());
    assert!(fs::read(&restored).unwrap() == plaintext);
}

#[test]
fn configured_user_identity_replaces_xdg_default_and_explicit_path_wins() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let generate = |args: &[&str]| {
        let mut command = dotm(root);
        successful(command.args(["key", "init"]).args(args).output().unwrap())
    };
    let old_public = generate(&[]);
    let path = root.join("personal identity");
    let config = dotm(root)
        .args(["config", "set", "age_identity"])
        .arg(&path)
        .output()
        .unwrap();
    successful(config);
    let public = generate(&[]);
    assert_ne!(public, old_public);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    for (arguments, expected) in [
        (&[][..], &public),
        (&["-i", "config/dotm/age/keys.txt"][..], &old_public),
    ] {
        assert_eq!(
            successful(
                dotm(root)
                    .args(["key", "public"])
                    .args(arguments)
                    .output()
                    .unwrap()
            ),
            *expected
        );
    }

    fs::remove_file(path).unwrap();
    assert!(
        !dotm(root)
            .args(["key", "public"])
            .output()
            .unwrap()
            .status
            .success()
    );
    successful(
        dotm(root)
            .args(["config", "unset", "age_identity"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        successful(dotm(root).args(["key", "public"]).output().unwrap()),
        old_public
    );
}
