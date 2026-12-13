use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use dotm::apply::{PreparedApply, prepare};
use dotm::build::evaluate;
use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use dotm::state::StatePaths;
use dotm::target::{Plan, plan};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    state: StatePaths,
}

impl Fixture {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        fs::create_dir(root.path().join("hosts")).unwrap();
        let state = StatePaths {
            database: root.path().join("state.db"),
            apply_lock: root.path().join("apply.lock"),
        };
        fs::write(&state.database, []).unwrap();
        fs::write(&state.apply_lock, []).unwrap();
        Self { root, state }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn bundle(&self, source: &str) -> VerifiedBundle {
        fs::write(self.path("hosts/lab.rb"), source).unwrap();
        let built = Cache::at(self.path("cache"))
            .build(self.root.path(), "lab")
            .unwrap();
        read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
    }

    fn prepare<'a>(&'a self, bundle: &'a VerifiedBundle) -> PreparedApply<'a> {
        prepare(bundle, &self.state, &self.path("machine.toml")).unwrap()
    }

    fn initialize_age(&self) -> PathBuf {
        let identity = self.path("host.key");
        let keys = self.path("hosts/lab/keys");
        fs::create_dir_all(&keys).unwrap();
        fs::write(
            keys.join("host.pub"),
            dotm::secrets::init(&identity).unwrap(),
        )
        .unwrap();
        fs::write(
            self.path("machine.toml"),
            format!("host_age_identity = {identity:?}\n"),
        )
        .unwrap();
        fs::write(self.path("hosts/lab.rb"), "age_key\n").unwrap();
        identity
    }

