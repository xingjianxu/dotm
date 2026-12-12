use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use dotm::build::{Declaration, FileData, FileFragment, evaluate};
use dotm::bundle::{BundleInfo, read_verified};
use dotm::state::StatePaths;
use serde_json::Value;
use tempfile::TempDir;
use toml_edit::DocumentMut;

const HOST: &str = "hosts/lab.rb";
const CONFIG: &str = "/etc/easytier/dotm.toml";
const DROPIN: &str = "/etc/systemd/system/easytier.service.d/50-dotm-config.conf";
const REQUIRED: &str = "network_name: 'lab-mesh', network_key_secret: 'easytier.key'";

fn put(root: &Path, name: &str, data: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn declaration<'a>(declarations: &'a [Declaration], argument: &str) -> &'a Declaration {
    declarations
        .iter()
        .find(|declaration| declaration.arguments.first().and_then(Value::as_str) == Some(argument))
        .unwrap_or_else(|| panic!("missing declaration for {argument}"))
}

fn config(declarations: &[Declaration]) -> String {
    let file = declaration(declarations, CONFIG);
    let FileData::Sensitive { fragments } = &file.content.as_ref().unwrap().data else {
        panic!("expected sensitive configuration");
    };
    let mut bytes = Vec::new();
    let mut names = Vec::new();
    for fragment in fragments {
        match fragment {
            FileFragment::Literal { bytes: literal } => bytes.extend_from_slice(literal),
            FileFragment::Secret { format, item, .. } => {
                assert_eq!(serde_json::to_value(format).unwrap(), "toml_string");
                assert!(item.user.is_none());
                names.push(&item.name);
                bytes.extend_from_slice(b"\"fixture\"");
            }
        }
    }
    assert_eq!(names, ["easytier.key"]);
    String::from_utf8(bytes).unwrap()
}

fn module(root: &Path, options: &str) -> Vec<Declaration> {
    put(
        root,
        HOST,
        format!("use_module \"network/easytier\", {REQUIRED}, {options}\n"),
    );
    let evaluated = evaluate(root, "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    evaluated.declarations
}

#[test]
fn reserves_rpc_and_claims_only_local_listener_ports() {
    use dotm::build::{PortStatus, PortValue};
    let root = TempDir::new().unwrap();
    for (options, listener) in [
        ("peers: 'tcp://peer.test:11010'", None),
        (
            "listeners: ['tcp://0.0.0.0:11010', 'udp://[::]:11010']",
            Some(PortValue::Single { port: 11010 }),
        ),
        (
            "listeners: ['udp://[::1]:22020', 'tcp://127.0.0.1:11010']",
            Some(PortValue::List {
                ports: vec![11010, 22020],
            }),
        ),
    ] {
        put(
            root.path(),
            HOST,
            format!("use_module 'network/easytier', {REQUIRED}, {options}"),
        );
        let result = evaluate(root.path(), "lab").unwrap();
        assert!(result.inputs.reusable);
        assert_eq!(result.ports.len(), 1 + usize::from(listener.is_some()));
        let rpc = result.ports.last().unwrap();
        assert_eq!(rpc.name, "easytier_rpc");
        assert_eq!(rpc.status, PortStatus::Reserved);
        assert_eq!(
            rpc.value,
            PortValue::Range {
                start: 15888,
                end: 15899
            }
        );
        if let Some(value) = listener {
            assert_eq!(result.ports[0].name, "easytier");
            assert_eq!(result.ports[0].value, value);
            assert_eq!(result.ports[0].status, PortStatus::Active);
        }
    }
    put(root.path(), "ports.rb", "port :easytier, 11011");
    put(
        root.path(),
        HOST,
        format!("use_module 'network/easytier', {REQUIRED}, listeners: 'tcp://[::]:11010'"),
    );
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains(":easytier claim and override conflict"),
        "{error}"
    );
}

