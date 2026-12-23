use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use age::secrecy::ExposeSecret;
use sha2::{Digest, Sha256};

#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
#[allow(dead_code)]
#[path = "support/terminal.rs"]
mod terminal;

use age_fixture::native_identity;
use terminal::{PASSPHRASE, run};

const IDENTITY: &str = "../keys.txt";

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
fn key_init_creates_only_the_selected_native_identity() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    let identity = root.join(IDENTITY);
    let init = || {
        dotm(root)
            .args(["secret", "key", "init", "--identity", IDENTITY])
            .output()
            .unwrap()
    };
    successful(init());
    let public = fs::read(root.join("keys/dotm.pub")).unwrap();
    assert!(public.starts_with(b"age1"));
    assert_eq!(public.iter().filter(|&&byte| byte == b'\n').count(), 1);
    let before = fs::read(&identity).unwrap();
    let metadata = fs::metadata(&identity).unwrap();
    assert_eq!(metadata.mode() & 0o777, 0o600);
    let native = dotm::secrets::read_identity(&before).unwrap();
    assert_eq!(native.recipient.as_bytes(), public.trim_ascii_end());
    assert!(!directory.path().join("data/dotm/identity.age").exists());
    assert!(
        !directory
            .path()
            .join(".local/share/dotm/identity.age")
            .exists()
    );
    assert_eq!(
        successful(
            dotm(root)
                .args(["secret", "key", "public"])
                .output()
                .unwrap()
        ),
        public
    );
    let output = dotm(root)
        .args(["secret", "key", "public", "--json"])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&successful(output)).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], "secret_key_public");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(
        report["recipient"],
        std::str::from_utf8(public.trim_ascii_end()).unwrap()
    );
    rejected(init());
    assert_eq!(fs::read(&identity).unwrap(), before);
    assert_eq!(fs::metadata(&identity).unwrap().ino(), metadata.ino());
    assert_eq!(fs::read(root.join("keys/dotm.pub")).unwrap(), public);
}

#[test]
fn native_identity_exports_with_a_new_passphrase_and_round_trips() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    successful(interactive(
        root,
        &["secret", "key", "init", "--identity", IDENTITY],
        &[],
    ));
    let identity = root.join(IDENTITY);
    let saved = fs::read(&identity).unwrap();
    rejected(interactive(
        root,
        &[
            "secret",
            "key",
            "export",
            "../export.age",
            "--identity",
            IDENTITY,
        ],
        &[PASSPHRASE, "different-passphrase"],
    ));
    assert!(!directory.path().join("export.age").exists());
    successful(interactive(
        root,
        &[
            "secret",
            "key",
            "export",
            "../export.age",
            "--identity",
            IDENTITY,
        ],
        &[PASSPHRASE, PASSPHRASE],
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
        &[
            "secret",
            "key",
            "export",
            "../export.age",
            "--identity",
            IDENTITY,
        ],
        &[PASSPHRASE, PASSPHRASE],
    ));
    assert_eq!(fs::read(&export).unwrap(), before);
    assert_eq!(fs::read(&identity).unwrap(), saved);

    fs::remove_file(&identity).unwrap();
    rejected(interactive(
        root,
        &[
            "secret",
            "key",
            "import",
            "../export.age",
            "--identity",
            IDENTITY,
        ],
        &["incorrect-passphrase"],
    ));
    assert!(!identity.exists());
    successful(interactive(
        root,
        &[
            "secret",
            "key",
            "import",
            "../export.age",
            "--identity",
            IDENTITY,
        ],
        &[PASSPHRASE],
    ));
    assert_eq!(fs::metadata(&identity).unwrap().mode() & 0o777, 0o600);
    let restored = dotm::secrets::read_identity(&fs::read(identity).unwrap()).unwrap();
    assert_eq!(
        restored.recipient,
        dotm::secrets::read_identity(&saved).unwrap().recipient
    );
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
        &["secret", "key", "init", "--identity", IDENTITY],
        &[],
    ));
    successful(interactive(
        root,
        &[
            "secret",
            "key",
            "export",
            "../old.age",
            "--identity",
            IDENTITY,
        ],
        &[PASSPHRASE, PASSPHRASE],
    ));
    let exported = fs::read(directory.path().join("old.age")).unwrap();
    let plaintext = b"synthetic historic contents\0\xff\n";
    let backup = age_fixture::seal(root, "old-file", plaintext);
    fs::write(root.join("old-file.bak"), &backup).unwrap();
    assert_ne!(
        successful(interactive(
            root,
            &["secret", "key", "rotate", "--identity", IDENTITY],
            &[]
        )),
        previous_public
    );

    let decrypt_historical = |identity, answers: &[&str]| {
        interactive(
            root,
            &[
                "secret",
                "decrypt",
                "old-file.bak",
                "-i",
                identity,
                "-o",
                "restored",
            ],
            answers,
        )
    };
    rejected(decrypt_historical("../old.age", &["incorrect-passphrase"]));
    rejected(decrypt_historical(IDENTITY, &[]));
    assert!(!root.join("restored").exists());
    assert!(successful(decrypt_historical("../old.age", &[PASSPHRASE])).is_empty());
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
    let identity = root.join(IDENTITY);
    for path in ["other.txt", "multiple.txt"] {
        rejected(
            dotm(root)
                .args(["secret", "key", "import", path, "--identity", IDENTITY])
                .output()
                .unwrap(),
        );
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
        &[
            "secret",
            "key",
            "import",
            "expected.txt",
            "--identity",
            IDENTITY,
        ],
        &[],
    ));
    assert!(identity.is_file());
}

