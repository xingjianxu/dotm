#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;
use std::path::Path;
use std::process::Command;

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, SecretFormat, evaluate};
use dotm::bundle::{BlobData, BlobFragment, Cache, read_verified};
use tempfile::TempDir;

const MODULE: &str = "use_module 'network/imnulogin'";
const OPTIONS: &str =
    "credentials_secret: '@/secrets/imnu.credentials.age', site_secret: '@/secrets/imnu.site.age'";
const CLIENT: &str = "/usr/local/lib/imnulogin/login.py";
const COMMAND: &str = "/usr/local/bin/imnulogin";
const POLICY: &str = "/etc/polkit-1/rules.d/50-imnulogin.rules";
const CREDENTIALS: &str = "/etc/imnulogin/credentials";
const SITE: &str = "/etc/imnulogin/site.json";

fn put(root: &Path, name: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn workspace(source: &str) -> TempDir {
    let root = TempDir::new().unwrap();
    put(root.path(), "hosts/lab.rb", source);
    root
}

fn declaration<'a, T>(entries: &'a [Declaration<T>], kind: &str, name: &str) -> &'a Declaration<T> {
    let mut entries = entries
        .iter()
        .filter(|item| item.kind == kind && item.arguments.first().is_some_and(|arg| arg == name));
    let item = entries
        .next()
        .unwrap_or_else(|| panic!("missing {kind} declaration for {name}"));
    assert!(entries.next().is_none(), "duplicate {kind} for {name}");
    assert!(
        item.target_user.is_none(),
        "{kind} {name} must be system scoped"
    );
    item
}

fn plain(entry: &Declaration) -> &str {
    let FileData::Plain { bytes } = &entry.content.as_ref().unwrap().data else {
        panic!("expected plain rendered text for {:?}", entry.arguments);
    };
    std::str::from_utf8(bytes).unwrap()
}

fn assert_lines(content: &str, expected: &[&str]) {
    for line in expected {
        assert!(
            content.lines().any(|actual| actual == *line),
            "missing {line:?} in {content}"
        );
    }
}

fn evaluate_default() -> Evaluation {
    let root = workspace(&format!("{MODULE}, {OPTIONS}"));
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    result
}