#[test]
fn module_uses_official_package_sensitive_config_and_restricted_service() {
    let root = TempDir::new().unwrap();
    let declarations = module(root.path(), "peers: 'tcp://example.com:11010'");
    assert_eq!(declaration(&declarations, "easytier-core").kind, "packages");
    let file = declaration(&declarations, CONFIG);
    assert!(file.target_user.is_none());
    assert_eq!(file.attributes["owner"], "root");
    assert_eq!(file.attributes["group"], "root");
    assert_eq!(file.attributes["mode"], 0o600);
    assert!(
        file.attributes["validate"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg.as_str().is_some_and(|s| s.contains("--check-config")))
    );
    assert_eq!(
        file.attributes["validate"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "%s"
    );

    let rendered = config(&declarations);
    assert!(rendered.starts_with("# Managed by dotm (builtin/network/easytier)\n"));
    let toml = rendered.parse::<DocumentMut>().unwrap();
    assert_eq!(toml["dhcp"].as_bool(), Some(true));
    assert!(toml.get("ipv4").is_none());
    assert!(toml["listeners"].as_array().unwrap().is_empty());
    assert_eq!(
        toml["peer"][0]["uri"].as_str(),
        Some("tcp://example.com:11010")
    );
    assert_eq!(
        toml["network_identity"]["network_name"].as_str(),
        Some("lab-mesh")
    );
    assert_eq!(toml["flags"]["private_mode"].as_bool(), Some(true));
    assert_eq!(toml["flags"]["enable_encryption"].as_bool(), Some(true));
    assert_eq!(toml["flags"]["enable_exit_node"].as_bool(), Some(false));
    assert_eq!(
        toml["flags"]["relay_network_whitelist"].as_str(),
        Some("lab-mesh")
    );

    let dropin = declarations
        .iter()
        .find(|d| d.kind == "systemd_service")
        .unwrap();
    assert_eq!(
        dropin.arguments,
        ["easytier.service", "50-dotm-config.conf"]
    );
    let FileData::Plain { bytes } = &dropin.content.as_ref().unwrap().data else {
        panic!("expected plain unit settings");
    };
    let text = std::str::from_utf8(bytes).unwrap();
    for setting in [
        "LoadCredential=easytier.toml:/etc/easytier/dotm.toml",
        "ExecStartPre=",
        "--rpc-portal=127.0.0.1:0",
        "--rpc-portal-whitelist=::1/128",
        "--disable-env-parsing",
        "StandardOutput=null",
        "StandardError=null",
        "--file-log-level=off",
    ] {
        assert!(text.contains(setting), "{setting} is missing from {text}");
    }
    assert!(declarations.iter().any(|d| {
        d.kind == "systemd_unit"
            && d.arguments == ["easytier.service"]
            && d.attributes["enabled"] == true
    }));
    assert_eq!(
        declaration(&declarations, "restart-easytier").attributes["watch"],
        serde_json::json!([CONFIG, DROPIN]),
    );
}

#[test]
fn renders_static_addresses_and_honors_inheritance_and_package_nil() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/site/feature.rb",
        format!("use_module \"network/easytier\", {REQUIRED}, peers: 'tcp://old.example:11010'\n"),
    );
    let mut prior = String::new();
    for listeners in [
        "['udp://[::]:11010', 'tcp://0.0.0.0:11010', 'tcp://0.0.0.0:11010']",
        "['tcp://0.0.0.0:11010', 'udp://[::]:11010']",
    ] {
        put(
            root.path(),
            HOST,
            format!(
                "use_feature 'site'\nuse_module 'network/easytier', ipv4: '10.90.2.4', peers: nil, package: nil, listeners: {listeners}, extra_config: ['mtu = 1380', 'latency_first = true']\n"
            ),
        );
        let evaluated = evaluate(root.path(), "lab").unwrap();
        assert!(evaluated.inputs.reusable);
        assert!(evaluated.declarations.iter().all(|d| d.kind != "packages"));
        let rendered = config(&evaluated.declarations);
        if !prior.is_empty() {
            assert_eq!(rendered, prior);
        }
        prior = rendered;
    }
    let toml = prior.parse::<DocumentMut>().unwrap();
    assert_eq!(toml["ipv4"].as_str(), Some("10.90.2.4/24"));
    assert_eq!(toml["dhcp"].as_bool(), Some(false));
    assert!(toml.get("peer").is_none());
    assert_eq!(toml["listeners"][0].as_str(), Some("tcp://0.0.0.0:11010"));
    assert_eq!(toml["listeners"][1].as_str(), Some("udp://[::]:11010"));
    assert_eq!(toml["flags"]["latency_first"].as_bool(), Some(true));
    assert_eq!(toml["flags"]["mtu"].as_integer(), Some(1380));
}

