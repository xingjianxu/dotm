use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use dotm::build::{Declaration, FileData, FileFragment, SecretFormat, evaluate};
use dotm::bundle::{BundleInfo, read_verified};
use dotm::state::StatePaths;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";
const CONFIG: &str = "/etc/xray/config.json";
const DROPIN: &str = "/etc/systemd/system/xray.service.d/50-dotm-config.conf";
const CONFIG_TEST_ERROR: &str = "xray configuration test failed (details redacted)";
const UUID: &str = "3d7ac508-f8b0-45d7-9b4c-fa76dc228967";
const PUBLIC_KEY: &str = "m2GQFKUheTrE1yHZKFL1dS9ID8bGsig5uI6URCEoL0Y";
const SERVER_PARAMS: &str =
    r#"role: :server, uuid_secret: "xray.uuid", private_key_secret: "xray.private_key""#;
const CLIENT_PARAMS: &str = r#"role: :client, server: "example.com""#;

fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn declaration<'a>(declarations: &'a [Declaration], argument: &str) -> &'a Declaration {
    declarations
        .iter()
        .find(|item| item.arguments.first().and_then(Value::as_str) == Some(argument))
        .unwrap_or_else(|| panic!("missing declaration for {argument}"))
}

fn config(declarations: &[Declaration], secrets: &[(&str, &str)]) -> Value {
    let file = declaration(declarations, CONFIG);
    let data = &file.content.as_ref().unwrap().data;
    let bytes = match data {
        FileData::Plain { bytes } => {
            assert!(secrets.is_empty());
            bytes.clone()
        }
        FileData::Sensitive { fragments } => {
            let mut bytes = Vec::new();
            let mut names = Vec::new();
            for fragment in fragments {
                match fragment {
                    FileFragment::Literal { bytes: literal } => bytes.extend_from_slice(literal),
                    FileFragment::Secret { item, format, .. } => {
                        assert_eq!(*format, SecretFormat::JsonString);
                        assert_eq!(item.user, None);
                        names.push(item.name.as_str());
                        let (_, value) =
                            secrets.iter().find(|(name, _)| *name == item.name).unwrap();
                        serde_json::to_writer(&mut bytes, value).unwrap();
                    }
                }
            }
            assert_eq!(
                names,
                secrets.iter().map(|(name, _)| *name).collect::<Vec<_>>()
            );
            bytes
        }
    };
    serde_json::from_slice(&bytes).unwrap()
}

fn client_params() -> String {
    format!("{CLIENT_PARAMS}, uuid: {UUID:?}, public_key: {PUBLIC_KEY:?}")
}

fn module(root: &Path, params: &str) -> Vec<Declaration> {
    put(
        root,
        HOST,
        format!("use_module \"network/xray\", {params}\n"),
    );
    let evaluated = evaluate(root, "lab").unwrap();
    assert!(evaluated.inputs.reusable, "{params}");
    evaluated.declarations
}