    fn set_secret(&self, value: &[u8]) {
        let mut setter = Command::new(env!("CARGO_BIN_EXE_dotm"))
            .current_dir(self.root.path())
            .env("XDG_CACHE_HOME", self.path("cli-cache"))
            .env("XDG_CONFIG_HOME", self.path("cli-config"))
            .args(["secret", "set", "--host", "lab", "--system", "wifi.key"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        setter.stdin.take().unwrap().write_all(value).unwrap();
        let output = setter.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn assert_capability_is_required(bundle: &VerifiedBundle, capability: &str) {
    let mut manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let capabilities = manifest["required_capabilities"].as_array_mut().unwrap();
    let before = capabilities.len();
    capabilities.retain(|item| item != capability);
    assert_eq!(capabilities.len() + 1, before);
    if capabilities.is_empty() {
        manifest["format_version"] = 1.into();
    }
    let mut archive = tar::Builder::new(zstd::stream::Encoder::new(Vec::new(), 3).unwrap());
    let mut add = |path: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        archive.append_data(&mut header, path, bytes).unwrap();
    };
    add("manifest.json", &serde_json::to_vec(&manifest).unwrap());
    for (digest, blob) in &bundle.blobs {
        add(&format!("blobs/{digest}"), blob);
    }
    let compressed = archive.into_inner().unwrap().finish().unwrap();
    let digest = format!("{:x}", Sha256::digest(&compressed));
    let error = read_verified(&compressed, &digest).unwrap_err().to_string();
    assert!(
        error.contains("inconsistent manifest capabilities"),
        "{error}"
    );
}

fn program(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(name))
        .find(|path| path.is_absolute() && path.is_file())
        .unwrap()
}

#[test]
fn hidden_backup_plan_and_apply_share_the_numbered_same_directory_policy() {
    let fixture = Fixture::new();
    let target = fixture.path("wired.nmconnection");
    let old = b"pre-existing profile";
    fs::write(&target, old).unwrap();
    fs::write(fixture.path(".wired.nmconnection.bak"), b"keep").unwrap();
    let preview_path = fixture.path(".wired.nmconnection.bak.1");
    let actual_path = fixture.path(".wired.nmconnection.bak.2");

    let legacy = fixture.bundle(&format!("file {target:?}, content: 'legacy'"));
    assert_eq!(legacy.manifest.format_version, 1);
    assert!(legacy.manifest.required_capabilities.is_empty());
    assert_eq!(
        fixture.prepare(&legacy).plan().resources[0].backup_path,
        Some(fixture.path("wired.nmconnection.bak"))
    );

    let bundle = fixture.bundle(&format!(
        "file {target:?}, content: 'managed profile', backup: :hidden"
    ));
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["file_hidden_backup"]
    );
    assert_capability_is_required(&bundle, "file_hidden_backup");
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    assert_eq!(
        prepared.plan().resources[0].backup_path.as_ref(),
        Some(&preview_path)
    );
    assert!(!preview_path.exists());

    // The observed backup slot becomes occupied after planning.
    fs::write(&preview_path, b"keep after plan").unwrap();
    let outcome = prepared.execute();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
    assert_eq!(outcome.backups.get(&target), Some(&actual_path));
    assert_eq!(fs::read(&actual_path).unwrap(), old);
    assert_eq!(fs::read(&target).unwrap(), b"managed profile");
    assert_eq!(fs::read(preview_path).unwrap(), b"keep after plan");
    assert_eq!(
        fs::read(fixture.path(".wired.nmconnection.bak")).unwrap(),
        b"keep"
    );
    assert!(!fixture.path("wired.nmconnection.bak").exists());

    let retry = fixture.prepare(&bundle).execute();
    assert_eq!(retry.exit_code, 0, "{:?}", retry.plan);
    assert!(retry.backups.is_empty());
}

#[test]
fn hidden_backup_redacts_previous_profile_in_plan_and_apply() {
    let fixture = Fixture::new();
    let target = fixture.path("wifi.nmconnection");
    let backup = fixture.path(".wifi.nmconnection.bak");
    let content_diff = |plan: &Plan, before: &str, after: &str, stage: &str| {
        let [resource] = plan.resources.as_slice() else {
            panic!("expected one planned profile during {stage}");
        };
        let diff = resource
            .diff
            .iter()
            .find(|diff| diff.attribute == "content")
            .unwrap();
        assert!(
            diff.before == before,
            "unexpected preview of previous content during {stage}"
        );
        assert_eq!(diff.after, after, "{stage}");
    };
    let first_profile = "[wifi-security]\npsk=old-fixture-password\n";
    for (index, old, new) in [
        (0, first_profile, "[wifi]\nssid=Open Guest\n"),
        (
            1,
            "[wifi-security]\npsk=changed-fixture-password\n",
            "[wifi]\nssid=Another Guest\n",
        ),
    ] {
        fs::write(&target, old).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let managed = fixture.state.read_managed_resources().unwrap();
        let source = format!("file {target:?}, content: {new:?}, mode: 0o600");
        let ordinary = fixture.bundle(&source);
        content_diff(&plan(&ordinary, Some(&managed)), old, new, "ordinary plan");

        let hidden = fixture.bundle(&format!("{source}, backup: :hidden"));
        let preview = plan(&hidden, Some(&managed));
        content_diff(&preview, "redacted", new, "hidden plan");
        assert!(!format!("{preview:?}").contains("fixture-password"));
        assert_eq!(
            preview.resources[0].backup_path.as_ref(),
            (index == 0).then_some(&backup)
        );
        assert!(!preview.resources[0].encrypted_backup());

        let applied = fixture.prepare(&hidden).execute();
        assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
        content_diff(&applied.plan, "redacted", new, "hidden apply");
        assert!(!format!("{applied:?}").contains("fixture-password"));
        assert_eq!(
            applied.backups.get(&target),
            (index == 0).then_some(&backup)
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), new);
        assert!(fs::read(&backup).unwrap() == first_profile.as_bytes());
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(!fixture.path(".wifi.nmconnection.bak.1").exists());
}

#[test]
fn hidden_backup_supports_attribute_priority_and_rejects_unknown_styles() {
    let fixture = Fixture::new();
    let ordinary = fixture.path("ordinary");
    let hidden = fixture.path("hidden");
    for path in [&ordinary, &hidden] {
        fs::write(path, b"original").unwrap();
    }
    let bundle = fixture.bundle(&format!(
        "file {ordinary:?}, content: 'managed', backup: default(:hidden)\n\
         file {ordinary:?}, backup: nil\n\
         file {hidden:?}, content: 'managed', backup: nil\n\
         file {hidden:?}, backup: force(:hidden)\n"
    ));
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["file_hidden_backup"]
    );
    let prepared = fixture.prepare(&bundle);
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    for (target, expected) in [
        (&ordinary, fixture.path("ordinary.bak")),
        (&hidden, fixture.path(".hidden.bak")),
    ] {
        let plan = prepared
            .plan()
            .resources
            .iter()
            .find(|item| &item.desired.path == target)
            .unwrap();
        assert_eq!(plan.backup_path.as_ref(), Some(&expected));
    }
    let result = prepared.execute();
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    assert_eq!(result.backups[&ordinary], fixture.path("ordinary.bak"));
    assert_eq!(result.backups[&hidden], fixture.path(".hidden.bak"));

