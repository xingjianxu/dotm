use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;
use toml_edit::DocumentMut;

use crate::apply;
use crate::bundle::{Cache, VerifiedBundle, read_verified};
use crate::state::StatePaths;

#[allow(dead_code)]
mod age_fixture;
mod bundle_assertions;
use age_fixture::{seal, workspace_identity};
use bundle_assertions::assert_capability_is_required;

const HOST: &str = "hosts/lab.rb";

fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn build(root: &Path) -> VerifiedBundle {
    let built = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
}

fn state_at(root: &Path) -> StatePaths {
    let state = StatePaths {
        database: root.join("state.db"),
        apply_lock: root.join("apply.lock"),
    };
    fs::write(&state.database, []).unwrap();
    fs::write(&state.apply_lock, []).unwrap();
    state
}

fn age_workspace(root: &Path) -> PathBuf {
    let identity = root.join("host.key");
    workspace_identity(root, &identity);
    identity
}

fn assert_no_staged_files(root: &Path) {
    assert!(!fs::read_dir(root).unwrap().any(|item| {
        item.unwrap()
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".dotm-")
    }));
}

#[test]
fn apply_rejects_symlink_and_uses_only_one_expected_identity() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let identity = age_workspace(root);
    let state = state_at(root);
    let config = root.join("config.toml");
    let target = root.join("sensitive");
    put(
        root,
        HOST,
        format!("file {target:?}, content: secret('@/secrets/sample.age'), mode: 0o600"),
    );
    seal(root, "sample", b"test secret");
    let bundle = build(root);
    let aliased_key = root.join("aliased.key");
    fs::rename(&identity, &aliased_key).unwrap();
    symlink(&aliased_key, &identity).unwrap();
    let blocked = apply::prepare_with_identity(&bundle, &state, &config, &identity)
        .unwrap()
        .execute();
    assert_eq!(blocked.exit_code, 3);
    assert!(!target.exists());

    fs::remove_file(&identity).unwrap();
    fs::rename(&aliased_key, &identity).unwrap();
    let wrong = root.join("other.key");
    age_fixture::native_identity(&wrong);
    let blocked = apply::prepare_with_identity(&bundle, &state, &config, &wrong)
        .unwrap()
        .execute();
    assert_eq!(blocked.exit_code, 3);
    assert!(!target.exists());

    let applied = apply::prepare_with_identity(&bundle, &state, &config, &identity)
        .unwrap()
        .execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    assert_eq!(fs::read(target).unwrap(), b"test secret");
}

#[test]
fn file_validate_sensitive_failures_redact_both_streams() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let identity = age_workspace(root);
    let path = root.join("sensitive");
    let secret = "sudo-test-sensitive-marker";
    seal(root, "token", format!("{secret}\n").as_bytes());
    let validator = json!([
        "/bin/sh",
        "-ec",
        "IFS= read -r token < \"$1\"; [ -n \"$token\" ]; printf 'private-stdout:%s' \"$token\"; printf 'private-stderr:%s' \"$token\" >&2; exit 9",
        "validator",
        "%s"
    ]);
    put(
        root,
        HOST,
        format!(
            "file {path:?}, content: secret('@/secrets/token.age'), mode: 0o600, validate: {validator}"
        ),
    );
    let bundle = build(root);
    let applied = apply::prepare_with_identity(&bundle, &state, &machine, &identity)
        .unwrap()
        .execute();
    assert_eq!(applied.exit_code, 1);
    let message = &applied.plan.errors[0].message;
    assert!(message.contains("exit status: 9 (output redacted for sensitive file)"));
    for hidden in [secret, "private-stdout", "private-stderr"] {
        assert!(!message.contains(hidden));
    }
    assert!(!path.exists());
    assert_no_staged_files(root);
}