#[test]
fn legacy_user_identity_is_only_read_when_explicitly_selected() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    let legacy = "../data/dotm/identity.age";
    fs::create_dir_all(root.join(legacy).parent().unwrap()).unwrap();
    successful(interactive(
        root,
        &["secret", "key", "init", "--identity", IDENTITY],
        &[],
    ));
    successful(interactive(
        root,
        &["secret", "key", "export", legacy, "--identity", IDENTITY],
        &[PASSPHRASE, PASSPHRASE],
    ));
    let legacy_bytes = fs::read(root.join(legacy)).unwrap();
    let default = interactive(root, &["secret", "key", "export", "../default.age"], &[]);
    rejected(default);
    assert!(!root.join("../default.age").exists());
    successful(interactive(
        root,
        &[
            "secret",
            "key",
            "export",
            "../explicit.age",
            "--identity",
            legacy,
        ],
        &[PASSPHRASE],
    ));
    assert_eq!(
        fs::read(root.join("../explicit.age")).unwrap(),
        legacy_bytes
    );
    assert_eq!(fs::read(root.join(legacy)).unwrap(), legacy_bytes);
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn pending_identity(
    root: &Path,
    public: &[u8],
    next_key: &str,
    original: Option<&[u8]>,
) -> PathBuf {
    let identity = root.join(IDENTITY);
    let store_id = sha(format!(
        "{}:{}",
        sha(root.canonicalize().unwrap().as_os_str().as_bytes()),
        sha(identity.file_name().unwrap().as_bytes()),
    )
    .as_bytes());
    let recipient = sha(public.trim_ascii_end());
    let original = original.map_or_else(|| "absent".to_owned(), sha);
    let pending = identity.parent().unwrap().join(format!(
        ".identity-{store_id}-{recipient}-{original}.pending"
    ));
    private_file(&pending, next_key).unwrap();
    pending
}

fn committed_secret_journal(root: &Path, changes: &[(&str, &[u8])]) -> PathBuf {
    let journal = root.join(".dotm-secrets-transaction");
    fs::create_dir(&journal).unwrap();
    let mut operations = serde_json::Map::new();
    for &(path, bytes) in changes {
        let digest = sha(bytes);
        fs::write(journal.join(&digest), bytes).unwrap();
        operations.insert(path.to_owned(), serde_json::Value::String(digest));
    }
    fs::write(
        journal.join("operations.json"),
        serde_json::to_vec(&operations).unwrap(),
    )
    .unwrap();
    journal
}

#[test]
fn recovers_the_selected_private_key_after_an_interrupted_rotation() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    let next = directory.path().join("next");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&next).unwrap();
    workspace(&root);
    let identity = root.join(IDENTITY);
    age_fixture::workspace_identity(&root, &identity);
    let original = fs::read(&identity).unwrap();
    let plaintext = b"synthetic rotation recovery";
    age_fixture::seal(&root, "token", plaintext);

    let next_key = next.join("keys.txt");
    age_fixture::workspace_identity(&next, &next_key);
    let next_public = fs::read(next.join("keys/dotm.pub")).unwrap();
    let next_ciphertext = age_fixture::seal(&next, "token", plaintext);
    let next_key = fs::read_to_string(next_key).unwrap();
    let pending = pending_identity(&root, &next_public, &next_key, Some(&original));
    let journal = committed_secret_journal(
        &root,
        &[
            ("keys/dotm.pub", &next_public),
            ("secrets/token.age", &next_ciphertext),
        ],
    );

    assert_eq!(
        successful(interactive(&root, &["secret", "key", "public"], &[])),
        next_public
    );
    assert!(!journal.exists());
    assert!(fs::read(&identity).unwrap() == original);
    successful(interactive(
        &root,
        &[
            "secret",
            "key",
            "export",
            "../recovered.age",
            "--identity",
            IDENTITY,
        ],
        &[PASSPHRASE, PASSPHRASE],
    ));
    assert!(!pending.exists());
    assert!(fs::read(&identity).unwrap() == next_key.as_bytes());
    assert_eq!(fs::metadata(&identity).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        successful(interactive(
            &root,
            &["secret", "decrypt", "secrets/token.age", "-i", IDENTITY],
            &[],
        )),
        plaintext
    );
}