#[test]
fn server_defaults_include_credentials_dropin_enablement_and_restart() {
    let root = TempDir::new().unwrap();
    for (params, secrets) in [
        (
            SERVER_PARAMS.to_owned(),
            vec![("xray.uuid", UUID), ("xray.private_key", "private-fixture")],
        ),
        (
            format!(r#"role: :server, uuid: {UUID:?}, private_key_secret: "xray.private_key""#),
            vec![("xray.private_key", "private-fixture")],
        ),
    ] {
        let declarations = module(root.path(), &params);
        assert_eq!(declaration(&declarations, "xray-bin").kind, "aur_packages");
        let file = declaration(&declarations, CONFIG);
        assert_eq!(file.kind, "file");
        assert_eq!(file.target_user, None);
        assert_eq!(file.attributes["owner"], "root");
        assert_eq!(file.attributes["group"], "root");
        assert_eq!(file.attributes["mode"], 0o600);
        assert_eq!(
            file.attributes["validate"],
            json!([
                "/bin/sh",
                "-ec",
                r#"exec /usr/bin/xray run -test -format json -c stdin: < "$1""#,
                "sh",
                "%s"
            ])
        );

        let dropin = declarations
            .iter()
            .find(|item| item.kind == "systemd_service")
            .unwrap();
        assert_eq!(dropin.arguments, ["xray.service", "50-dotm-config.conf"]);
        assert_eq!(dropin.target_user, None);
        assert_eq!(dropin.attributes["scope"], "system");
        let FileData::Plain { bytes } = &dropin.content.as_ref().unwrap().data else {
            panic!("expected a plain systemd drop-in");
        };
        let dropin = std::str::from_utf8(bytes).unwrap();
        assert!(dropin.starts_with("[Service]\n"));
        assert!(
            dropin
                .lines()
                .any(|line| line == "LoadCredential=config.json:/etc/xray/config.json")
        );
        assert_eq!(
            dropin
                .lines()
                .find(|line| line.starts_with("ExecStartPre=")),
            Some(
                r#"ExecStartPre=/bin/sh -ec '/usr/bin/xray run -test -config "$1" >/dev/null 2>&1 || { echo "xray configuration test failed (details redacted)" >&2; exit 1; }' sh %d/config.json"#
            ),
        );
        assert_eq!(
            dropin
                .lines()
                .filter(|line| line.starts_with("ExecStart="))
                .collect::<Vec<_>>(),
            [
                "ExecStart=",
                "ExecStart=/usr/bin/xray run -config %d/config.json",
            ],
        );
        let service = declarations
            .iter()
            .find(|item| item.kind == "systemd_unit")
            .unwrap();
        assert_eq!(service.arguments, ["xray.service"]);
        assert_eq!(service.attributes["scope"], "system");
        assert_eq!(service.attributes["enabled"], true);
        assert_eq!(service.attributes["running"], true);
        assert_eq!(service.target_user, None);

        let action = declaration(&declarations, "restart-xray");
        assert_eq!(action.kind, "action");
        assert_eq!(action.target_user, None);
        assert_eq!(action.attributes["watch"], json!([CONFIG, DROPIN]));
        assert_eq!(
            action.attributes["command"],
            json!([
                "/bin/sh",
                "-ec",
                r#"/usr/bin/xray run -test -config /etc/xray/config.json >/dev/null 2>&1 || { echo "xray configuration test failed (details redacted)" >&2; exit 1; }; /usr/bin/systemctl restart xray.service"#
            ])
        );

        let config = config(&declarations, &secrets);
        assert_eq!(config["log"]["loglevel"], "warning");
        let inbound = &config["inbounds"][0];
        assert_eq!(inbound["listen"], "0.0.0.0");
        assert_eq!(inbound["port"], 443);
        assert_eq!(inbound["protocol"], "vless");
        assert_eq!(inbound["settings"]["decryption"], "none");
        assert_eq!(
            inbound["settings"]["clients"],
            json!([{"id": UUID, "flow": "xtls-rprx-vision"}])
        );
        let stream = &inbound["streamSettings"];
        assert_eq!(stream["network"], "tcp");
        assert_eq!(stream["security"], "reality");
        assert_eq!(
            stream["realitySettings"],
            json!({
                "serverNames": ["www.iqiyi.com", "iqiyi.com"],
                "dest": "www.iqiyi.com:443",
                "privateKey": "private-fixture",
                "shortIds": [""]
            })
        );
        assert_eq!(
            inbound["sniffing"],
            json!({"enabled": true, "destOverride": ["http", "tls", "quic"]})
        );
        assert_eq!(config["outbounds"][0]["protocol"], "freedom");
    }
}

#[test]
fn server_accepts_multiple_users_short_ids_and_package_overrides() {
    let root = TempDir::new().unwrap();
    let params = r#"role: :server, port: 10443, uuid_secret: ["xray.uuid", "xray.other"],
      private_key_secret: "xray.private_key", server_name: ["cover.example", "other.example"],
      dest: "[2001:db8::1]:8443", flow: :none, log_level: :info"#;
    let other_uuid = "cfbf884e-75c0-4fad-8d35-1db8edac2f45";
    let secrets = [
        ("xray.uuid", UUID),
        ("xray.other", other_uuid),
        ("xray.private_key", "private-fixture"),
    ];
    let declarations = module(
        root.path(),
        &format!(r#"{params}, short_id: ["ab", "0123456789abcdef"], package: "xray""#),
    );
    assert_eq!(declaration(&declarations, "xray").kind, "aur_packages");
    let rendered = config(&declarations, &secrets);
    assert_eq!(rendered["log"]["loglevel"], "info");
    let inbound = &rendered["inbounds"][0];
    assert_eq!(inbound["port"], 10443);
    assert_eq!(
        inbound["settings"]["clients"],
        json!([{"id": UUID}, {"id": other_uuid}])
    );
    let reality = &inbound["streamSettings"]["realitySettings"];
    assert_eq!(
        reality["serverNames"],
        json!(["cover.example", "other.example"])
    );
    assert_eq!(reality["dest"], "[2001:db8::1]:8443");
    assert_eq!(reality["shortIds"], json!(["ab", "0123456789abcdef"]));

    let declarations = module(
        root.path(),
        &format!(r#"{params}, short_id_secret: ["xray.sid1", "xray.sid2"], package: nil"#),
    );
    assert!(
        declarations
            .iter()
            .all(|entry| !matches!(entry.kind.as_str(), "packages" | "aur_packages"))
    );
    let rendered = config(
        &declarations,
        &[
            secrets.as_slice(),
            &[("xray.sid1", "01"), ("xray.sid2", "0234")],
        ]
        .concat(),
    );
    assert_eq!(
        rendered["inbounds"][0]["streamSettings"]["realitySettings"]["shortIds"],
        json!(["01", "0234"])
    );
}

fn inbound<'a>(config: &'a Value, protocol: &str) -> &'a Value {
    config["inbounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["protocol"] == protocol)
        .unwrap_or_else(|| panic!("missing {protocol} inbound"))
}

#[test]
fn client_defaults_to_loopback_socks_and_http() {
    let root = TempDir::new().unwrap();
    let declarations = module(root.path(), &client_params());
    let config = config(&declarations, &[]);
    assert_eq!(config["inbounds"].as_array().unwrap().len(), 2);
    let socks = inbound(&config, "socks");
    assert_eq!(socks["listen"], "127.0.0.1");
    assert_eq!(socks["port"], 6464);
    assert_eq!(
        socks["settings"],
        json!({"auth": "noauth", "udp": true, "ip": "127.0.0.1"})
    );
    let http = inbound(&config, "http");
    assert_eq!(http["listen"], "127.0.0.1");
    assert_eq!(http["port"], 6465);
    let outbound = &config["outbounds"][0];
    assert_eq!(outbound["protocol"], "vless");
    assert_eq!(
        outbound["settings"]["vnext"],
        json!([{
            "address": "example.com", "port": 443,
            "users": [{"id": UUID, "encryption": "none", "flow": "xtls-rprx-vision"}]
        }])
    );
    let stream = &outbound["streamSettings"];
    assert_eq!(stream["security"], "reality");
    assert_eq!(stream["network"], "tcp");
    assert_eq!(
        stream["realitySettings"],
        json!({
            "serverName": "www.iqiyi.com", "fingerprint": "chrome",
            "publicKey": PUBLIC_KEY, "shortId": ""
        })
    );
}

#[test]
fn client_supports_symbol_flow_values() {
    let root = TempDir::new().unwrap();
    for (flow, expected) in [
        (":xtls_rprx_vision", Some(&json!("xtls-rprx-vision"))),
        (":none", None),
    ] {
        let declarations = module(root.path(), &format!("{}, flow: {flow}", client_params()));
        let config = config(&declarations, &[]);
        let user = &config["outbounds"][0]["settings"]["vnext"][0]["users"][0];
        assert_eq!(user.get("flow"), expected);
    }
}

#[test]
fn ros_merges_shared_client_features_with_gateway_listeners() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/xray-client.rb",
        r#"use_module "network/xray", role: :client, server: "example.com", uuid_secret: "xray.uuid"
use_feature "xray-reality"
"#,
    );
    put(
        root.path(),
        "features/xray-reality.rb",
        format!(
            r#"use_module "network/xray", public_key: {PUBLIC_KEY:?}, server_name: ["cover.example", "other.example"]"#
        ),
    );
    put(
        root.path(),
        "hosts/ros.rb",
        r#"use_feature "xray-client"
use_module "network/xray", listen: "10.0.0.1", tproxy_port: 5200
"#,
    );
    let evaluation = evaluate(root.path(), "ros").unwrap();
    assert!(evaluation.inputs.reusable);
    assert_eq!(
        evaluation
            .declarations
            .iter()
            .filter(|item| item.arguments == [CONFIG])
            .count(),
        1
    );
    let config = config(&evaluation.declarations, &[("xray.uuid", UUID)]);
    assert_eq!(config["inbounds"].as_array().unwrap().len(), 3);
    assert_eq!(inbound(&config, "http")["listen"], "10.0.0.1");
    let socks = inbound(&config, "socks");
    assert_eq!(socks["listen"], "10.0.0.1");
    assert_eq!(socks["settings"]["ip"], "10.0.0.1");
    assert_eq!(socks["settings"]["udp"], true);
    let tproxy = inbound(&config, "dokodemo-door");
    assert_eq!(tproxy["listen"], "0.0.0.0");
    assert_eq!(tproxy["port"], 5200);
    assert_eq!(tproxy["tag"], "all-in");
    assert_eq!(
        tproxy["settings"],
        json!({"network": "tcp,udp", "followRedirect": true})
    );
    assert_eq!(tproxy["streamSettings"]["sockopt"]["tproxy"], "tproxy");
    let outbound = &config["outbounds"][0];
    assert_eq!(outbound["settings"]["vnext"][0]["address"], "example.com");
    assert_eq!(outbound["settings"]["vnext"][0]["users"][0]["id"], UUID);
    assert_eq!(
        outbound["streamSettings"]["realitySettings"]["publicKey"],
        PUBLIC_KEY
    );
    assert_eq!(
        outbound["streamSettings"]["realitySettings"]["serverName"],
        "cover.example"
    );
}