#[test]
fn url_userinfo_secret_is_encoded_only_on_target_and_rejects_invalid_bytes() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let identity = age_workspace(root);
    let machine = root.join("machine.toml");
    let target = root.join("candidate");
    put(
        root,
        HOST,
        format!(
            "file {target:?}, content: secret('@/secrets/token.age', format: :url_userinfo), mode: 0o600"
        ),
    );
    let build_case = |value: &[u8]| {
        seal(root, "token", value);
        build(root)
    };
    let state = state_at(root);

    let bundle = build_case("fixture-token :@%/é-._~\r\n".as_bytes());
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        [
            "secret_format_url_userinfo",
            "secret_paths",
            "workspace_age_key"
        ]
    );
    assert!(
        bundle
            .blobs
            .values()
            .all(|blob| !blob.windows(13).any(|part| part == b"fixture-token"))
    );
    let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
    assert!(!format!("{:?}", prepared.plan()).contains("fixture-token"));
    let result = prepared.execute();
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    let first = fs::read(&target).unwrap();
    assert_eq!(first, b"fixture-token%20%3A%40%25%2F%C3%A9-._~");

    for invalid in [
        b"\r\n".as_slice(),
        b"fixture-token\0",
        b"fixture-token\nbad",
        b"fixture-token\t",
        b"fixture-token\xff",
    ] {
        let bundle = build_case(invalid);
        let rejected = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
        assert_eq!(rejected.exit_code(), 3);
        let diagnostic = format!("{:?}", rejected.plan());
        assert!(diagnostic.contains("url_userinfo"), "{diagnostic}");
        assert!(!diagnostic.contains("fixture-token"));
        assert_eq!(fs::read(&target).unwrap(), first);
    }
}

#[test]
fn toml_string_secret_applies_literal_data_and_redacts_validation_errors() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let identity = age_workspace(root);
    let set_secret = |value: &[u8]| {
        seal(root, "key", value);
    };
    let target = root.join("rendered.toml");
    let secret = "private-easytier-fixture-\"'\\\n\r\u{7f}\u{1b}\u{00e9}";
    set_secret(format!("{secret}\r\n").as_bytes());
    put(
        root,
        HOST,
        format!(
            "file {target:?}, content: concat('key = ', secret('@/secrets/key.age', format: :toml_string), \"\\n\"), mode: 0o600\n"
        ),
    );
    let bundle = build(root);
    assert_eq!(
        bundle.manifest.required_capabilities,
        [
            "secret_format_toml_string",
            "secret_paths",
            "workspace_age_key"
        ]
    );
    assert!(
        bundle
            .blobs
            .values()
            .all(|blob| !String::from_utf8_lossy(blob).contains("private-easytier"))
    );
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
    assert!(!format!("{:?}", prepared.plan()).contains("private-easytier"));
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    let first = fs::read_to_string(&target).unwrap();
    assert_eq!(
        first.parse::<DocumentMut>().unwrap()["key"].as_str(),
        Some(secret)
    );

    set_secret(b"private-easytier-invalid-\xff");
    let bundle = build(root);
    let rejected = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
    assert_eq!(rejected.exit_code(), 3);
    let diagnostic = format!("{:?}", rejected.plan());
    assert!(diagnostic.contains("not valid UTF-8 for toml_string format"));
    assert!(!diagnostic.contains("private-easytier"));
    assert_eq!(fs::read_to_string(target).unwrap(), first);
}

fn program(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(name))
        .find(|path| path.is_absolute() && path.is_file())
        .unwrap()
}

