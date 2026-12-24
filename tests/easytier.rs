use std::fs;
use std::path::Path;

use dotm::build::{Declaration, FileData, FileFragment, evaluate};
use serde_json::Value;
use tempfile::TempDir;
use toml_edit::DocumentMut;

const HOST: &str = "hosts/lab.rb";
const CONFIG: &str = "/etc/easytier/config.toml";
const DROPIN_NAME: &str = "50-dotm-config.conf";
const DROPIN_PATH: &str = "/etc/systemd/system/easytier.service.d/50-dotm-config.conf";
const REQUIRED: &str = "network_name: 'lab-mesh', network_key_secret: '@/secrets/easytier.key.age'";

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
                names.push(&item.name);
                bytes.extend_from_slice(b"\"fixture\"");
            }
        }
    }
    assert_eq!(names, ["secrets/easytier.key.age"]);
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
fn module_uses_official_package_and_sensitive_config_with_packaged_service() {
    let root = TempDir::new().unwrap();
    let declarations = module(root.path(), "peers: 'tcp://example.com:11010'");
    let packages = declaration(&declarations, "easytier-core");
    assert_eq!(packages.kind, "packages");
    assert_eq!(packages.arguments, ["easytier-core", "easytier-cli"]);
    let file = declaration(&declarations, CONFIG);
    assert!(file.target_user.is_none());
    assert_eq!(
        file.attributes["package_config"],
        serde_json::json!({"package": "easytier-core", "service": "easytier.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!file.attributes.contains_key(attribute), "{attribute}");
    }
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
    assert!(toml.get("rpc_portal").is_none());
    assert!(toml.get("rpc_portal_whitelist").is_none());
    assert!(toml.get("ipv4").is_none());
    assert!(toml.get("proxy_network").is_none());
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

    let mut dropins = declarations.iter().filter(|d| d.kind == "systemd_service");
    let dropin = dropins.next().expect("missing EasyTier RPC drop-in");
    assert!(dropins.next().is_none());
    assert_eq!(dropin.arguments, ["easytier.service", DROPIN_NAME]);
    assert!(dropin.target_user.is_none());
    let FileData::Plain { bytes } = &dropin.content.as_ref().unwrap().data else {
        panic!("expected a plain drop-in");
    };
    let dropin_text = std::str::from_utf8(bytes).unwrap();
    for directive in [
        "ExecStart",
        "ExecStartPre",
        "LimitCORE",
        "StandardOutput",
        "StandardError",
        "LoadCredential",
    ] {
        assert!(!dropin_text.contains(directive), "{directive}");
    }
    assert_eq!(
        bytes,
        b"[Service]\nEnvironment=ET_RPC_PORTAL=127.0.0.1:0\nEnvironment=ET_RPC_PORTAL_WHITELIST=::1/128\n"
    );

    assert!(declarations.iter().any(|d| {
        d.kind == "systemd_unit"
            && d.arguments == ["easytier.service"]
            && d.attributes["enabled"] == true
            && d.attributes["try_restart_on"] == serde_json::json!([CONFIG, DROPIN_PATH])
    }));
    assert!(!declarations.iter().any(|d| d.kind == "action"));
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
        assert!(evaluated.declarations.iter().any(|d| {
            d.kind == "systemd_service" && d.arguments == ["easytier.service", DROPIN_NAME]
        }));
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
fn renders_proxy_networks_as_a_deterministic_set() {
    let root = TempDir::new().unwrap();
    let options = "peers: 'tcp://peer.test:11010', extra_config: 'mtu = 1380'";
    let single = config(&module(
        root.path(),
        &format!("{options}, proxy_networks: '192.168.1.0/24'"),
    ));
    let parsed = single.parse::<DocumentMut>().unwrap();
    assert_eq!(
        parsed["proxy_network"].as_array_of_tables().unwrap().len(),
        1
    );
    assert_eq!(
        parsed["proxy_network"][0]["cidr"].as_str(),
        Some("192.168.1.0/24")
    );
    assert_eq!(parsed["flags"]["mtu"].as_integer(), Some(1380));

    let render = |networks| {
        config(&module(
            root.path(),
            &format!("{options}, proxy_networks: {networks}"),
        ))
    };
    let multiple = render("['192.168.2.10/32', '192.168.1.0/24', '192.168.2.10/32']");
    assert_eq!(multiple, render("['192.168.1.0/24', '192.168.2.10/32']"));
    let parsed = multiple.parse::<DocumentMut>().unwrap();
    let networks: Vec<_> = parsed["proxy_network"]
        .as_array_of_tables()
        .unwrap()
        .iter()
        .map(|table| table["cidr"].as_str().unwrap())
        .collect();
    assert_eq!(networks, ["192.168.1.0/24", "192.168.2.10/32"]);
}

#[test]
fn configures_custom_tun_interface_and_rejects_invalid_names() {
    let root = TempDir::new().unwrap();
    let options = format!(
        "{REQUIRED}, interface: 'et0', ipv4: '10.144.144.1/24', peers: 'tcp://peer.test:11010'"
    );
    let rendered = config(&module(root.path(), &options));
    let parsed = rendered.parse::<DocumentMut>().unwrap();
    assert_eq!(parsed["flags"]["dev_name"].as_str(), Some("et0"));

    for bad in ["'lo'", "'..'", "'too-long-interface-name'", "'a/b'"] {
        put(
            root.path(),
            HOST,
            format!(
                "use_module 'network/easytier', {REQUIRED}, interface: {bad}, peers: 'tcp://peer.test:11010'\n"
            ),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains("interface"), "{bad}: {error}");
    }
}

#[test]
fn proxy_network_set_can_be_replaced_or_cleared_by_the_host() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/site/feature.rb",
        format!(
            "use_module 'network/easytier', {REQUIRED}, peers: 'tcp://peer.test:11010', proxy_networks: '192.168.1.0/24'\n"
        ),
    );
    for (other, host, expected) in [
        (
            "['192.168.1.0/24', '192.168.1.0/24']",
            "",
            Some("192.168.1.0/24"),
        ),
        ("'192.168.1.0/24'", "", Some("192.168.1.0/24")),
        (
            "'192.168.2.0/24'",
            "use_module 'network/easytier', proxy_networks: '192.168.3.0/24'",
            Some("192.168.3.0/24"),
        ),
        (
            "'192.168.2.0/24'",
            "use_module 'network/easytier', proxy_networks: nil",
            None,
        ),
        ("'192.168.2.0/24'", "", None),
    ] {
        put(
            root.path(),
            "features/other/feature.rb",
            format!("use_module 'network/easytier', proxy_networks: {other}\n"),
        );
        put(
            root.path(),
            HOST,
            format!("use_feature 'site'\nuse_feature 'other'\n{host}\n"),
        );
        let result = evaluate(root.path(), "lab");
        if other == "'192.168.2.0/24'" && host.is_empty() {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("conflicting parameter :proxy_networks"),
                "{error}"
            );
        } else {
            let result = result.unwrap();
            assert!(result.inputs.reusable);
            let parsed = config(&result.declarations).parse::<DocumentMut>().unwrap();
            let entries = parsed
                .get("proxy_network")
                .and_then(|value| value.as_array_of_tables());
            assert_eq!(entries.map(|tables| tables.len()), expected.map(|_| 1));
            assert_eq!(
                entries
                    .and_then(|tables| tables.get(0))
                    .and_then(|entry| entry["cidr"].as_str()),
                expected
            );
        }
    }
}