#[test]
fn client_defaults_http_to_6465_only_when_socks_is_enabled() {
    let root = TempDir::new().unwrap();
    for (options, expected) in [
        ("socks_port: 10808", vec![("socks", 10808), ("http", 6465)]),
        ("socks_port: nil, http_port: 8080", vec![("http", 8080)]),
        (
            "socks_port: nil, tproxy_port: 5200",
            vec![("dokodemo-door", 5200)],
        ),
        ("socks_port: 65535", vec![("socks", 65535), ("http", 6465)]),
        ("socks_port: 65535, http_port: nil", vec![("socks", 65535)]),
        (
            "socks_port: 5200, tproxy_port: 5200, tproxy_listen: '127.0.0.2'",
            vec![("socks", 5200), ("http", 6465), ("dokodemo-door", 5200)],
        ),
    ] {
        let declarations = module(root.path(), &format!("{}, {options}", client_params()));
        let config = config(&declarations, &[]);
        assert_eq!(config["inbounds"].as_array().unwrap().len(), expected.len());
        for (protocol, port) in expected {
            assert_eq!(inbound(&config, protocol)["port"], port, "{options}");
        }
    }
}

#[test]
fn server_registers_only_its_resolved_listening_port() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        HOST,
        format!(
            "raise unless port(:xray_server) == 443\nport :app, claim: [6464, 6465]\nuse_module 'network/xray', {SERVER_PARAMS}"
        ),
    );
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert_eq!(
        result
            .ports
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["app", "xray_server"]
    );
    put(root.path(), "ports.rb", "port :xray_server, 8443");
    let declarations = module(root.path(), SERVER_PARAMS);
    let config = config(
        &declarations,
        &[("xray.uuid", UUID), ("xray.private_key", "private-fixture")],
    );
    assert_eq!(inbound(&config, "vless")["port"], 8443);
    rejects(
        root.path(),
        &format!("{SERVER_PARAMS}, port: 443"),
        ":xray_server claim and override conflict",
    );
    put(root.path(), "ports.rb", "port :xray_server, [8443]");
    rejects(root.path(), SERVER_PARAMS, "port must be an integer");
}