#[test]
fn nm_psk_renders_valid_values_and_encrypts_the_hidden_backup() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let identity = age_workspace(root);
    let target = root.join("wifi.nmconnection");
    let backup = root.join(".wifi.nmconnection.bak");
    let previous = b"previous WIFI fixture";
    fs::write(&target, previous).unwrap();
    let declaration = format!(
        "file {target:?}, mode: 0o600, backup: :hidden, \
         content: concat('psk=', secret('@/secrets/wifi.key.age', format: :nm_psk), \"\\n\")\n"
    );

    let rendered_secret = " private-fixture \\ #;= ";
    let cases = [
        (
            format!("{rendered_secret}\r\n"),
            r"\sprivate-fixture\s\\\s#;=\s".to_owned(),
        ),
        ("AbCd0123".to_owned(), "AbCd0123".to_owned()),
        ("p".repeat(63), "p".repeat(63)),
        ("aB90".repeat(16), "aB90".repeat(16)),
    ];
    let mut expected_file = String::new();
    for (index, (input, expected_psk)) in cases.into_iter().enumerate() {
        seal(root, "wifi.key", input.as_bytes());
        put(root, HOST, &declaration);
        let bundle = build(root);
        assert_eq!(bundle.manifest.format_version, 2);
        assert_eq!(
            bundle.manifest.required_capabilities,
            [
                "file_hidden_backup",
                "secret_format_nm_psk",
                "secret_paths",
                "workspace_age_key"
            ]
        );
        if index == 0 {
            assert_capability_is_required(&bundle, "secret_format_nm_psk");
        }
        assert!(bundle.blobs.values().all(|blob| {
            !blob
                .windows(input.len())
                .any(|part| part == input.as_bytes())
        }));

        let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
        assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
        assert!(!format!("{:?}", prepared.plan()).contains("private-fixture"));
        if index == 0 {
            assert_eq!(
                prepared.plan().resources[0].backup_path.as_ref(),
                Some(&backup)
            );
            assert!(prepared.plan().resources[0].encrypted_backup());
        }
        let outcome = prepared.execute();
        assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
        assert_eq!(
            outcome.backups.get(&target),
            (index == 0).then_some(&backup)
        );
        expected_file = format!("psk={expected_psk}\n");
        assert_eq!(fs::read_to_string(&target).unwrap(), expected_file);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let encrypted = fs::read(&backup).unwrap();
    assert!(
        !encrypted
            .windows(previous.len())
            .any(|part| part == previous)
    );
    let mut decrypted = Vec::new();
    let private: age::pq::Identity = fs::read_to_string(&identity)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    age::Decryptor::new(encrypted.as_slice())
        .unwrap()
        .decrypt([&private as &dyn age::Identity].into_iter())
        .unwrap()
        .read_to_end(&mut decrypted)
        .unwrap();
    assert_eq!(decrypted, previous);
    assert!(!root.join("wifi.nmconnection.bak").exists());

    for invalid in [
        b"too-shr".to_vec(),
        b"indoor\nkey-valuable".to_vec(),
        b"indoor\x00key-valuable".to_vec(),
        b"indoor\xffkey-valuable".to_vec(),
        "á-private-fixture".as_bytes().to_vec(),
        vec![b'Z'; 64],
        vec![b'A'; 65],
    ] {
        seal(root, "wifi.key", &invalid);
        put(root, HOST, &declaration);
        let bundle = build(root);
        let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
        assert_eq!(prepared.exit_code(), 3, "{:?}", prepared.plan());
        let diagnostic = format!("{:?}", prepared.plan());
        assert!(diagnostic.contains("nm_psk"), "{diagnostic}");
        for value in [
            "too-shr",
            "key-valuable",
            "private-fixture",
            "ZZZZZZZZ",
            "AAAAAAAA",
        ] {
            assert!(!diagnostic.contains(value), "{diagnostic}");
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), expected_file);
    }
    assert_eq!(fs::read(backup).unwrap(), encrypted);
    assert!(!root.join(".wifi.nmconnection.bak.1").exists());
}