    for bad in ["'hidden'", ":plain", "true"] {
        fs::write(
            fixture.path("hosts/lab.rb"),
            format!("file {ordinary:?}, backup: {bad}"),
        )
        .unwrap();
        let error = evaluate(fixture.root.path(), "lab")
            .unwrap_err()
            .to_string();
        assert!(error.contains("file backup"), "{error}");
    }
}

#[test]
fn nm_psk_renders_valid_values_and_encrypts_the_hidden_backup() {
    let fixture = Fixture::new();
    let identity = fixture.initialize_age();
    let target = fixture.path("wifi.nmconnection");
    let backup = fixture.path(".wifi.nmconnection.bak");
    let previous = b"previous WIFI fixture";
    fs::write(&target, previous).unwrap();
    let declaration = format!(
        "age_key\nfile {target:?}, mode: 0o600, backup: :hidden, \
         content: concat('psk=', secret('wifi.key', format: :nm_psk), \"\\n\")\n"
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
        fixture.set_secret(input.as_bytes());
        let bundle = fixture.bundle(&declaration);
        assert_eq!(bundle.manifest.format_version, 2);
        assert_eq!(
            bundle.manifest.required_capabilities,
            ["file_hidden_backup", "secret_format_nm_psk"]
        );
        if index == 0 {
            assert_capability_is_required(&bundle, "secret_format_nm_psk");
        }
        assert!(bundle.blobs.values().all(|blob| {
            !blob
                .windows(input.len())
                .any(|part| part == input.as_bytes())
        }));

        let prepared = fixture.prepare(&bundle);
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
    dotm::secrets::decrypt(
        encrypted.as_slice(),
        &dotm::secrets::load_identities(&identity).unwrap(),
        &mut decrypted,
    )
    .unwrap();
    assert_eq!(decrypted, previous);
    assert!(!fixture.path("wifi.nmconnection.bak").exists());

    for invalid in [
        b"too-shr".to_vec(),
        b"indoor\nkey-valuable".to_vec(),
        b"indoor\x00key-valuable".to_vec(),
        b"indoor\xffkey-valuable".to_vec(),
        "á-private-fixture".as_bytes().to_vec(),
        vec![b'Z'; 64],
        vec![b'A'; 65],
    ] {
        fixture.set_secret(&invalid);
        let bundle = fixture.bundle(&declaration);
        let prepared = fixture.prepare(&bundle);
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
    assert!(!fixture.path(".wifi.nmconnection.bak.1").exists());
}

#[test]
fn sensitive_validation_failure_keeps_original_and_never_publishes_a_backup() {
    let fixture = Fixture::new();
    fixture.initialize_age();
    let target = fixture.path("protected.nmconnection");
    fs::write(&target, b"original fixture").unwrap();
    let identity = fs::metadata(&target).unwrap().permissions().mode();
    fixture.set_secret(b"secret-validator-sentinel");
    let shell = program("sh");
    let validator =
        r#"IFS= read -r line < "$1"; printf '%s\n' "$line"; printf '%s\n' "$line" >&2; exit 37"#;
    let bundle = fixture.bundle(&format!(
        "age_key\nfile {target:?}, content: concat(secret('wifi.key', format: :nm_psk), \"\\n\"), \
         backup: :hidden, mode: 0o600, validate: [{shell:?}, '-c', {validator:?}, 'check', '%s']"
    ));
    let prepared = fixture.prepare(&bundle);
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
    assert!(!fixture.path(".protected.nmconnection.bak").exists());
    assert!(!fixture.path("protected.nmconnection.bak").exists());
    assert!(fs::read_dir(fixture.path("")).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".dotm-")
    }));
}