#[test]
fn client_claims_only_enabled_inbounds_and_shares_only_disjoint_bindings() {
    let root = TempDir::new().unwrap();
    let client = client_params();
    put(
        root.path(),
        "features/client.rb",
        format!(
            "use_module 'network/xray', {client}, tproxy_port: 6464, tproxy_listen: '127.0.0.2'"
        ),
    );
    put(
        root.path(),
        HOST,
        "use_feature 'client'\nport :remote_number, claim: 443",
    );
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert_eq!(
        result
            .ports
            .iter()
            .map(|p| (p.name.as_str(), p.shared))
            .collect::<Vec<_>>(),
        [
            ("remote_number", false),
            ("xray_http", false),
            ("xray_socks", true),
            ("xray_tproxy", true)
        ]
    );
    assert!(result.ports.iter().all(|p| p.claims.len() == 1));
    put(
        root.path(),
        HOST,
        "use_feature 'client'\nport :other, claim: 6464",
    );
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("port 6464 conflict")
    );

    put(
        root.path(),
        "ports.rb",
        "ports xray_http: 10801, xray_socks: 10800\n",
    );
    let cfg = config(&module(root.path(), &client), &[]);
    assert_eq!(inbound(&cfg, "socks")["port"], 10800);
    assert_eq!(inbound(&cfg, "http")["port"], 10801);
    assert_eq!(cfg["outbounds"][0]["settings"]["vnext"][0]["port"], 443);
    for (option, name) in [("socks_port", "xray_socks"), ("http_port", "xray_http")] {
        rejects(
            root.path(),
            &format!("{client}, {option}: 8080"),
            &format!("{name} claim and override conflict"),
        );
    }
    put(
        root.path(),
        HOST,
        format!("use_module 'network/xray', {client}, socks_port: nil, tproxy_port: 5200"),
    );
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert_eq!(
        result
            .ports
            .iter()
            .filter(|p| !p.claims.is_empty())
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["xray_tproxy"]
    );
}

fn rejects(root: &Path, params: &str, expected: &str) {
    put(root, HOST, format!("use_module 'network/xray', {params}\n"));
    let Err(error) = evaluate(root, "lab") else {
        panic!("{params}: expected evaluation to fail with {expected}");
    };
    assert_eq!(error.exit_code(), 2, "{error}");
    assert!(error.to_string().contains(expected), "{params}: {error}");
}

#[test]
fn xray_renders_symbol_sniffing_and_tproxy_network() {
    let root = TempDir::new().unwrap();
    for (sniffing, expected_sniffing, network, expected_network) in [
        (
            ":tls",
            json!({"enabled": true, "destOverride": ["tls"]}),
            ":tcp",
            "tcp",
        ),
        (
            "[:quic, :http, :fakedns, :quic]",
            json!({"enabled": true, "destOverride": ["quic", "http", "fakedns"]}),
            ":udp",
            "udp",
        ),
        ("false", json!({"enabled": false}), ":tcp_udp", "tcp,udp"),
    ] {
        let declarations = module(
            root.path(),
            &format!(
                "{}, log_level: :warning, sniffing: {sniffing}, tproxy_port: 5200, tproxy_network: {network}",
                client_params()
            ),
        );
        let rendered = config(&declarations, &[]);
        let tproxy = inbound(&rendered, "dokodemo-door");
        assert_eq!(rendered["log"]["loglevel"], "warning");
        assert_eq!(tproxy["sniffing"], expected_sniffing);
        assert_eq!(tproxy["settings"]["network"], expected_network);
    }
}