#[test]
fn ppp_word_quotes_credentials_and_rejects_invalid_decrypted_values() {
    const SECRET_NAME: &str = "broadband.pass";
    const MARKER: &str = "private-ppp-fixture";
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let identity = age_workspace(root);
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let target = root.join("peer");
    put(
        root,
        HOST,
        format!(
            "file {target:?}, mode: 0o600, content: \
             concat('password ', secret('@/secrets/{SECRET_NAME}.age', format: :ppp_word), \"\n\")"
        ),
    );

    let pass = format!(" {MARKER} \"#'\\密码 \r\n\n");
    let encoded = format!("password \" {MARKER} \\\"#'\\\\密码 \"\n");
    let limit = format!("{}a", "é".repeat(127));
    assert_eq!(limit.len(), 255);
    for (input, expected) in [
        (pass.as_str(), encoded),
        ("#", "password \"#\"\n".to_owned()),
        (&limit, format!("password \"{limit}\"\n")),
    ] {
        seal(root, SECRET_NAME, input.as_bytes());
        let bundle = build(root);
        assert_eq!(bundle.manifest.format_version, 2);
        assert_eq!(
            bundle.manifest.required_capabilities,
            [
                "secret_format_ppp_word",
                "secret_paths",
                "workspace_age_key"
            ]
        );
        let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
        assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
        assert!(!format!("{:?}", prepared.plan()).contains(MARKER));
        let applied = prepared.execute();
        assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
        assert!(!format!("{:?}", applied.plan).contains(MARKER));
        assert_eq!(fs::read_to_string(&target).unwrap(), expected);
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let previous = fs::read(&target).unwrap();
    let over_limit = "é".repeat(128);
    for invalid in [
        b"\r\n".as_slice(),
        b"private-ppp-fixture\0",
        b"private-ppp-fixture\rbad",
        b"private-ppp-fixture\nbad",
        b"private-ppp-fixture\tbad",
        b"private-ppp-fixture\x7f",
        b"private-ppp-fixture\xff",
        "private-ppp-fixture\u{0085}bad".as_bytes(),
        over_limit.as_bytes(),
    ] {
        seal(root, SECRET_NAME, invalid);
        let bundle = build(root);
        let rejected = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
        assert_eq!(rejected.exit_code(), 3, "{:?}", rejected.plan());
        let diagnostic = format!("{:?}", rejected.plan());
        assert!(diagnostic.contains("ppp_word"), "{diagnostic}");
        assert!(!diagnostic.contains(MARKER), "{diagnostic}");
        assert_eq!(fs::read(&target).unwrap(), previous);
    }

    let shell = program("sh");
    let validator =
        r#"IFS= read -r line < "$1"; printf '%s\n' "$line"; printf '%s\n' "$line" >&2; exit 37"#;
    seal(root, SECRET_NAME, pass.as_bytes());
    put(
        root,
        HOST,
        format!(
            "file {target:?}, mode: 0o600, backup: :hidden, \
             content: concat('password ', secret('@/secrets/{SECRET_NAME}.age', format: :ppp_word), \"\n\"), \
             validate: [{shell:?}, '-c', {validator:?}, 'validate', '%s']"
        ),
    );
    let bundle = build(root);
    let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    let rejected = prepared.execute();
    assert_ne!(rejected.exit_code, 0);
    assert!(rejected.backups.is_empty());
    let diagnostic = format!("{:?}", rejected.plan);
    assert!(diagnostic.contains("37"), "{diagnostic}");
    assert!(!diagnostic.contains(MARKER), "{diagnostic}");
    assert_eq!(fs::read(&target).unwrap(), previous);
    assert_no_staged_files(root);
    assert!(!root.join(".peer.bak").exists());
    let db = rusqlite::Connection::open(&state.database).unwrap();
    let error: String = db
        .query_row(
            "SELECT error FROM apply_runs WHERE status = 'failed' ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(error.contains("37"), "{error}");
    assert!(!error.contains(MARKER), "{error}");
}

#[test]
fn sensitive_validation_failure_keeps_original_and_never_publishes_a_backup() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let age_identity = age_workspace(root);
    let target = root.join("protected.nmconnection");
    fs::write(&target, b"original fixture").unwrap();
    let identity = fs::metadata(&target).unwrap().permissions().mode();
    seal(root, "wifi.key", b"secret-validator-sentinel");
    let shell = program("sh");
    let validator =
        r#"IFS= read -r line < "$1"; printf '%s\n' "$line"; printf '%s\n' "$line" >&2; exit 37"#;
    put(
        root,
        HOST,
        format!(
            "file {target:?}, content: concat(secret('@/secrets/wifi.key.age', format: :nm_psk), \"\\n\"), \
         backup: :hidden, mode: 0o600, validate: [{shell:?}, '-c', {validator:?}, 'check', '%s']"
        ),
    );
    let bundle = build(root);
    let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &age_identity).unwrap();
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    assert!(prepared.plan().resources[0].encrypted_backup());
    let outcome = prepared.execute();
    assert_ne!(outcome.exit_code, 0);
    assert!(outcome.backups.is_empty());
    let diagnostic = format!("{:?}", outcome.plan);
    assert!(diagnostic.contains("37"), "{diagnostic}");
    assert!(
        !diagnostic.contains("secret-validator-sentinel"),
        "{diagnostic}"
    );
    assert_eq!(fs::read(&target).unwrap(), b"original fixture");
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode(),
        identity
    );
    assert!(!root.join(".protected.nmconnection.bak").exists());
    assert!(!root.join("protected.nmconnection.bak").exists());
    assert!(fs::read_dir(root.join("")).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".dotm-")
    }));
}

