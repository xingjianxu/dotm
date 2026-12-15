use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output};

use age::secrecy::ExposeSecret;

#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
#[allow(dead_code)]
#[path = "support/terminal.rs"]
mod terminal;

use age_fixture::native_identity;
use terminal::{PASSPHRASE, run};

fn dotm(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    let state = directory.parent().unwrap();
    command
        .current_dir(directory)
        .env("HOME", state)
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("XDG_CACHE_HOME", state.join("cache"))
        .env("XDG_DATA_HOME", state.join("data"))
        .env_remove("VISUAL")
        .env_remove("EDITOR");
    command
}

fn workspace(root: &Path) {
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), "# test host\n").unwrap();
}

fn private_file(path: &Path, contents: &str) -> std::io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(contents.as_bytes())
}

fn interactive(root: &Path, args: &[&str], answers: &[&str]) -> Output {
    let mut command = dotm(root);
    command.args(args);
    run(command, answers)
}

fn successful(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn rejected(output: Output) {
    assert!(!output.status.success(), "{output:?}");
    for stream in [&output.stdout, &output.stderr] {
        assert!(
            !stream
                .windows(PASSPHRASE.len())
                .any(|window| window == PASSPHRASE.as_bytes())
        );
        assert!(
            !stream
                .windows(b"AGE-SECRET-KEY-".len())
                .any(|window| window == b"AGE-SECRET-KEY-")
        );
    }
}

#[test]
fn livecd_k1_contract_key_init_uses_xdg_and_preserves_existing_identity() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    let identity = directory.path().join("data/dotm/identity.age");
    let mut noninteractive = dotm(root);
    noninteractive.args(["key", "init"]);
    // A caller running cargo from a terminal must not supply the test passphrase.
    unsafe {
        noninteractive.pre_exec(|| {
            nix::unistd::setsid()?;
            Ok(())
        });
    }
    assert!(!noninteractive.output().unwrap().status.success());
    assert!(!identity.exists());
    assert!(!root.join("keys/dotm.pub").exists());
    successful(interactive(
        root,
        &["key", "init"],
        &[PASSPHRASE, PASSPHRASE],
    ));
    let public = fs::read(root.join("keys/dotm.pub")).unwrap();
    assert!(public.starts_with(b"age1"));
    assert_eq!(public.iter().filter(|&&byte| byte == b'\n').count(), 1);
    let before = fs::read(&identity).unwrap();
    let metadata = fs::metadata(&identity).unwrap();
    assert_eq!(metadata.mode() & 0o777, 0o600);
    assert!(
        age::Decryptor::new_buffered(before.as_slice())
            .unwrap()
            .is_scrypt()
    );
    assert_eq!(
        successful(dotm(root).args(["key", "public"]).output().unwrap()),
        public
    );
    rejected(dotm(root).args(["key", "init"]).output().unwrap());
    assert_eq!(fs::read(&identity).unwrap(), before);
    assert_eq!(fs::metadata(&identity).unwrap().ino(), metadata.ino());
    assert_eq!(fs::read(root.join("keys/dotm.pub")).unwrap(), public);
}

#[test]
fn encrypted_export_requires_correct_password_and_cannot_overwrite() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    successful(interactive(
        root,
        &["key", "init"],
        &[PASSPHRASE, PASSPHRASE],
    ));
    let identity = directory.path().join("data/dotm/identity.age");
    let saved = fs::read(&identity).unwrap();
    rejected(interactive(
        root,
        &["key", "export", "../export.age"],
        &["incorrect-passphrase"],
    ));
    assert!(!directory.path().join("export.age").exists());
    successful(interactive(
        root,
        &["key", "export", "../export.age"],
        &[PASSPHRASE],
    ));
    let export = directory.path().join("export.age");
    let before = fs::read(&export).unwrap();
    assert!(
        age::Decryptor::new_buffered(before.as_slice())
            .unwrap()
            .is_scrypt()
    );
    assert_eq!(fs::metadata(&export).unwrap().mode() & 0o777, 0o600);
    rejected(interactive(
        root,
        &["key", "export", "../export.age"],
        &[PASSPHRASE],
    ));
    assert_eq!(fs::read(&export).unwrap(), before);
    assert_eq!(fs::read(&identity).unwrap(), saved);

    fs::remove_file(&identity).unwrap();
    rejected(interactive(
        root,
        &["key", "import", "../export.age"],
        &["incorrect-passphrase"],
    ));
    assert!(!identity.exists());
    successful(interactive(
        root,
        &["key", "import", "../export.age"],
        &[PASSPHRASE],
    ));
    assert_eq!(fs::metadata(identity).unwrap().mode() & 0o777, 0o600);
}