#[test]
fn defaults_generate_two_sensitive_files_and_a_dynamic_user_service() {
    let result = evaluate_default();
    let entries = &result.declarations;
    let mut installed: Vec<_> = entries
        .iter()
        .filter(|entry| entry.kind == "packages")
        .flat_map(|entry| entry.arguments.iter().map(|value| value.as_str().unwrap()))
        .collect();
    installed.sort_unstable();
    assert_eq!(installed, ["polkit", "python"]);

    for (path, name, validation) in [
        (CREDENTIALS, "imnu.credentials", "credentials"),
        (SITE, "imnu.site", "site"),
    ] {
        let file = declaration(entries, "file", path);
        assert_eq!(file.attributes["owner"], "root");
        assert_eq!(file.attributes["group"], "root");
        assert_eq!(file.attributes["mode"], 0o600);
        let FileData::Sensitive { fragments } = &file.content.as_ref().unwrap().data else {
            panic!("{path} must be sensitive");
        };
        let [FileFragment::Secret { format, item, .. }] = fragments.as_slice() else {
            panic!("{path} must contain only its secret");
        };
        assert_eq!(*format, SecretFormat::Raw);
        assert_eq!(item.name, format!("secrets/{name}.age"));
        let command = file.attributes["validate"].as_array().unwrap();
        assert_eq!(command[0], "/usr/bin/python");
        assert_eq!(command[1], "-I");
        assert_eq!(&command[command.len() - 2..], [validation, "%s"]);
    }

    let private_dir = declaration(entries, "directory", "/etc/imnulogin");
    assert_eq!(private_dir.attributes["owner"], "root");
    assert_eq!(private_dir.attributes["group"], "root");
    assert_eq!(private_dir.attributes["mode"], 0o700);

    for (path, mode) in [(CLIENT, 0o755), (COMMAND, 0o755), (POLICY, 0o644)] {
        let file = declaration(entries, "file", path);
        assert_eq!(file.attributes["owner"], "root");
        assert_eq!(file.attributes["group"], "root");
        assert_eq!(file.attributes["mode"], mode);
    }

    let service = plain(declaration(entries, "systemd_service", "imnulogin.service"));
    assert_lines(
        service,
        &[
            "After=network-online.target",
            "After=NetworkManager.service",
            "Wants=network-online.target",
            "DynamicUser=yes",
            "Type=oneshot",
            "Restart=on-failure",
            "RestartSec=30s",
            "RestartPreventExitStatus=77 78",
            "LoadCredential=credentials:/etc/imnulogin/credentials",
            "LoadCredential=site.json:/etc/imnulogin/site.json",
        ],
    );
    assert!(!service.contains("LimitCORE"));
    assert!(service.contains(CLIENT));
    assert!(service.contains(r#""--timeout" "15""#));
    assert!(
        !entries
            .iter()
            .any(|entry| matches!(entry.kind.as_str(), "account" | "systemd_sysuser"))
    );
    assert!(
        !entries.iter().any(|entry| {
            entry.kind == "systemd_unit" && entry.arguments == ["imnulogin.service"]
        })
    );

    let timer = plain(declaration(entries, "systemd_unit_file", "imnulogin.timer"));
    assert_lines(
        timer,
        &[
            "OnBootSec=1min",
            "OnUnitActiveSec=1h",
            "Unit=imnulogin.service",
            "WantedBy=timers.target",
        ],
    );
    let timer_state = declaration(entries, "systemd_unit", "imnulogin.timer");
    assert_eq!(timer_state.attributes["enabled"], true);
    assert_eq!(timer_state.attributes["running"], true);
}

#[test]
fn host_cancels_a_feature_override_and_disables_only_automation() {
    let root = workspace(&format!(
        "use_feature 'campus'\nuse_feature 'schedule'\n\
         {MODULE}, package: nil, enabled: false, interval: '2h', timeout: 90, \
         extra_config: {{accuracy_sec: nil}}"
    ));
    put(
        root.path(),
        "features/campus.rb",
        format!("{MODULE}, {OPTIONS}, interval: '30min', extra_config: {{accuracy_sec: '5s'}}"),
    );
    put(
        root.path(),
        "features/schedule.rb",
        format!("{MODULE}, extra_config: {{randomized_delay_sec: '8s'}}"),
    );
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    let entries = &result.declarations;
    assert!(entries.iter().all(|entry| entry.kind != "packages"));

    let timer = plain(declaration(entries, "systemd_unit_file", "imnulogin.timer"));
    assert_lines(timer, &["OnUnitActiveSec=2h", "RandomizedDelaySec=8s"]);
    assert!(!timer.contains("AccuracySec=5s"));
    let timer_state = declaration(entries, "systemd_unit", "imnulogin.timer");
    assert_eq!(timer_state.attributes["enabled"], false);
    assert_eq!(timer_state.attributes["running"], false);
    let service = plain(declaration(entries, "systemd_service", "imnulogin.service"));
    assert!(service.contains(r#""--timeout" "90""#));
    assert_lines(service, &["Restart=no"]);
    declaration(entries, "file", COMMAND);
    declaration(entries, "file", POLICY);

    let first_service = service.to_owned();
    let first_timer = timer.to_owned();
    let host = root.path().join("hosts/lab.rb");
    let source = fs::read_to_string(&host).unwrap();
    fs::write(
        host,
        source.replace(
            "use_feature 'campus'\nuse_feature 'schedule'",
            "use_feature 'schedule'\nuse_feature 'campus'",
        ),
    )
    .unwrap();
    let reordered = evaluate(root.path(), "lab").unwrap().declarations;
    assert_eq!(
        first_service,
        plain(declaration(
            &reordered,
            "systemd_service",
            "imnulogin.service"
        ))
    );
    assert_eq!(
        first_timer,
        plain(declaration(
            &reordered,
            "systemd_unit_file",
            "imnulogin.timer"
        ))
    );

    put(
        root.path(),
        "features/schedule.rb",
        format!("{MODULE}, interval: '3h', extra_config: {{randomized_delay_sec: '8s'}}"),
    );
    put(
        root.path(),
        "hosts/lab.rb",
        "use_feature 'campus'\nuse_feature 'schedule'",
    );
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    for field in ["interval", "features/campus.rb", "features/schedule.rb"] {
        assert!(error.contains(field), "{error}");
    }
}

#[test]
fn rejects_invalid_parameters_and_removed_access_options() {
    for (options, expected) in [
        (
            "site_secret: '@/secrets/imnu.site.age'",
            "credentials_secret",
        ),
        (
            "credentials_secret: '@/secrets/imnu.credentials.age'",
            "site_secret",
        ),
        (
            "credentials_secret: '../credentials', site_secret: '@/secrets/imnu.site.age'",
            "credentials_secret",
        ),
        (
            "credentials_secret: '@/secrets/imnu.credentials.age', site_secret: nil",
            "site_secret",
        ),
    ] {
        let root = workspace(&format!("{MODULE}, {options}"));
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }

    for (options, expected) in [
        ("enabled: 'true'", "enabled"),
        ("boot_delay: '0s'", "boot_delay"),
        ("interval: 'daily'", "interval"),
        ("retry_delay: 30", "retry_delay"),
        ("timeout: 0", "timeout"),
        ("timeout: 121", "timeout"),
        ("package: 'python2'", "package"),
        ("extra_config: nil", "extra_config"),
        (
            "extra_config: {exec_start: '/usr/bin/false'}",
            "extra_config",
        ),
        (
            "extra_config: {randomized_delay_sec: '-5s'}",
            "randomized_delay_sec",
        ),
        ("users: ['alice']", "users"),
        ("group: 'wheel'", "group"),
    ] {
        let root = workspace(&format!("{MODULE}, {OPTIONS}, {options}"));
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn cached_bundle_carries_ciphertext_for_both_secrets() {
    let root = workspace(&format!("{MODULE}, {OPTIONS}"));
    age_fixture::workspace_identity(root.path(), &root.path().join("fixture.key"));
    let markers: [(&str, &str, &[u8]); 2] = [
        (CREDENTIALS, "imnu.credentials", b"fixture-private-password"),
        (SITE, "imnu.site", b"fixture-private-site-config"),
    ];
    let ciphertexts = markers.map(|(_, name, marker)| age_fixture::seal(root.path(), name, marker));

    let cache = Cache::at(root.path().join("cache"));
    let first = cache.build(root.path(), "lab").unwrap();
    let second = cache.build(root.path(), "lab").unwrap();
    assert_eq!(first.info.sha256, second.info.sha256);
    assert_eq!(first.info.path, second.info.path);
    let bytes = fs::read(first.info.path).unwrap();
    let bundle = read_verified(&bytes, &first.info.sha256).unwrap();
    assert!(
        !bundle
            .manifest
            .required_capabilities
            .iter()
            .any(|capability| capability == "systemd_sysusers")
    );

    for ((path, name, _), ciphertext) in markers.into_iter().zip(ciphertexts) {
        let file = declaration(&bundle.manifest.declarations, "file", path);
        let BlobData::Sensitive { secret_parts } = &file.content.as_ref().unwrap().data else {
            panic!("{path} must carry a sensitive fragment");
        };
        let [BlobFragment::Secret { blob, item, format }] = secret_parts.as_slice() else {
            panic!("{path} must carry exactly one secret");
        };
        assert_eq!(item.name, format!("secrets/{name}.age"));
        assert_eq!(*format, SecretFormat::Raw);
        assert_eq!(bundle.blobs[blob], ciphertext);
    }

    let manifest = serde_json::to_vec(&bundle.manifest).unwrap();
    for (_, _, marker) in markers {
        assert!(
            !manifest
                .windows(marker.len())
                .any(|window| window == marker)
        );
        assert!(
            bundle
                .blobs
                .values()
                .all(|bytes| { !bytes.windows(marker.len()).any(|window| window == marker) })
        );
    }
}

#[test]
fn rendered_python_client_and_staged_validators_use_only_loopback_fixtures() {
    let result = evaluate_default();
    let entries = &result.declarations;
    let scratch = TempDir::new().unwrap();
    put(
        scratch.path(),
        "login.py",
        plain(declaration(entries, "file", CLIENT)),
    );

    let validator_args = |path| {
        let command = &declaration(entries, "file", path).attributes["validate"];
        command
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .map(|arg| arg.as_str().unwrap())
            .filter(|arg| *arg != "%s")
            .collect::<Vec<_>>()
    };
    let validators = [validator_args(CREDENTIALS), validator_args(SITE)];
    let output = Command::new("python3")
        .arg("-I")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/imnulogin_client.py"
        ))
        .arg(scratch.path())
        .arg(serde_json::to_string(&validators).unwrap())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "simulated login failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