#[test]
fn interrupted_key_publication_preserves_a_different_workspaces_active_identity() {
    for rotating in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        for root in [&first, &second] {
            fs::create_dir(root).unwrap();
            workspace(root);
        }
        let identity = first.join(IDENTITY);
        let original = rotating.then(|| {
            age_fixture::workspace_identity(&first, &identity);
            fs::read(&identity).unwrap()
        });
        let next_path = directory.path().join("candidate.txt");
        let next_public = format!("{}\n", native_identity(&next_path));
        let next_key = fs::read_to_string(next_path).unwrap();
        let pending = pending_identity(
            &first,
            next_public.as_bytes(),
            &next_key,
            original.as_deref(),
        );
        committed_secret_journal(&first, &[("keys/dotm.pub", next_public.as_bytes())]);

        if rotating {
            fs::rename(&identity, directory.path().join("original.txt")).unwrap();
        }
        let second_public = successful(interactive(
            &second,
            &["secret", "key", "init", "--identity", IDENTITY],
            &[],
        ));
        let active = fs::read(&identity).unwrap();

        let mut command = dotm(&first);
        command.args([
            "secret",
            "key",
            "export",
            "../conflicted.age",
            "--identity",
            IDENTITY,
        ]);
        // A regression must fail quickly even if it reaches an export prompt.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()?;
                Ok(())
            });
        }
        let blocked = command.output().unwrap();
        assert!(
            !String::from_utf8_lossy(&blocked.stderr).contains("requires a controlling terminal")
        );
        rejected(blocked);
        assert!(fs::read(&identity).unwrap() == active);
        assert!(fs::read(&pending).unwrap() == next_key.as_bytes());
        assert!(!first.join("../conflicted.age").exists());
        assert_eq!(
            successful(interactive(&second, &["secret", "key", "public"], &[])),
            second_public
        );
        assert_eq!(
            fs::read(first.join("keys/dotm.pub")).unwrap(),
            next_public.as_bytes()
        );
    }
}

#[test]
fn decrypt_rejects_non_age_input_without_creating_output() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    native_identity(&root.join("keys.txt"));
    fs::write(root.join("plain.bak"), b"not an age file\n".repeat(4)).unwrap();
    let output = dotm(root)
        .args([
            "secret",
            "decrypt",
            "plain.bak",
            "-i",
            "keys.txt",
            "-o",
            "restored",
        ])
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
            .args(["secret", "decrypt", "backup.bak.1", "-i", "keys.txt"])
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
            .args(["secret", "decrypt", "--identity", "keys.txt", "--output"])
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

#[test]
fn secret_rotation_dry_run_checks_all_ciphertexts_without_writing() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    fs::create_dir(&worktree).unwrap();
    let root = worktree.as_path();
    workspace(root);
    successful(
        dotm(root)
            .args(["secret", "key", "init", "-i", IDENTITY])
            .output()
            .unwrap(),
    );
    age_fixture::seal_path(
        root,
        "secrets/first.age",
        b"fixture may not appear in the report",
    );
    age_fixture::seal_path(
        root,
        "hosts/lab/other.age",
        b"unreferenced synthetic secret",
    );
    let files = [
        "keys/dotm.pub",
        IDENTITY,
        "secrets/first.age",
        "hosts/lab/other.age",
    ];
    let snapshot = || {
        files.map(|name| {
            let path = root.join(name);
            let metadata = fs::metadata(&path).unwrap();
            (
                fs::read(&path).unwrap(),
                metadata.ino(),
                metadata.modified().unwrap(),
            )
        })
    };
    let before = snapshot();
    let rotate = || {
        dotm(root)
            .args(["secret", "key", "rotate", "-i", IDENTITY, "--dry-run"])
            .output()
            .unwrap()
    };
    let preview = String::from_utf8(successful(rotate())).unwrap();
    for path in &files[2..] {
        assert!(preview.contains(path), "{preview}");
    }
    assert!(!preview.contains("fixture may not appear"), "{preview}");
    assert!(
        !preview.contains("unreferenced synthetic secret"),
        "{preview}"
    );
    assert_eq!(snapshot(), before);
    assert!(!root.join(".dotm-secrets-transaction").exists());

    let invalid = root.join("secrets/broken.age");
    fs::write(&invalid, "not a ciphertext").unwrap();
    let refused = rotate();
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    assert_eq!(fs::read_to_string(invalid).unwrap(), "not a ciphertext");
    assert_eq!(snapshot(), before);
    assert!(!root.join(".dotm-secrets-transaction").exists());
}