#[test]
fn historical_backup_can_be_restored_using_pre_rotation_encrypted_export() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    let previous_public = successful(interactive(
        root,
        &["key", "init"],
        &[PASSPHRASE, PASSPHRASE],
    ));
    successful(interactive(
        root,
        &["key", "export", "../old.age"],
        &[PASSPHRASE],
    ));
    let exported = fs::read(directory.path().join("old.age")).unwrap();
    let plaintext = b"synthetic historic contents\0\xff\n";
    let backup = age_fixture::seal(root, "old-file", plaintext);
    fs::write(root.join("old-file.bak"), &backup).unwrap();
    assert_ne!(
        successful(interactive(root, &["key", "rotate"], &[PASSPHRASE])),
        previous_public
    );

    let decrypt_historical = |identity, passphrase| {
        interactive(
            root,
            &["decrypt", "old-file.bak", "-i", identity, "-o", "restored"],
            &[passphrase],
        )
    };
    rejected(decrypt_historical("../old.age", "incorrect-passphrase"));
    rejected(decrypt_historical("../data/dotm/identity.age", PASSPHRASE));
    assert!(!root.join("restored").exists());
    assert!(successful(decrypt_historical("../old.age", PASSPHRASE)).is_empty());
    let restored = root.join("restored");
    assert_eq!(fs::read(&restored).unwrap(), plaintext);
    assert_eq!(fs::metadata(restored).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read(root.join("old-file.bak")).unwrap(), backup);
    assert_eq!(
        fs::read(directory.path().join("old.age")).unwrap(),
        exported
    );
}

#[test]
fn livecd_k1_contract_rejects_multiple_identities_and_wrong_public_key() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    let other = native_identity(&root.join("other.txt"));
    let expected = native_identity(&root.join("expected.txt"));
    fs::create_dir(root.join("keys")).unwrap();
    fs::write(root.join("keys/dotm.pub"), format!("{expected}\n")).unwrap();
    let mut multiple = fs::read_to_string(root.join("other.txt")).unwrap();
    multiple.push('\n');
    multiple.push_str(&fs::read_to_string(root.join("expected.txt")).unwrap());
    private_file(&root.join("multiple.txt"), &multiple).unwrap();
    let identity = directory.path().join("data/dotm/identity.age");
    for path in ["other.txt", "multiple.txt"] {
        rejected(dotm(root).args(["key", "import", path]).output().unwrap());
        assert!(!identity.exists());
        assert_eq!(
            fs::read_to_string(root.join("keys/dotm.pub"))
                .unwrap()
                .trim(),
            expected
        );
    }
    assert_ne!(other, expected);
    successful(interactive(
        root,
        &["key", "import", "expected.txt"],
        &[PASSPHRASE, PASSPHRASE],
    ));
    assert!(identity.is_file());
}

#[test]
fn key_init_defaults_to_the_home_data_directory() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    let mut command = dotm(root);
    command.env_remove("XDG_DATA_HOME").args(["key", "init"]);
    successful(run(command, &[PASSPHRASE, PASSPHRASE]));
    assert_eq!(
        fs::metadata(directory.path().join(".local/share/dotm/identity.age"))
            .unwrap()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!directory.path().join(".config/dotm/age/keys.txt").exists());
}

#[test]
fn decrypt_rejects_non_age_input_without_creating_output() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    native_identity(&root.join("keys.txt"));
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
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let identity = age::pq::Identity::generate();
    let key = identity.to_string();
    private_file(&root.join("keys.txt"), key.expose_secret()).unwrap();
    let recipient = identity.to_public();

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

    let native_input = OsStr::from_bytes(b"--output=\xff");
    let native_output = OsStr::from_bytes(b"restored-\xfe");
    fs::write(root.join(native_input), &ciphertext).unwrap();
    successful(
        dotm(root)
            .args(["decrypt", "--identity", "keys.txt", "--output"])
            .arg(native_output)
            .arg("--")
            .arg(native_input)
            .output()
            .unwrap(),
    );
    assert_eq!(fs::read(root.join(native_output)).unwrap(), plaintext);

    ciphertext.pop();
    fs::write(root.join("backup.bak.1"), &ciphertext).unwrap();
    for output in ["partial", "restored"] {
        assert_eq!(decrypt(&["-o", output]).status.code(), Some(1));
    }
    assert!(!root.join("partial").exists());
    assert!(fs::read(&restored).unwrap() == plaintext);
}