#[test]
fn xray_merges_extra_config_and_cancels_inherited_keys() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let client = client_params();
    let routing = json!({"rules": [{"type": "field", "outboundTag": "proxy"}]});
    let dns = json!({"servers": ["1.1.1.1"]});
    let declarations = module(
        root,
        &format!(
            r#"{client}, extra_config: {{
          routing: {{rules: [{{type: "field", outboundTag: "proxy"}}]}},
          dns: {{servers: ["1.1.1.1"]}}, log: {{access: "none"}}
        }}"#
        ),
    );
    let rendered = config(&declarations, &[]);
    assert_eq!(rendered["routing"], routing);
    assert_eq!(rendered["dns"], dns);
    assert_eq!(
        rendered["log"],
        json!({"loglevel": "warning", "access": "none"})
    );

    put(
        root,
        "features/routing.rb",
        format!(
            r#"use_module "network/xray", {client},
          extra_config: {{routing: {{rules: [{{type: "field", outboundTag: "proxy"}}]}}, log: {{access: "none"}}}}"#
        ),
    );
    put(
        root,
        "features/dns.rb",
        r#"use_module "network/xray", extra_config: {dns: {servers: ["1.1.1.1"]}}"#,
    );
    let features = "use_feature 'routing'\nuse_feature 'dns'\n";
    put(root, HOST, features);
    let evaluated = evaluate(root, "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    assert_eq!(config(&evaluated.declarations, &[]), rendered);

    put(
        root,
        HOST,
        format!("{features}use_module 'network/xray', extra_config: {{dns: nil}}"),
    );
    let evaluated = evaluate(root, "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    let rendered = config(&evaluated.declarations, &[]);
    assert_eq!(rendered["routing"], routing);
    assert!(rendered.get("dns").is_none());
    assert_eq!(
        rendered["log"],
        json!({"loglevel": "warning", "access": "none"})
    );
}

#[test]
fn xray_rejects_invalid_extra_config_and_legacy_string_enums() {
    let root = TempDir::new().unwrap();
    let client = client_params();
    for (options, expected) in [
        (
            "extra_config: {inbounds: []}",
            "extra_config cannot override managed top-level keys: inbounds",
        ),
        (
            "extra_config: {'outbounds' => []}",
            "extra_config cannot override managed top-level keys: outbounds",
        ),
        (
            "extra_config: {'Inbounds' => []}",
            "extra_config cannot override managed top-level keys: inbounds",
        ),
        (
            "extra_config: {'OUTBOUNDS' => []}",
            "extra_config cannot override managed top-level keys: outbounds",
        ),
        (
            "extra_config: {'inboundſ' => []}",
            "extra_config cannot override managed top-level keys: inbounds",
        ),
        (
            "extra_config: {'Log' => {}}",
            "extra_config log must use lowercase",
        ),
        (
            "extra_config: {'dns' => {}, 'DNS' => {}}",
            "extra_config has duplicate top-level keys",
        ),
        ("extra_config: {log: []}", "extra_config log must be a Hash"),
        (
            "extra_config: {dns: {servers: [:invalid]}}",
            "extra_config requires JSON-compatible values",
        ),
        ("log_level: 'warning'", "parameter :log_level"),
        ("flow: 'xtls-rprx-vision'", "parameter :flow"),
        ("flow: ''", "parameter :flow"),
        ("sniffing: 'http'", "sniffing entry 1 must be one of"),
        (
            "sniffing: ['tls', 'quic']",
            "sniffing entry 1 must be one of",
        ),
        ("sniffing: []", "sniffing must not be empty"),
        ("tproxy_port: 5200, tproxy_network: 'tcp'", "tproxy_network"),
        ("tproxy_port: 5200, tproxy_network: 'udp'", "tproxy_network"),
        (
            "tproxy_port: 5200, tproxy_network: 'tcp,udp'",
            "tproxy_network",
        ),
    ] {
        rejects(root.path(), &format!("{client}, {options}"), expected);
    }
}

#[test]
fn client_rejects_invalid_inbound_combinations() {
    let root = TempDir::new().unwrap();
    let client = client_params();
    for (options, expected) in [
        (
            "socks_port: nil, http_port: nil, tproxy_port: nil",
            "requires at least one enabled inbound",
        ),
        (
            "socks_port: 8080, http_port: 8080",
            "port conflict on port 8080",
        ),
        ("tproxy_port: 6464", "port conflict on port 6464"),
        (
            "socks_port: nil, http_port: 8080, socks_udp: false",
            "socks_udp requires socks_port",
        ),
        (
            "socks_port: nil, http_port: 8080, socks_udp_ip: '127.0.0.1'",
            "socks_udp_ip requires socks_port",
        ),
        (
            "socks_udp: false, socks_udp_ip: '127.0.0.1'",
            "socks_udp_ip requires socks_udp: true",
        ),
        (
            "socks_udp_ip: 'example.com'",
            "socks_udp_ip must be a literal IPv4 or IPv6 address",
        ),
        ("socks_port: 0", "socks_port must be an integer in 1..65535"),
        (
            "http_port: 65536",
            "http_port must be an integer in 1..65535",
        ),
        (
            "tproxy_port: '5200'",
            "tproxy_port must be an integer in 1..65535",
        ),
    ] {
        rejects(root.path(), &format!("{client}, {options}"), expected);
    }
}

#[test]
fn client_rejects_same_port_on_ipv4_mapped_addresses() {
    let root = TempDir::new().unwrap();
    let client = client_params();
    for bindings in [
        "tproxy_listen: '::ffff:127.0.0.1'",
        "listen: '::ffff:127.0.0.1', tproxy_listen: '127.0.0.1'",
        "listen: '0.0.0.0', tproxy_listen: '::ffff:0.0.0.0'",
        "listen: '::ffff:0.0.0.0', tproxy_listen: '127.0.0.1'",
        "listen: '0.0.0.0', tproxy_listen: '::1'",
        "listen: '::ffff:0.0.0.0', tproxy_listen: '::1'",
    ] {
        rejects(
            root.path(),
            &format!("{client}, socks_port: 5200, tproxy_port: 5200, {bindings}"),
            "port conflict on port 5200",
        );
    }
}

#[test]
fn xray_rejects_ipv6_zone_identifiers_in_all_literal_ip_parameters() {
    let root = TempDir::new().unwrap();
    let client = client_params();
    for (base, options, label) in [
        (client.as_str(), "listen: 'fe80::1%eth0'", "listen"),
        (&client, "socks_udp_ip: 'fe80::1%eth0'", "socks_udp_ip"),
        (
            &client,
            "tproxy_port: 5200, tproxy_listen: 'fe80::1%eth0'",
            "tproxy_listen",
        ),
        (SERVER_PARAMS, "dest: '[fe80::1%eth0]:443'", "dest address"),
    ] {
        rejects(
            root.path(),
            &format!("{base}, {options}"),
            &format!("{label} must be a literal IPv4 or IPv6 address"),
        );
    }
    for invalid_server in ["fe80::1%eth0", "[fe80::1%eth0]", "[::1]"] {
        rejects(
            root.path(),
            &format!(
                "role: :client, server: {invalid_server:?}, uuid: {UUID:?}, public_key: {PUBLIC_KEY:?}"
            ),
            "server must be a literal IPv4 or IPv6 address",
        );
    }
}

#[test]
fn client_requires_canonical_unpadded_base64url_for_32_byte_reality_keys() {
    let root = TempDir::new().unwrap();
    for invalid in [
        "A".repeat(32),
        format!("{PUBLIC_KEY}="),
        format!("{}Z", &PUBLIC_KEY[..42]),
    ] {
        rejects(
            root.path(),
            &format!("{CLIENT_PARAMS}, uuid: {UUID:?}, public_key: {invalid:?}"),
            "must be a valid Reality public key",
        );
    }
    let declarations = module(root.path(), &client_params());
    assert_eq!(
        config(&declarations, &[])["outbounds"][0]["streamSettings"]["realitySettings"]["publicKey"],
        PUBLIC_KEY
    );
}

#[test]
fn xray_rejects_cross_role_and_invalid_reality_parameters() {
    let root = TempDir::new().unwrap();
    let client = client_params();
    for (base, options, expected) in [
        (
            "",
            "private_key_secret: 'xray.private_key'",
            "missing required parameter :role",
        ),
        ("role: :relay", "", "parameter :role must be one of"),
        (
            SERVER_PARAMS,
            "profile: :other",
            "parameter :profile must be one of [:vless_reality]",
        ),
        (
            SERVER_PARAMS,
            "socks_port: 1080",
            "socks_port is only valid for role: :client",
        ),
        (
            SERVER_PARAMS,
            "socks_port: nil",
            "socks_port is only valid for role: :client",
        ),
        (
            SERVER_PARAMS,
            "server: 'example.com'",
            "server is only valid for role: :client",
        ),
        (
            &client,
            "private_key_secret: 'xray.private_key'",
            "private_key_secret is only valid for role: :server",
        ),
        (
            &client,
            "dest: 'example.com:443'",
            "dest is only valid for role: :server",
        ),
        (
            SERVER_PARAMS,
            &format!("uuid: {UUID:?}"),
            "specify only one of uuid and uuid_secret",
        ),
        (
            SERVER_PARAMS,
            "short_id: 'ab', short_id_secret: 'xray.sid'",
            "specify only one of short_id and short_id_secret",
        ),
        (
            &client,
            "public_key_secret: 'xray.public_key'",
            "specify only one of public_key and public_key_secret",
        ),
        (
            r#"role: :server, private_key_secret: "xray.private_key""#,
            "uuid: 'broken-uuid'",
            "must be a valid UUID",
        ),
        (
            SERVER_PARAMS,
            "short_id: 'abc'",
            "must be an even-length hexadecimal string",
        ),
        (
            SERVER_PARAMS,
            "short_id: 'zz'",
            "must be an even-length hexadecimal string",
        ),
        (
            CLIENT_PARAMS,
            &format!("uuid: {UUID:?}, public_key: 'bad/key'"),
            "must be a valid Reality public key",
        ),
        (
            &client,
            "listen: '127.0.0.1/24'",
            "listen must be a literal IPv4 or IPv6 address",
        ),
        (
            SERVER_PARAMS,
            "dest: 'example.com'",
            "dest must be in host:port format",
        ),
        (
            SERVER_PARAMS,
            "dest: 'example.com:65536'",
            "dest port must be an integer in 1..65535",
        ),
        (
            SERVER_PARAMS,
            "package: 'unexpected'",
            "parameter :package must be",
        ),
        (
            SERVER_PARAMS,
            "log_level: 'verbose'",
            "parameter :log_level must be one of",
        ),
        (
            SERVER_PARAMS,
            "sniffing: [:http, :dns]",
            "sniffing entry 2 must be",
        ),
        (
            SERVER_PARAMS,
            "port: 0",
            "port must be an integer in 1..65535",
        ),
    ] {
        let params = [base, options]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        rejects(root.path(), &params, expected);
    }
}

fn dotm(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .args(args);
    command
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn build_bundle(root: &Path) -> BundleInfo {
    let output = success(dotm(root, &["build", "--host", "lab"]).output().unwrap());
    serde_json::from_slice(&output).unwrap()
}

fn set_secret(root: &Path, name: &str, value: &[u8]) {
    let mut child = dotm(root, &["secret", "set", "--host", "lab", "--system", name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(value).unwrap();
    success(child.wait_with_output().unwrap());
}

fn age_workspace(root: &Path) {
    let identity = root.join("host.key");
    let public = dotm::secrets::init(&identity).unwrap();
    put(root, "hosts/lab/keys/host.pub", public);
    put(root, HOST, "age_key\n");
    put(
        root,
        "machine.toml",
        format!("host_age_identity = {identity:?}\n"),
    );
}

fn target_state(root: &Path) -> StatePaths {
    let state = StatePaths {
        database: root.join("state.db"),
        apply_lock: root.join("apply.lock"),
    };
    fs::write(&state.database, []).unwrap();
    fs::write(&state.apply_lock, []).unwrap();
    state
}

#[test]
fn failed_xray_test_does_not_leak_decrypted_key_in_apply_or_sqlite() {
    const MARKER: &str = "private-key-fixture-xray-78fbcc6d";
    let root = TempDir::new().unwrap();
    let root = root.path();
    let declarations = module(root, SERVER_PARAMS);
    let command = declaration(&declarations, "restart-xray").attributes["command"]
        .as_array()
        .unwrap();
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

    age_workspace(root);
    let file_and_action = format!(
        r#"file {target:?}, content: concat('{{"privateKey":', secret("xray.private_key", scope: :system, format: :json_string), "}}"), mode: 0o600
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
    put(root, HOST, format!("age_key\n{body}"));
    set_secret(root, "xray.private_key", MARKER.as_bytes());
    let info = build_bundle(root);
    let bundle = read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap();
    let state = target_state(root);
    let prepared = dotm::apply::prepare(&bundle, &state, &root.join("machine.toml")).unwrap();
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
    age_workspace(root);
    let target = root.join("applied.json");
    let quoted = "private-quotes-\"back\\slash\"\nembedded";
    let quoted_with_newlines = format!("{quoted}\r\n\n");
    let credentials: &[(&str, &[u8], &str)] = &[
        ("uuid", b"private-uuid-lf\n", "private-uuid-lf"),
        ("key", b"private-key-crlf\r\n", "private-key-crlf"),
        ("quoted", quoted_with_newlines.as_bytes(), quoted),
    ];
    for (name, bytes, _) in credentials {
        set_secret(root, name, bytes);
    }
    put(
        root,
        HOST,
        format!(
            r#"age_key
file {target:?}, content: template("config.erb"), mode: 0o600
"#
        ),
    );
    put(
        root,
        "hosts/lab/config.erb",
        r#"{
  "uuid": <%= secret("uuid", format: :json_string) %>,
  "key": <%= secret("key", format: :json_string) %>,
  "quoted": <%= secret("quoted", scope: :system, format: :json_string) %>
}
"#,
    );
    let info = build_bundle(root);
    let bundle = read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(bundle.manifest.required_capabilities, ["secret_format"]);
    for blob in bundle.blobs.values() {
        for (_, _, plaintext) in credentials {
            assert!(
                !blob
                    .windows(plaintext.len())
                    .any(|bytes| bytes == plaintext.as_bytes())
            );
        }
    }

    let state = target_state(root);
    let machine = root.join("machine.toml");
    let prepared = dotm::apply::prepare(&bundle, &state, &machine).unwrap();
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
    age_workspace(root);
    let target = root.join("invalid.json");
    put(
        root,
        HOST,
        format!(
            r#"age_key
file {target:?}, content: secret("bad", format: :json_string)
"#
        ),
    );
    set_secret(root, "bad", b"private-invalid-marker-\xff\r\n");
    let info = build_bundle(root);
    let bundle = read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap();
    let state = target_state(root);
    let prepared = dotm::apply::prepare(&bundle, &state, &root.join("machine.toml")).unwrap();
    assert_eq!(prepared.exit_code(), 3);
    let outcome = prepared.execute();
    assert_eq!(outcome.exit_code, 3);
    let [issue] = outcome.plan.incomplete_reasons.as_slice() else {
        panic!("expected one incomplete reason: {:?}", outcome.plan);
    };
    assert_eq!(issue.path.as_deref(), Some(target.as_path()));
    assert_eq!(
        issue.message,
        r#"age item "bad" for the host is not valid UTF-8 for json_string format"#
    );
    assert!(!format!("{outcome:?}").contains("private-invalid-marker-"));
    assert!(!target.exists());
    assert_eq!(state.read_binding().unwrap(), None);
}

#[test]
fn verified_reader_rejects_forged_json_string_bundle_without_capability() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    age_workspace(root);
    put(
        root,
        HOST,
        r#"age_key
file "/tmp/xray-json-string", content: secret("token", format: :json_string)
"#,
    );
    set_secret(root, "token", b"private-capability-marker");
    let info = build_bundle(root);
    let mut bundle = read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap();
    assert_eq!(bundle.manifest.required_capabilities, ["secret_format"]);
    bundle.manifest.required_capabilities.clear();
    for version in [2, 1] {
        bundle.manifest.format_version = version;
        let manifest = serde_json::to_vec(&bundle.manifest).unwrap();
        let compressor = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
        let mut archive = tar::Builder::new(compressor);
        for (name, bytes) in std::iter::once(("manifest.json".to_owned(), manifest.as_slice()))
            .chain(
                bundle
                    .blobs
                    .iter()
                    .map(|(digest, bytes)| (format!("blobs/{digest}"), bytes.as_slice())),
            )
        {
            let mut header = tar::Header::new_ustar();
            header.set_size(bytes.len() as u64);
            archive.append_data(&mut header, name, bytes).unwrap();
        }
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let error = read_verified(&bytes, &digest).unwrap_err();
        assert_eq!(error.exit_code(), 4);
        assert!(
            error
                .to_string()
                .contains("inconsistent manifest capabilities"),
            "{error}"
        );
        assert!(!error.to_string().contains("private-capability-marker"));
    }
}

#[test]
fn default_and_explicit_raw_secrets_keep_v1_manifest_and_original_bytes() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    age_workspace(root);
    let implicit = root.join("implicit");
    let explicit = root.join("explicit");
    put(
        root,
        HOST,
        format!(
            r#"age_key
file {implicit:?}, content: secret("raw"), mode: 0o600
file {explicit:?}, content: secret("raw", format: :raw), mode: 0o600
"#
        ),
    );
    let original = b"private-raw-\"back\\slash\"\x00\xff\r\n";
    set_secret(root, "raw", original);
    let info = build_bundle(root);
    let bundle = read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 1);
    assert!(bundle.manifest.required_capabilities.is_empty());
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
    let state = target_state(root);
    let outcome = dotm::apply::prepare(&bundle, &state, &root.join("machine.toml"))
        .unwrap()
        .execute();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.plan);
    assert_eq!(fs::read(implicit).unwrap(), original);
    assert_eq!(fs::read(explicit).unwrap(), original);
}

#[test]
fn secret_import_refuses_to_overwrite_a_single_json_string_fragment() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    age_workspace(root);
    let target = root.join("incoming");
    let declaration = format!(
        r#"age_key
file {target:?}, content: secret("token", format: :json_string), mode: 0o600
"#
    );
    put(root, HOST, &declaration);
    set_secret(root, "token", b"private-original");
    put(root, "incoming", "private-import");
    let sealed = root.join("hosts/lab/secrets/host/token.age");
    let metadata = root.join("hosts/lab/secrets/metadata.json");
    let before = fs::read(&sealed).unwrap();
    let before_metadata = fs::read(&metadata).unwrap();
    let output = dotm(
        root,
        &[
            "import",
            target.to_str().unwrap(),
            HOST,
            "--secret",
            "token",
        ],
    )
    .output()
    .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "{stderr}");
    assert!(
        stderr.contains("secret import conflicts with an existing declaration"),
        "{stderr}"
    );
    assert!(!stderr.contains("private-import"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private-import"));
    assert_eq!(fs::read_to_string(root.join(HOST)).unwrap(), declaration);
    assert_eq!(fs::read(sealed).unwrap(), before);
    assert_eq!(fs::read(metadata).unwrap(), before_metadata);
}