#[test]
fn failed_xray_test_does_not_leak_decrypted_key_in_apply_or_sqlite() {
    const CONFIG: &str = "/etc/xray/config.json";
    const CONFIG_TEST_ERROR: &str = "xray configuration test failed (details redacted)";
    const MARKER: &str = "private-key-fixture-xray-78fbcc6d";
    let root = TempDir::new().unwrap();
    let root = root.path();
    put(
        root,
        HOST,
        "use_module 'network/xray', role: :server, uuid_secret: '@/secrets/xray.uuid.age', private_key_secret: '@/secrets/xray.private_key.age'",
    );
    let declarations = crate::build::evaluate(root, "lab").unwrap().declarations;
    let restart = declarations
        .iter()
        .find(|item| item.arguments == [json!("restart-xray")])
        .unwrap();
    let command = restart.attributes["command"].as_array().unwrap();
    let [shell, flags, script] = command.as_slice() else {
        panic!("expected a shell command with one script");
    };
    let validator = root.join("xray");
    put(
        root,
        "xray",
        "#!/bin/sh\n[ \"$1 $2 $3\" = 'run -test -config' ] || exit 90\nIFS= read -r config < \"$4\"\nprintf '%s\\n' \"$config\"\nprintf '%s\\n' \"$config\" >&2\nexit 7\n",
    );
    fs::set_permissions(&validator, fs::Permissions::from_mode(0o700)).unwrap();
    let target = root.join("config.json");
    let script = script
        .as_str()
        .unwrap()
        .replace(
            "/usr/bin/xray",
            &shlex::try_quote(validator.to_str().unwrap()).unwrap(),
        )
        .replace(CONFIG, &shlex::try_quote(target.to_str().unwrap()).unwrap())
        .replace("/usr/bin/systemctl", "/bin/echo");
    let command = [shell.as_str().unwrap(), flags.as_str().unwrap(), &script];

    let identity = age_workspace(root);
    let file_and_action = format!(
        r#"file {target:?}, content: concat('{{"privateKey":', secret("@/secrets/xray.private_key.age", format: :json_string), "}}"), mode: 0o600
action "restart-xray", watch: [{target:?}], command: {command:?}
"#
    );
    let uid = nix::unistd::geteuid();
    let body = if uid.is_root() {
        file_and_action
    } else {
        let account = nix::unistd::User::from_uid(uid).unwrap().unwrap().name;
        format!("for_user {account:?} do\n{file_and_action}end\n")
    };
    put(root, HOST, &body);
    seal(root, "xray.private_key", MARKER.as_bytes());
    let bundle = build(root);
    let state = state_at(root);
    let prepared =
        apply::prepare_with_identity(&bundle, &state, &root.join("machine.toml"), &identity)
            .unwrap();
    if prepared.needs_privilege() {
        assert!(!uid.is_root());
        assert_eq!(prepared.exit_code(), 3);
        let [issue] = prepared.plan().incomplete_reasons.as_slice() else {
            panic!("expected an action group mismatch: {:?}", prepared.plan());
        };
        assert!(issue.message.contains("and its groups"), "{issue}");
        put(
            root,
            "config.json",
            serde_json::to_vec(&json!({"privateKey": MARKER})).unwrap(),
        );
        let output = Command::new(command[0])
            .args(&command[1..])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, format!("{CONFIG_TEST_ERROR}\n").as_bytes());
        return;
    }
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 1, "{:?}", applied.plan);
    let json: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(json["privateKey"], MARKER);
    let [issue] = applied.plan.errors.as_slice() else {
        panic!("expected an action failure: {:?}", applied.plan);
    };
    assert!(issue.message.contains("restart-xray"));
    let db = rusqlite::Connection::open(&state.database).unwrap();
    let mut diagnostics = vec![issue.message.clone()];
    for query in [
        "SELECT status, error FROM apply_runs",
        "SELECT status, error FROM apply_run_actions WHERE name = 'restart-xray'",
    ] {
        let (status, error): (String, String) = db
            .query_row(query, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        assert_eq!(status, "failed");
        diagnostics.push(error);
    }
    assert_eq!(
        diagnostics
            .iter()
            .filter(|error| error.contains(MARKER))
            .count(),
        0,
        "decrypted key leaked into apply or SQLite"
    );
    for error in diagnostics {
        let (_, stderr) = error.split_once("; stderr: ").expect(&error);
        assert_eq!(stderr.trim_end(), CONFIG_TEST_ERROR);
        assert!(!error.contains("stdout:"), "{error}");
    }
}