#[test]
fn rejects_invalid_parameters_and_unsafe_extensions() {
    let root = TempDir::new().unwrap();
    for (params, expected) in [
        (
            "network_key_secret: 'key', peers: 'tcp://x:1'",
            "network_name",
        ),
        (
            "network_name: 'test', peers: 'tcp://x:1'",
            "network_key_secret",
        ),
        (
            "network_name: '*', network_key_secret: 'key'",
            "network_name",
        ),
        (
            "network_name: 'test', network_key_secret: 'a/b'",
            "network_key_secret",
        ),
        (REQUIRED, "at least one"),
        (
            &format!("{REQUIRED}, listeners: 'tcp://0.0.0.0:15888'"),
            "reserved for EasyTier RPC",
        ),
        (&format!("{REQUIRED}, peers: []"), "peers"),
        (&format!("{REQUIRED}, peers: 'quic://relay:123'"), "peers"),
        (
            &format!("{REQUIRED}, peers: 'tcp://user@relay:123'"),
            "peers",
        ),
        (&format!("{REQUIRED}, peers: 'tcp://relay:123/'"), "peers"),
        (&format!("{REQUIRED}, peers: 'tcp://relay:65536'"), "port"),
        (
            &format!("{REQUIRED}, listeners: 'udp://example.com:1'"),
            "listeners",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', ipv4: '::1'"),
            "IPv4",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', ipv4: '10.0.0.2/32'"),
            "prefix",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', dhcp: false"),
            "requires ipv4",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', ipv4: '10.0.0.2', dhcp: true"),
            "mutually exclusive",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', package: 'easytier-bin'"),
            "package",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', extra_config: '[network_identity]'"),
            "extra_config",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', extra_config: 'private_mode = false'"),
            "extra_config",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', extra_config: ['mtu = 1280', 'mtu = 1400']"),
            "duplicate",
        ),
        (
            &format!("{REQUIRED}, peers: 'tcp://x:1', extra_config: 'mtu = 1'"),
            "mtu",
        ),
    ] {
        put(
            root.path(),
            HOST,
            format!("use_module 'network/easytier', {params}\n"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{params}: {error}");
    }
    put(
        root.path(),
        HOST,
        format!(
            "for_user('alice') {{ use_module 'network/easytier', {REQUIRED}, peers: 'tcp://x:1' }}\n"
        ),
    );
    let evaluated = evaluate(root.path(), "lab").unwrap();
    assert!(
        declaration(&evaluated.declarations, CONFIG)
            .target_user
            .is_none()
    );
}

#[test]
fn toml_string_secret_applies_literal_data_and_redacts_validation_errors() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let identity = root.join("host.key");
    put(
        root,
        "hosts/lab/keys/host.pub",
        dotm::secrets::init(&identity).unwrap(),
    );
    put(
        root,
        "machine.toml",
        format!("host_age_identity = {identity:?}\n"),
    );
    put(root, HOST, "age_key\n");
    let dotm = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
        command
            .current_dir(root)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .args(args);
        command
    };
    let set_secret = |value: &[u8]| {
        let mut child = dotm(&["secret", "set", "--host", "lab", "--system", "key"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(value).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let build = || {
        let output = dotm(&["build", "--host", "lab"]).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let info: BundleInfo = serde_json::from_slice(&output.stdout).unwrap();
        read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap()
    };

    let target = root.join("rendered.toml");
    let secret = "private-easytier-fixture-\"'\\\n\r\u{7f}\u{1b}\u{00e9}";
    set_secret(format!("{secret}\r\n").as_bytes());
    put(
        root,
        HOST,
        format!(
            "age_key\nfile {target:?}, content: concat('key = ', secret('key', format: :toml_string), \"\\n\"), mode: 0o600\n"
        ),
    );
    let bundle = build();
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["secret_format_toml_string"]
    );
    assert!(
        bundle
            .blobs
            .values()
            .all(|blob| !String::from_utf8_lossy(blob).contains("private-easytier"))
    );
    let state = StatePaths {
        database: root.join("state.db"),
        apply_lock: root.join("apply.lock"),
    };
    fs::write(&state.database, []).unwrap();
    fs::write(&state.apply_lock, []).unwrap();
    let machine = root.join("machine.toml");
    let prepared = dotm::apply::prepare(&bundle, &state, &machine).unwrap();
    assert!(!format!("{:?}", prepared.plan()).contains("private-easytier"));
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    let first = fs::read_to_string(&target).unwrap();
    assert_eq!(
        first.parse::<DocumentMut>().unwrap()["key"].as_str(),
        Some(secret)
    );

    set_secret(b"private-easytier-invalid-\xff");
    let bundle = build();
    let rejected = dotm::apply::prepare(&bundle, &state, &machine).unwrap();
    assert_eq!(rejected.exit_code(), 3);
    let diagnostic = format!("{:?}", rejected.plan());
    assert!(diagnostic.contains("not valid UTF-8 for toml_string format"));
    assert!(!diagnostic.contains("private-easytier"));
    assert_eq!(fs::read_to_string(target).unwrap(), first);
}