#[test]
fn rejects_invalid_proxy_networks() {
    let root = TempDir::new().unwrap();
    for value in [
        "[]",
        ":all",
        "['192.168.1.0/24', nil]",
        "'192.168.1.0'",
        "'999.168.1.0/24'",
        "'2001:db8::/32'",
        "'0.0.0.0/0'",
        "'192.168.1.0/33'",
        "'192.168.1.1/24'",
        "'192.168.1.0/024'",
        "'192.168.1.0/24->10.20.1.0/24'",
        r#""192.168.1.0/24\n[flags]""#,
    ] {
        put(
            root.path(),
            HOST,
            format!(
                "use_module 'network/easytier', {REQUIRED}, peers: 'tcp://peer.test:11010', proxy_networks: {value}\n"
            ),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains("proxy_networks"), "{value}: {error}");
    }
}

#[test]
fn rejects_invalid_parameters_and_unsafe_extensions() {
    let root = TempDir::new().unwrap();
    for (params, expected) in [
        (
            "network_key_secret: '@/secrets/key.age', peers: 'tcp://x:1'",
            "network_name",
        ),
        (
            "network_name: 'test', peers: 'tcp://x:1'",
            "network_key_secret",
        ),
        (
            "network_name: '*', network_key_secret: '@/secrets/key.age'",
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