#[test]
fn json_string_secrets_build_plan_and_apply_with_redaction_and_escaping() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let identity = age_workspace(root);
    let target = root.join("applied.json");
    let quoted = "private-quotes-\"back\\slash\"\nembedded";
    let quoted_with_newlines = format!("{quoted}\r\n\n");
    let credentials: &[(&str, &[u8], &str)] = &[
        ("uuid", b"private-uuid-lf\n", "private-uuid-lf"),
        ("key", b"private-key-crlf\r\n", "private-key-crlf"),
        ("quoted", quoted_with_newlines.as_bytes(), quoted),
    ];
    for (name, bytes, _) in credentials {
        seal(root, name, bytes);
    }
    put(
        root,
        HOST,
        format!(
            r#"file {target:?}, content: template("config.erb"), mode: 0o600
"#
        ),
    );
    put(
        root,
        "hosts/lab/config.erb",
        r#"{
  "uuid": <%= secret("@/secrets/uuid.age", format: :json_string) %>,
  "key": <%= secret("@/secrets/key.age", format: :json_string) %>,
  "quoted": <%= secret("@/secrets/quoted.age", format: :json_string) %>
}
"#,
    );
    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["secret_format", "secret_paths", "workspace_age_key"]
    );
    for blob in bundle.blobs.values() {
        for (_, _, plaintext) in credentials {
            assert!(
                !blob
                    .windows(plaintext.len())
                    .any(|bytes| bytes == plaintext.as_bytes())
            );
        }
    }

    let state = state_at(root);
    let machine = root.join("machine.toml");
    let prepared = apply::prepare_with_identity(&bundle, &state, &machine, &identity).unwrap();
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    let preview = prepared.plan();
    let resource = preview
        .resources
        .iter()
        .find(|entry| entry.desired.path == target)
        .unwrap();
    let content = resource
        .diff
        .iter()
        .find(|entry| entry.attribute == "content")
        .unwrap();
    assert_eq!(content.before, Value::Null);
    assert_eq!(content.after, "redacted");
    let preview = format!("{preview:?}");
    for (_, _, plaintext) in credentials {
        assert!(!preview.contains(plaintext));
    }
    assert!(!preview.contains("private-quotes-"));
    assert!(!target.exists());
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    let json: Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(
        json,
        json!({"uuid": "private-uuid-lf", "key": "private-key-crlf", "quoted": quoted})
    );
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn target_rejects_non_utf8_json_string_secrets_without_disclosing_bytes() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let identity = age_workspace(root);
    let target = root.join("invalid.json");
    put(
        root,
        HOST,
        format!(
            r#"file {target:?}, content: secret("@/secrets/bad.age", format: :json_string)
"#
        ),
    );
    seal(root, "bad", b"private-invalid-marker-\xff\r\n");
    let bundle = build(root);
    let state = state_at(root);
    let prepared =
        apply::prepare_with_identity(&bundle, &state, &root.join("machine.toml"), &identity)
            .unwrap();
    assert_eq!(prepared.exit_code(), 3);
    let outcome = prepared.execute();
    assert_eq!(outcome.exit_code, 3);
    let [issue] = outcome.plan.incomplete_reasons.as_slice() else {
        panic!("expected one incomplete reason: {:?}", outcome.plan);
    };
    assert_eq!(issue.path.as_deref(), Some(target.as_path()));
    assert_eq!(
        issue.message,
        r#"age item "secrets/bad.age" is not valid UTF-8 for json_string format"#
    );
    assert!(!format!("{outcome:?}").contains("private-invalid-marker-"));
    assert!(!target.exists());
    assert_eq!(state.read_binding().unwrap(), None);
}

#[test]
fn default_and_explicit_raw_secrets_keep_original_bytes() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let identity = age_workspace(root);
    let implicit = root.join("implicit");
    let explicit = root.join("explicit");
    put(
        root,
        HOST,
        format!(
            r#"file {implicit:?}, content: secret("@/secrets/raw.age"), mode: 0o600
file {explicit:?}, content: secret("@/secrets/raw.age", format: :raw), mode: 0o600
"#
        ),
    );
    let original = b"private-raw-\"back\\slash\"\x00\xff\r\n";
    seal(root, "raw", original);
    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["secret_paths", "workspace_age_key"]
    );
    let manifest = serde_json::to_value(&bundle.manifest).unwrap();
    for file in manifest["declarations"].as_array().unwrap() {
        let [fragment] = file["content"]["secret_parts"]
            .as_array()
            .unwrap()
            .as_slice()
        else {
            panic!("expected a single secret fragment: {file}");
        };
        assert_eq!(fragment["kind"], "secret");
        assert!(fragment.get("format").is_none());
    }
    let state = state_at(root);
    let outcome =
        apply::prepare_with_identity(&bundle, &state, &root.join("machine.toml"), &identity)
            .unwrap()
            .execute();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
    assert_eq!(fs::read(implicit).unwrap(), original);
    assert_eq!(fs::read(explicit).unwrap(), original);
}

#[test]
fn target_password_plan_redacts_hash_and_blocks_unprivileged_shadow_reads() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let identity = age_workspace(root);
    let name = format!("dotm-users-test-{}", std::process::id());
    put(
        root,
        HOST,
        format!(
            "use_module 'system/users', users: {{{name:?} => {{password_hash_secret: '@/secrets/login-hash.age', locked: true}}}}"
        ),
    );
    let hash = "$6$fixture$synthetic-password-hash-for-target-planning";
    seal(root, "login-hash", format!("{hash}\r\n").as_bytes());
    let plan = crate::target::plan_with_identity(&build(root), None, &identity);
    assert!(
        plan.errors.is_empty() && plan.incomplete_reasons.is_empty(),
        "{plan:?}"
    );
    let output = json!({
        "accounts": plan.accounts, "errors": plan.errors, "incomplete_reasons": plan.incomplete_reasons,
    });
    let password = output["accounts"][0]["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["attribute"] == "password")
        .unwrap();
    assert_eq!(password["before"], "<redacted>");
    assert_eq!(password["after"], "<redacted>");
    assert_eq!(password["needs_change"], true);
    assert!(!output.to_string().contains(hash));
    assert!(!format!("{plan:?}").contains(hash));

    if fs::File::open("/etc/shadow")
        .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
    {
        put(root, HOST, "account 'root', locked: true");
        let plan = crate::target::plan_with_identity(&build(root), None, &identity);
        assert!(plan.errors.is_empty(), "{plan:?}");
        assert_eq!(plan.incomplete_reasons.len(), 1, "{plan:?}");
        assert!(
            plan.incomplete_reasons[0].message.contains("/etc/shadow"),
            "{plan:?}"
        );
        assert!(plan.needs_privilege());
    }
}
