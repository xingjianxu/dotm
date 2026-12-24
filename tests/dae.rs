#[path = "support/workspace.rs"]
mod workspace;

use workspace::put;

#[path = "support/build_report.rs"]
mod build_report;

#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

use dotm::build::{
    Declaration, Evaluation, FileData, FileFragment, PortStatus, PortValue, SecretFormat, evaluate,
};
use dotm::bundle::{BlobData, BlobFragment, read_verified};
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";
const MODULE: &str = "use_module 'network/dae'";
const CONFIG: &str = "/etc/dae/config.dae";
const NODE: &str = "node_secrets: '@/secrets/dae.node.age'";
const SUBSCRIPTION: &str = "subscription_secrets: '@/secrets/dae.subscription.age'";
const ASSETS: &str = "/etc/dae/assets";
const DROPIN: &str = "/etc/systemd/system/dae.service.d/50-dotm-config.conf";
const LOYALSOLDIER_DATA: &str = "/var/lib/loyalsoldier-v2ray-rules-dat";
const GEO_UPDATER: &str = "/usr/local/lib/dotm/dae-geo-update.py";
const GEO_UPDATE_SERVICE: &str = "loyalsoldier-v2ray-rules-dat-update.service";
const GEO_UPDATE_TIMER: &str = "loyalsoldier-v2ray-rules-dat-update.timer";
// Single-category V2Ray protobuf data for TEST, with 198.51.100.35/32 and test.invalid.
const GEOIP: &[u8] = b"\x0a\x10\x0a\x04TEST\x12\x08\x0a\x04\xc6\x33\x64\x23\x10\x20";
const GEOSITE: &[u8] = b"\x0a\x18\x0a\x04TEST\x12\x10\x08\x02\x12\x0ctest.invalid";

fn module(root: &Path, options: &str) -> Evaluation {
    put(root, HOST, format!("{MODULE}, {options}\n"));
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    result
}

fn declaration<'a, T>(
    declarations: &'a [Declaration<T>],
    kind: &str,
    name: &str,
) -> &'a Declaration<T> {
    let mut matching = declarations.iter().filter(|entry| {
        entry.kind == kind && entry.arguments.first().and_then(|value| value.as_str()) == Some(name)
    });
    let entry = matching
        .next()
        .unwrap_or_else(|| panic!("missing {kind} {name}"));
    assert!(
        matching.next().is_none(),
        "multiple declarations for {kind} {name}"
    );
    entry
}

fn config(declarations: &[Declaration]) -> (String, Vec<&str>) {
    let file = declaration(declarations, "file", CONFIG);
    let FileData::Sensitive { fragments } = &file.content.as_ref().unwrap().data else {
        panic!("expected sensitive dae configuration");
    };
    let mut contents = Vec::new();
    let mut secrets = Vec::new();
    for fragment in fragments {
        match fragment {
            FileFragment::Literal { bytes } => contents.extend_from_slice(bytes),
            FileFragment::Secret { item, format, .. } => {
                assert_eq!(*format, SecretFormat::JsonString);
                secrets.push(item.name.as_str());
                serde_json::to_writer(&mut contents, &item.name).unwrap();
            }
        }
    }
    (String::from_utf8(contents).unwrap(), secrets)
}

const DEFAULT_TRAFFIC_RULES: &str = r#"routing {
    pname(NetworkManager, ssh, sshd, sshd-session, sshd-auth) -> direct
    l4proto(tcp) && sport(22) -> direct
    l4proto(tcp) && dport(22) -> direct
    dip(0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, 172.16.0.0/12, 192.168.0.0/16, 224.0.0.0/4, 255.255.255.255/32) -> direct
    dip('::1/128', 'fc00::/7', 'fe80::/10', 'ff00::/8') -> direct
"#;

fn traffic_routing(text: &str) -> &str {
    let start = text.find("\nrouting {\n").unwrap() + 1;
    let end = text[start..].find("\n}").unwrap() + 2;
    &text[start..start + end]
}

fn has_line(text: &str, expected: &str) {
    assert!(
        text.lines().any(|line| line.trim() == expected),
        "missing {expected:?} in {text}"
    );
}

fn plain_text(declaration: &Declaration) -> &str {
    let FileData::Plain { bytes } = &declaration.content.as_ref().unwrap().data else {
        panic!("expected a plain file");
    };
    std::str::from_utf8(bytes).unwrap()
}

fn assert_geo_update_unused(declarations: &[Declaration]) {
    assert!(
        !declarations.iter().any(|entry| {
            (entry.kind == "file" && entry.arguments[0] == GEO_UPDATER)
                || (entry.kind == "systemd_service"
                    && (entry.arguments[0] == "dae.service"
                        || entry.arguments[0] == GEO_UPDATE_SERVICE))
                || (entry.kind == "systemd_unit_file" && entry.arguments[0] == GEO_UPDATE_TIMER)
        }),
        "unexpected drop-in or geo updater declarations: {declarations:?}"
    );
    let timer = declaration(declarations, "systemd_unit", GEO_UPDATE_TIMER);
    assert_eq!(timer.attributes["enabled"], false);
    assert_eq!(timer.attributes["running"], false);
}

#[test]
fn dns_listener_is_rendered_for_each_protocol_and_registers_its_port() {
    let workspace = TempDir::new().unwrap();
    for (protocol, bind) in [
        ("tcp", "tcp://10.0.0.1:1053"),
        ("udp", "udp://10.0.0.1:1053"),
        ("tcp_udp", "tcp+udp://10.0.0.1:1053"),
    ] {
        let result = module(
            workspace.path(),
            &format!(
                "{NODE}, dns: {{bind: {{address: '10.0.0.1', port: 1053, protocol: :{protocol}}}}}"
            ),
        );
        let (text, _) = config(&result.declarations);
        assert!(text.contains(bind), "{text}");
        let listener = result.ports.iter().find(|port| port.name == "dae_dns");
        assert_eq!(listener.unwrap().value, PortValue::Single { port: 1053 });
    }
    put(
        workspace.path(),
        HOST,
        format!(
            "port :other, claim: 1053\n{MODULE}, {NODE}, dns: {{bind: {{address: '10.0.0.1', port: 1053, protocol: :tcp_udp}}}}"
        ),
    );
    let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains("dae_dns") && error.contains("1053"),
        "{error}"
    );
}

#[test]
fn native_dns_does_not_declare_dropin_or_the_removed_health_check() {
    let workspace = TempDir::new().unwrap();
    for address in ["10.0.0.1", "127.0.0.1", "::1"] {
        let result = module(
            workspace.path(),
            &format!(
                r#"{NODE},
  dns: {{
    bind: {{address: '{address}', port: 1053, protocol: :tcp_udp}},
    upstreams: {{primary: 'udp://127.0.0.1:53'}},
    request: {{fallback: :primary}}
  }}
"#,
            ),
        );
        let (text, _) = config(&result.declarations);
        has_line(&text, "primary: 'udp://127.0.0.1:53'");
        has_line(&text, "fallback: primary");
        assert!(
            !result
                .declarations
                .iter()
                .any(|entry| entry.kind == "systemd_service")
        );
        let unit = declaration(&result.declarations, "systemd_unit", "dae.service");
        assert_eq!(unit.attributes["try_restart_on"], json!([CONFIG]));
        assert!(!text.contains("dotm-dae-"));
        assert!(!result.declarations.iter().any(|entry| {
            entry.arguments.iter().any(|argument| {
                argument
                    .as_str()
                    .is_some_and(|name| name.contains("dns-health"))
            })
        }));
    }

    put(
        workspace.path(),
        HOST,
        format!("{MODULE}, {NODE}, dns_health_check: nil\n"),
    );
    let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains("unknown module parameter") && error.contains("dns_health_check"),
        "{error}"
    );
}

#[test]
fn defaults_register_the_port_and_declare_the_sensitive_system_service() {
    let workspace = TempDir::new().unwrap();
    let result = module(workspace.path(), NODE);
    let [port] = result.ports.as_slice() else {
        panic!("expected only the dae port: {:?}", result.ports);
    };
    assert_eq!(port.name, "dae");
    assert_eq!(port.value, PortValue::Single { port: 12345 });
    assert_eq!(port.status, PortStatus::Active);

    let declarations = &result.declarations;
    let mut packages = declarations
        .iter()
        .filter(|entry| entry.kind == "packages")
        .flat_map(|entry| {
            assert!(entry.target_user.is_none());
            entry.arguments.iter().map(|value| value.as_str().unwrap())
        })
        .collect::<Vec<_>>();
    packages.sort_unstable();
    assert_eq!(packages, ["dae", "python"]);
    let file = declaration(declarations, "file", CONFIG);
    assert!(file.target_user.is_none());
    assert_eq!(
        file.attributes["package_config"],
        serde_json::json!({"package": "dae", "service": "dae.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!file.attributes.contains_key(attribute), "{attribute}");
    }
    let validator = file.attributes["validate"].as_array().unwrap();
    let [python, isolated, no_bytecode, command, script, staged] = validator.as_slice() else {
        panic!("expected a Python validator with one staged argument: {validator:?}");
    };
    assert_eq!(python, "/usr/bin/python");
    assert_eq!(isolated, "-I");
    assert_eq!(no_bytecode, "-B");
    assert_eq!(command, "-c");
    assert_eq!(staged, "%s");
    let script = script.as_str().unwrap();
    for part in [
        "\"/usr/bin/dae\"",
        "\"validate\"",
        "\"-c\"",
        "stdout=subprocess.DEVNULL",
        "stderr=subprocess.DEVNULL",
    ] {
        assert!(
            script.contains(part),
            "missing {part:?} from the staged validator"
        );
    }

    let (text, secrets) = config(declarations);
    assert_eq!(secrets, ["secrets/dae.node.age"]);
    assert!(text.starts_with("# Managed by dotm (builtin/network/dae)\n"));
    for line in [
        "tproxy_port: 12345",
        "tproxy_port_protect: true",
        "wan_interface: auto",
        "auto_config_kernel_parameter: false",
        "disable_waiting_network: true",
        "log_level: warn",
        "policy: min_moving_avg",
        "fallback: proxy",
    ] {
        has_line(&text, line);
    }
    assert_eq!(
        traffic_routing(&text),
        format!("{DEFAULT_TRAFFIC_RULES}    fallback: proxy\n}}")
    );
    assert!(!text.contains("lan_interface:"));
    assert!(!text.contains("allow_insecure: true"));
    assert!(!text.contains("dns {"));
    assert!(
        !declarations.iter().any(|entry| {
            entry.arguments.first().and_then(|value| value.as_str()) == Some(ASSETS)
        })
    );

    assert_geo_update_unused(declarations);
    let unit = declaration(declarations, "systemd_unit", "dae.service");
    assert_eq!(unit.attributes["scope"], "system");
    assert_eq!(unit.attributes["enabled"], true);
    assert_eq!(unit.attributes["running"], true);
    assert_eq!(unit.attributes["try_restart_on"], json!([CONFIG]));
    assert!(!declarations.iter().any(|d| d.kind == "action"));
}

#[test]
fn renders_canonical_domain_rules_after_direct_management_and_local_traffic() {
    let workspace = TempDir::new().unwrap();
    let first = module(
        workspace.path(),
        &format!(
            "{NODE}, direct: {{ domains: ['Zebra.example', 'Alpha.Example', 'alpha.example'] }}, proxy: {{ domains: 'Proxy.EXAMPLE' }}, fallback: :direct"
        ),
    );
    let second = module(
        workspace.path(),
        &format!(
            "fallback: :direct, proxy: {{ domains: ['proxy.example'] }}, direct: {{ domains: ['alpha.example', 'zebra.example'] }}, {NODE}"
        ),
    );
    let (text, secrets) = config(&first.declarations);
    let (other, other_secrets) = config(&second.declarations);
    assert_eq!(text, other);
    assert_eq!(secrets, other_secrets);

    assert_eq!(
        traffic_routing(&text),
        format!(
            "{DEFAULT_TRAFFIC_RULES}{}",
            r#"    domain(suffix: 'alpha.example', suffix: 'zebra.example') -> direct
    domain(suffix: 'proxy.example') -> proxy
    fallback: direct
}"#
        )
    );
    assert_geo_update_unused(&first.declarations);
}

#[test]
fn structured_routes_are_normalized_and_ordered_after_native_rules() {
    let workspace = TempDir::new().unwrap();
    let first = module(
        workspace.path(),
        &format!(
            r#"{NODE},
                proxy: {{
                    geoip: 'Telegram',
                    geosite: ['Google', 'GITHUB', 'google'],
                    domains: 'Service.Example'
                }},
                direct: {{
                    geoip: ['Private', 'CN', 'cn'],
                    domains: ['OFFICE.Example', 'Example', 'office.example'],
                    geosite: 'GeoLocation-!CN'
                }},
                routing_rules: ["domain(suffix: 'service.example') -> must_direct", 'pname(sshd) -> direct']"#
        ),
    );
    let reordered = module(
        workspace.path(),
        &format!(
            r#"{NODE},
                routing_rules: ["domain(suffix: 'service.example') -> must_direct", 'pname(sshd) -> direct'],
                direct: {{
                    'geosite' => ['geolocation-!cn'],
                    'domains' => ['example', 'office.example'],
                    'geoip' => ['cn', 'private']
                }},
                proxy: {{ domains: ['service.example'], geosite: ['github', 'google'], geoip: ['telegram'] }}"#
        ),
    );
    let (text, secrets) = config(&first.declarations);
    assert_eq!(config(&reordered.declarations), (text.clone(), secrets));
    assert_eq!(
        traffic_routing(&text),
        r#"routing {
    domain(suffix: 'service.example') -> must_direct
    pname(sshd) -> direct
    domain(suffix: 'example', suffix: 'office.example') -> direct
    domain(suffix: 'service.example') -> proxy
    domain(geosite:geolocation-!cn) -> direct
    domain(geosite:github) -> proxy
    domain(geosite:google) -> proxy
    dip(geoip:cn) -> direct
    dip(geoip:private) -> direct
    dip(geoip:telegram) -> proxy
    fallback: proxy
}"#
    );
    has_line(&text, "# Geo data source: Loyalsoldier");
}

#[test]
fn structured_cidrs_emit_dip_rules_and_reject_invalid_or_overlapping_values() {
    let workspace = TempDir::new().unwrap();
    let eval = module(
        workspace.path(),
        &format!(
            "{NODE}, direct: {{ cidrs: ['10.144.144.0/24', 'fd00::/64', '10.144.144.0/24'] }}, proxy: {{ cidrs: ['198.51.100.0/24'] }}"
        ),
    );
    let (text, _) = config(&eval.declarations);
    // Default private/SSH preset stays intact.
    has_line(&text, "l4proto(tcp) && dport(22) -> direct");
    has_line(&text, "dip(10.144.144.0/24, 'fd00::/64') -> direct");
    has_line(&text, "dip(198.51.100.0/24) -> proxy");

    for (opts, expected) in [
        ("direct: { cidrs: ['192.168.1.1/24'] }", "network address"),
        ("direct: { cidrs: ['not-a-cidr'] }", "CIDR"),
        (
            "direct: { cidrs: '10.0.0.0/8' }, proxy: { cidrs: '10.0.0.0/8' }",
            "overlap",
        ),
    ] {
        put(
            workspace.path(),
            HOST,
            format!("{MODULE}, {NODE}, {opts}\n"),
        );
        let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{opts}: {error}");
    }
}

#[test]
fn structured_child_keys_merge_as_whole_values_and_can_be_withdrawn_individually() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/a.rb",
        format!(
            "{MODULE}, {NODE}, direct: {{ geoip: ['cn'] }}, proxy: {{ domains: 'api.example' }}"
        ),
    );
    let office = format!("{MODULE}, direct: {{ domains: 'office.example' }}");
    put(root, "features/b.rb", &office);
    let feature_calls = "use_feature 'a'\nuse_feature 'b'\n";

    put(
        root,
        HOST,
        format!("{feature_calls}{MODULE}, direct: {{ geosite: 'cn' }}, proxy: {{}}\n"),
    );
    let merged = evaluate(root, "lab").unwrap();
    let (text, _) = config(&merged.declarations);
    for line in [
        "domain(suffix: 'office.example') -> direct",
        "domain(suffix: 'api.example') -> proxy",
        "domain(geosite:cn) -> direct",
        "dip(geoip:cn) -> direct",
    ] {
        has_line(&text, line);
    }

    put(
        root,
        "features/b.rb",
        format!("{office}\n{MODULE}, direct: {{ geoip: ['cn', 'private'] }}"),
    );
    let error = evaluate(root, "lab").unwrap_err().to_string();
    for expected in [
        "conflicting parameter",
        "direct",
        "geoip",
        "features/a.rb",
        "features/b.rb",
    ] {
        assert!(error.contains(expected), "{error}");
    }

    put(
        root,
        HOST,
        format!("{feature_calls}{MODULE}, direct: {{ geoip: ['private'] }}\n"),
    );
    let overridden = evaluate(root, "lab").unwrap();
    let (text, _) = config(&overridden.declarations);
    assert!(!text.contains("dip(geoip:cn)"));
    has_line(&text, "dip(geoip:private) -> direct");
    has_line(&text, "domain(suffix: 'office.example') -> direct");

    put(
        root,
        HOST,
        format!("{feature_calls}{MODULE}, direct: {{ geoip: nil }}\n"),
    );
    let withdrawn = evaluate(root, "lab").unwrap();
    let (text, _) = config(&withdrawn.declarations);
    assert!(!text.contains("dip(geoip:"));
    for line in [
        "domain(suffix: 'office.example') -> direct",
        "domain(suffix: 'api.example') -> proxy",
    ] {
        has_line(&text, line);
    }
    assert_geo_update_unused(&withdrawn.declarations);
}

#[test]
fn structured_routes_reject_invalid_maps_names_and_cross_outlet_conflicts() {
    let workspace = TempDir::new().unwrap();
    let overlong_label = "a".repeat(64);
    let overlong_name = vec!["a".repeat(63); 4].join(".");
    for (options, diagnostics) in [
        ("direct: nil", &["direct"][..]),
        ("proxy: 'google'", &["proxy"]),
        ("direct: []", &["direct"]),
        ("direct: { site: 'cn' }", &["direct", "site"]),
        (
            "proxy: { geoip: 'cn', 'geoip' => 'private' }",
            &["proxy", "geoip"],
        ),
        ("direct: { domains: [] }", &["direct", "domains"]),
        ("proxy: { domains: '' }", &["proxy", "domains"]),
        ("direct: { geosite: ['cn', nil] }", &["direct", "geosite"]),
        ("proxy: { geosite: :cn }", &["proxy", "geosite"]),
        ("direct: { geoip: [false] }", &["direct", "geoip"]),
        ("proxy: { geoip: [] }", &["proxy", "geoip"]),
        (
            "direct: { domains: 'bücher.example' }",
            &["direct", "domains"],
        ),
        ("proxy: { domains: '*.example' }", &["proxy", "domains"]),
        (
            "proxy: { domains: 'bad.example) -> proxy' }",
            &["proxy", "domains"],
        ),
        ("direct: { geosite: 'cn:private' }", &["direct", "geosite"]),
        ("proxy: { geoip: 'cn) -> direct' }", &["proxy", "geoip"]),
        (r#"direct: { geoip: "cn\nprivate" }"#, &["direct", "geoip"]),
        ("proxy: { geosite: 'cn/private' }", &["proxy", "geosite"]),
        ("direct: { geosite: '' }", &["direct", "geosite"]),
        (
            "proxy: { domains: 'Both.Example' }, direct: { domains: 'both.example' }",
            &["direct", "proxy", "domains"],
        ),
        (
            "direct: { geosite: 'CN' }, proxy: { geosite: ['cn'] }",
            &["direct", "proxy", "geosite"],
        ),
        (
            "proxy: { geoip: ['PRIVATE'] }, direct: { geoip: 'private' }",
            &["direct", "proxy", "geoip"],
        ),
        (
            &format!("direct: {{ domains: '{overlong_label}.example' }}"),
            &["direct", "domains"],
        ),
        (
            &format!("proxy: {{ domains: '{overlong_name}' }}"),
            &["proxy", "domains"],
        ),
    ] {
        put(
            workspace.path(),
            HOST,
            format!("{MODULE}, {NODE}, {options}\n"),
        );
        let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
        for expected in diagnostics {
            assert!(error.contains(expected), "{options}: {error}");
        }
    }
}

#[test]
fn old_domain_parameters_are_unknown_even_when_nil() {
    let workspace = TempDir::new().unwrap();
    for parameter in ["direct_domains", "proxy_domains"] {
        for value in ["'office.example'", "nil"] {
            put(
                workspace.path(),
                HOST,
                format!("{MODULE}, {NODE}, {parameter}: {value}\n"),
            );
            let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
            assert!(
                error.contains("unknown") && error.contains(parameter),
                "{error}"
            );
        }
    }
}

#[test]
fn structured_geo_uses_native_or_workspace_references_without_builtin_data() {
    let workspace = TempDir::new().unwrap();
    put(workspace.path(), "geo/geoip.dat", GEOIP);
    put(workspace.path(), "geo/geosite.dat", GEOSITE);
    let geoip = geo_asset_path("geoip", GEOIP);
    let geosite = geo_asset_path("geosite", GEOSITE);
    for (source, ip, site) in [
        ("nil", "geoip:test".into(), "geosite:test".into()),
        (
            "'geo'",
            format!("ext:'{}:test'", geoip.trim_start_matches("/etc/dae/")),
            format!("ext:'{}:test'", geosite.trim_start_matches("/etc/dae/")),
        ),
    ] {
        let built = module(
            workspace.path(),
            &format!(
                "{NODE}, geo_data: {source}, direct: {{ geoip: 'TEST' }}, proxy: {{ geosite: 'Test' }}"
            ),
        );
        let entries = &built.declarations;
        let (text, _) = config(entries);
        has_line(&text, &format!("domain({site}) -> proxy"));
        has_line(&text, &format!("dip({ip}) -> direct"));
        assert_geo_update_unused(entries);
        assert!(!text.contains("# Geo data source:"));
        let watched = if source == "nil" {
            json!([CONFIG])
        } else {
            declaration(entries, "file", &geoip);
            declaration(entries, "file", &geosite);
            json!([CONFIG, geoip, geosite])
        };
        assert_eq!(
            declaration(entries, "systemd_unit", "dae.service").attributes["try_restart_on"],
            watched
        );
    }
}

#[test]
fn merges_one_system_instance_and_resolves_feature_conflicts_at_the_host() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/a.rb",
        format!("{MODULE}, {NODE}, policy: :random"),
    );
    let features = "use_feature 'a'\nuse_feature 'b'\n";
    put(root, "features/b.rb", format!("{MODULE}, {SUBSCRIPTION}"));
    put(root, HOST, features);
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    let (text, secrets) = config(&result.declarations);
    assert_eq!(
        secrets,
        ["secrets/dae.node.age", "secrets/dae.subscription.age"]
    );
    has_line(&text, "policy: random");

    put(
        root,
        "features/b.rb",
        format!("{MODULE}, {SUBSCRIPTION}, policy: :min_moving_avg"),
    );
    let error = evaluate(root, "lab").unwrap_err().to_string();
    for expected in ["policy", "features/a.rb:1", "features/b.rb:1"] {
        assert!(error.contains(expected), "{error}");
    }

    put(root, "ports.rb", "port :dae, 23456\n");
    put(
        root,
        HOST,
        format!(
            "{features}{MODULE}, node_secrets: nil, policy: :fixed, package: nil, wan_interface: nil, lan_interface: ['lan1', 'lan0', 'lan1'], auto_config_kernel_parameter: true, log_level: :info\n"
        ),
    );
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    assert!(
        result
            .declarations
            .iter()
            .all(|entry| !matches!(entry.kind.as_str(), "packages" | "aur_packages"))
    );
    let port = result
        .ports
        .iter()
        .find(|entry| entry.name == "dae")
        .unwrap();
    assert_eq!(port.value, PortValue::Single { port: 23456 });
    let (text, secrets) = config(&result.declarations);
    assert_eq!(secrets, ["secrets/dae.subscription.age"]);
    assert!(!text.contains("wan_interface:"));
    let lan = text
        .lines()
        .find(|line| line.contains("lan_interface:"))
        .unwrap();
    assert_eq!(lan.matches("lan1").count(), 1);
    assert!(
        lan.find("lan1").unwrap() < lan.find("lan0").unwrap(),
        "{lan}"
    );
    for line in [
        "policy: fixed(0)",
        "tproxy_port: 23456",
        "auto_config_kernel_parameter: true",
        "log_level: info",
    ] {
        has_line(&text, line);
    }
}

#[test]
fn preserves_secret_source_order_and_places_extra_lines_at_the_end_of_global() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let common = "node_secrets: ['../secrets/second.node.age', '@/secrets/first.node.age', '@/secrets/./second.node.age'], subscription_secrets: ['@/secrets/second.sub.age', '../secrets/first.sub.age', '../secrets/second.sub.age'], wan_interface: 'wan0', lan_interface: 'lan0', policy: :random, log_level: :error";
    let lines = [
        "# health check timing",
        "",
        "check_interval: 15s",
        "check_tolerance: 500ms",
        "sniffing_timeout: 2s",
    ];
    let array = module(root, &format!("{common}, extra_config: {lines:?}"));
    let string = module(
        root,
        &format!("{common}, extra_config: {:?}", lines.join("\n")),
    );
    let (text, secrets) = config(&array.declarations);
    let (second, second_secrets) = config(&string.declarations);
    assert_eq!(text, second);
    assert_eq!(secrets, second_secrets);
    assert_eq!(
        secrets,
        [
            "secrets/second.node.age",
            "secrets/first.node.age",
            "secrets/second.sub.age",
            "secrets/first.sub.age"
        ]
    );

    let global = text
        .split_once("global {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    let global_lines = global.trim_end().lines().map(str::trim).collect::<Vec<_>>();
    assert!(global_lines.ends_with(&lines), "{global}");
    has_line(global, "wan_interface: 'wan0'");
    has_line(global, "lan_interface: 'lan0'");
    has_line(global, "log_level: error");
    has_line(&text, "policy: random");
}

#[test]
fn rejects_invalid_sources_interfaces_policy_domains_and_package() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (options, diagnostic) in [
        ("", "node_secrets"),
        (", node_secrets: []", "node_secrets"),
        (", node_secrets: '../node'", "node_secrets"),
        (", node_secrets: :node", "node_secrets"),
        (", subscription_secrets: []", "subscription_secrets"),
        (
            ", subscription_secrets: ['@/secrets/sub.age', nil]",
            "subscription_secrets",
        ),
        (
            ", subscription_secrets: 'https://subscription.example'",
            "subscription_secrets",
        ),
        (", node: 'ss://dummy@example.test'", "node"),
    ] {
        put(root, HOST, format!("{MODULE}{options}\n"));
        let error = evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
    for (options, diagnostic) in [
        ("wan_interface: nil, lan_interface: nil", "wan_interface"),
        ("wan_interface: []", "wan_interface"),
        ("wan_interface: 'auto'", "wan_interface"),
        ("wan_interface: ['wan0', 'auto']", "wan_interface"),
        ("wan_interface: 'wan0', lan_interface: 'wan0'", "interface"),
        ("lan_interface: []", "lan_interface"),
        ("lan_interface: :auto", "lan_interface"),
        ("lan_interface: ['lan0', :auto]", "lan_interface"),
        ("lan_interface: 'a/b'", "lan_interface"),
        ("lan_interface: 'abcdefghijklmnoq'", "lan_interface"),
        (
            "auto_config_kernel_parameter: 'true'",
            "auto_config_kernel_parameter",
        ),
        ("log_level: 'warn'", "log_level"),
        ("log_level: :debug", "log_level"),
        ("policy: :fixed_latency", "policy"),
        ("policy: 'random'", "policy"),
        ("fallback: 'direct'", "fallback"),
        ("fallback: :block", "fallback"),
        ("package: 'dae-alternative'", "package"),
        ("package: :dae", "package"),
    ] {
        put(root, HOST, format!("{MODULE}, {NODE}, {options}\n"));
        let error = evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
}

fn geo_asset_path(name: &str, bytes: &[u8]) -> String {
    format!("{ASSETS}/{name}-{:x}.dat", Sha256::digest(bytes))
}

#[test]
fn default_geo_source_follows_native_references_in_traffic_and_dns() {
    let workspace = TempDir::new().unwrap();
    for (options, rule) in [
        (
            "routing_rules: 'dip(geoip:cn) -> direct'",
            "dip(geoip:cn) -> direct",
        ),
        (
            "dns: { request: { rules: 'qname(geosite:cn) -> asis' } }",
            "qname(geosite:cn) -> asis",
        ),
        (
            "geo_data: :loyalsoldier, dns: { response: { rules: 'ip(geoip:cn) -> accept' } }",
            "ip(geoip:cn) -> accept",
        ),
    ] {
        let result = module(workspace.path(), &format!("{NODE}, {options}"));
        let declarations = &result.declarations;
        let (config, secrets) = config(declarations);
        has_line(&config, rule);
        has_line(&config, "# Geo data source: Loyalsoldier");
        assert_eq!(secrets, ["secrets/dae.node.age"]);

        let dropin = plain_text(declaration(declarations, "systemd_service", "dae.service"));
        has_line(
            dropin,
            &format!("Environment=DAE_LOCATION_ASSET={LOYALSOLDIER_DATA}"),
        );
        assert!(dropin.lines().any(|line| line.starts_with("ExecCondition=")
            && line.contains(GEO_UPDATER)
            && line.contains("--seed")));
        assert!(!dropin.contains("LimitCORE"));
        assert!(!dropin.contains("StandardOutput"));
        assert!(!dropin.contains("StandardError"));

        let validator = &declaration(declarations, "file", CONFIG).attributes["validate"];
        let args = validator.as_array().unwrap();
        assert_eq!(args[args.len() - 2..], ["%s", "--loyalsoldier"]);

        let updater = declaration(declarations, "file", GEO_UPDATER);
        assert_eq!(updater.attributes["owner"], "root");
        assert_eq!(updater.attributes["group"], "root");
        assert_eq!(updater.attributes["mode"], 0o644);
        assert!(!declarations.iter().any(|entry| {
            entry.kind == "file"
                && entry.arguments[0]
                    .as_str()
                    .is_some_and(|path| path.ends_with(".dat"))
        }));

        let service = plain_text(declaration(
            declarations,
            "systemd_service",
            GEO_UPDATE_SERVICE,
        ));
        has_line(service, "Type=oneshot");
        has_line(service, "StateDirectory=loyalsoldier-v2ray-rules-dat");
        has_line(service, "TimeoutStartSec=5m");
        assert!(!service.contains("LimitCORE"));
        assert!(service.lines().any(|line| line.starts_with("ExecStart=")
            && line.contains(GEO_UPDATER)
            && !line.contains("--seed")));

        let timer = plain_text(declaration(
            declarations,
            "systemd_unit_file",
            GEO_UPDATE_TIMER,
        ));
        for line in [
            "OnCalendar=*-*-* 07:00:00 Asia/Shanghai",
            "Persistent=yes",
            "RandomizedDelaySec=15m",
            "Unit=loyalsoldier-v2ray-rules-dat-update.service",
            "WantedBy=timers.target",
        ] {
            has_line(timer, line);
        }
        let timer_unit = declaration(declarations, "systemd_unit", GEO_UPDATE_TIMER);
        assert_eq!(timer_unit.attributes["enabled"], true);
        assert_eq!(timer_unit.attributes["running"], true);

        let dae_unit = declaration(declarations, "systemd_unit", "dae.service");
        assert_eq!(
            dae_unit.attributes["try_restart_on"],
            json!([CONFIG, DROPIN])
        );
        assert!(!declarations.iter().any(|d| d.kind == "action"));
    }
}

#[test]
fn native_geo_and_quoted_geo_text_do_not_activate_loyalsoldier() {
    let workspace = TempDir::new().unwrap();
    for options in [
        "geo_data: nil, routing_rules: 'dip(geoip:cn) -> direct'",
        r##"routing_rules: ["# dip(geoip:cn) -> direct", "domain(full: 'geosite:cn') -> direct"]"##,
        "geo_data: :loyalsoldier, direct: { domains: 'example.test' }",
    ] {
        let result = module(workspace.path(), &format!("{NODE}, {options}"));
        assert_geo_update_unused(&result.declarations);
        assert!(
            !config(&result.declarations)
                .0
                .contains("# Geo data source:")
        );
        assert!(
            !declaration(&result.declarations, "file", CONFIG).attributes["validate"]
                .as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "--loyalsoldier")
        );
    }
}

#[test]
fn loyalsoldier_mode_rejects_mismatched_geo_matchers() {
    let workspace = TempDir::new().unwrap();
    for (options, diagnostic) in [
        (
            "routing_rules: 'sip(geoip:cn) -> direct'",
            "does not support geoip: with sip(...) and loyalsoldier geo_data",
        ),
        (
            "geo_data: :loyalsoldier, dns: { request: { rules: 'domain(geosite:cn) -> asis' } }",
            "does not support geosite: with domain(...) and loyalsoldier geo_data",
        ),
        (
            "geo_data: nil, geo_update: true",
            "geo_update: true requires geo_data: :loyalsoldier",
        ),
    ] {
        put(
            workspace.path(),
            HOST,
            format!("{MODULE}, {NODE}, {options}\n"),
        );
        let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
}

#[test]
fn can_stop_the_geo_timer_while_retaining_first_boot_and_manual_updates() {
    let workspace = TempDir::new().unwrap();
    let result = module(
        workspace.path(),
        &format!("{NODE}, geo_update: false, package: nil, direct: {{ geoip: 'cn' }}"),
    );
    let entries = &result.declarations;
    assert!(entries.iter().all(|entry| entry.kind != "packages"));
    let dropin = plain_text(declaration(entries, "systemd_service", "dae.service"));
    assert!(dropin.contains("--seed"));
    declaration(entries, "file", GEO_UPDATER);
    declaration(entries, "systemd_service", GEO_UPDATE_SERVICE);
    let timer = declaration(entries, "systemd_unit", GEO_UPDATE_TIMER);
    assert_eq!(timer.attributes["enabled"], false);
    assert_eq!(timer.attributes["running"], false);
}

#[test]
fn rendered_geo_updater_uses_isolated_files_and_release_fixtures() {
    let workspace = TempDir::new().unwrap();
    let result = module(
        workspace.path(),
        &format!("{NODE}, routing_rules: 'dip(geoip:cn) -> direct'"),
    );
    let updater = declaration(&result.declarations, "file", GEO_UPDATER);
    let scratch = TempDir::new().unwrap();
    put(scratch.path(), "geo_update.py", plain_text(updater));
    let output = Command::new("python3")
        .args(["-I", "-B"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dae_geo_update.py"
        ))
        .arg(scratch.path().join("geo_update.py"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "rendered updater failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert_no_bytes(&output.stdout, b"dae-geo-private-fixture-canary");
    assert_no_bytes(&output.stderr, b"dae-geo-private-fixture-canary");
}

#[test]
fn staged_geo_validator_rejects_insecure_live_asset_permissions() {
    let workspace = TempDir::new().unwrap();
    let result = module(
        workspace.path(),
        &format!("{NODE}, routing_rules: 'dip(geoip:cn) -> direct'"),
    );
    let validate = &declaration(&result.declarations, "file", CONFIG).attributes["validate"];
    let scratch = TempDir::new().unwrap();
    let script = scratch.path().join("validate.py");
    fs::write(&script, validate[4].as_str().unwrap()).unwrap();
    let output = Command::new("python3")
        .args(["-I", "-B"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/dae_geo_validate.py"
        ))
        .arg(script)
        .output()
        .unwrap();
    successful(&output);
}

#[test]
fn renders_ordered_native_routing_and_dns_with_workspace_geo_assets() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "geo/geoip.dat", GEOIP);
    put(root, "geo/geosite.dat", GEOSITE);
    let output = module(
        root,
        &format!(
            r#"{NODE}, wan_interface: [:auto, 'ppp0', 'ppp0'], lan_interface: 'lan0',
            geo_data: 'geo', fallback: :direct,
            routing_rules: ['dip(geoip:test) -> must_direct', "domain(full: 'geosite:test') -> proxy", 'domain(geosite:test) -> block'],
            dns: {{
                upstreams: {{main: 'udp://192.0.2.53:53', doh: 'https://dns.example.test/dns-query'}},
                request: {{rules: 'qname(geosite:test) -> main', fallback: 'main'}},
                response: {{rules: ['upstream(main) -> accept', 'ip(geoip:test) -> doh']}}
            }}"#,
        ),
    );
    let (text, secrets) = config(&output.declarations);
    assert_eq!(secrets, ["secrets/dae.node.age"]);
    has_line(&text, "wan_interface: 'auto,ppp0'");
    has_line(&text, "lan_interface: 'lan0'");
    assert!(!text.contains("pname(NetworkManager"));
    let geoip = geo_asset_path("geoip", GEOIP);
    let geosite = geo_asset_path("geosite", GEOSITE);
    let relative_ip = geoip.strip_prefix("/etc/dae/").unwrap();
    let relative_site = geosite.strip_prefix("/etc/dae/").unwrap();
    assert!(text.contains(&format!("{relative_ip}:test")));
    assert!(text.contains(&format!("{relative_site}:test")));
    let routing = text.lines().map(str::trim).collect::<Vec<_>>();
    let traffic = routing
        .iter()
        .position(|line| line.contains("-> must_direct"))
        .unwrap();
    assert!(routing[traffic].contains(relative_ip));
    assert_eq!(
        routing[traffic + 1],
        "domain(full: 'geosite:test') -> proxy"
    );
    assert!(routing[traffic + 2].contains(relative_site));
    assert!(routing[traffic + 2].ends_with("-> block"));
    assert_eq!(routing[traffic + 3], "fallback: direct");
    has_line(&text, "main: 'udp://192.0.2.53:53'");
    has_line(&text, "doh: 'https://dns.example.test/dns-query'");
    has_line(&text, "fallback: main");
    has_line(&text, "fallback: accept");
    let first_response = routing
        .iter()
        .position(|line| *line == "upstream(main) -> accept")
        .unwrap();
    assert!(routing[first_response + 1].contains(relative_ip));
    assert!(routing[first_response + 1].ends_with("-> doh"));
    assert!(routing.iter().any(|line| line.starts_with("qname(")
        && line.contains(relative_site)
        && line.ends_with("-> main")));

    let directory = declaration(&output.declarations, "directory", ASSETS);
    assert_eq!(
        json!(directory.attributes),
        json!({"group": "root", "mode": 0o755, "owner": "root"})
    );
    assert!(
        !output
            .declarations
            .iter()
            .any(|entry| entry.kind == "systemd_service")
    );
    let unit = declaration(&output.declarations, "systemd_unit", "dae.service");
    assert_eq!(
        unit.attributes["try_restart_on"],
        json!([CONFIG, &geoip, &geosite])
    );
    for (name, path, expected) in [("geoip", &geoip, GEOIP), ("geosite", &geosite, GEOSITE)] {
        let file = declaration(&output.declarations, "file", path);
        assert_eq!(
            json!(file.attributes),
            json!({"group": "root", "mode": 0o644, "owner": "root"})
        );
        let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
            panic!("expected plain binary Geo data");
        };
        assert_eq!(bytes, expected);
        assert_eq!(
            output.inputs.read_files[&format!("geo/{name}.dat")],
            format!("{:x}", Sha256::digest(expected))
        );
    }
}

#[test]
fn rejects_invalid_advanced_options_and_rules_that_escape_their_section() {
    let workspace = TempDir::new().unwrap();
    put(workspace.path(), "geo/geoip.dat", GEOIP);
    put(workspace.path(), "geo/geosite.dat", GEOSITE);
    for (options, diagnostic) in [
        ("routing_rules: 'fallback: direct'", "routing_rules"),
        (
            "routing_rules: ['include { /etc/dae/private.dae }']",
            "routing_rules",
        ),
        ("routing_rules: 'pname(ssh) -> unknown'", "routing_rules"),
        (
            r#"routing_rules: "domain(ext:'../outside.dat:test') -> proxy""#,
            "routing_rules",
        ),
        (
            r#"routing_rules: ["pname(ssh) -> direct\npname(sshd) -> proxy"]"#,
            "routing_rules",
        ),
        (
            r#"routing_rules: 'pname(ssh) -> direct } node { x: "http://x"'"#,
            "routing_rules",
        ),
        ("dns: 'upstream { a: example.test }'", "dns"),
        ("dns: {typo: {}}", "dns"),
        (
            "dns: {request: {rules: 'qname(full: a.example) -> missing'}}",
            "dns",
        ),
        ("dns: {request: {fallback: :accept}}", "dns"),
        ("dns: {response: {fallback: 'missing'}}", "dns"),
        (
            "dns: {upstreams: {office: 'http://resolver.example/dns-query'}}",
            "dns",
        ),
        (
            "dns: {upstreams: {office: 'udp://resolver.example:65536'}}",
            "dns",
        ),
        (
            "dns: {upstreams: {office: 'udp://user@resolver.example:53'}}",
            "dns",
        ),
        (
            "dns: {upstreams: {office: 'udp://a:53', 'office' => 'udp://b:53'}}",
            "dns",
        ),
        (
            "dns: {upstreams: {office: 'udp://a:53'}, response: {rules: 'qname(full: a.test) && !upstream(undefined) -> accept'}}",
            "unknown upstream",
        ),
        (
            "geo_data: 'geo', routing_rules: 'sip(geoip:test) -> direct'",
            "sip",
        ),
        ("geo_data: '../outside'", "workspace_resource_bytes"),
        ("geo_data: '/etc/dae'", "workspace_resource_bytes"),
        ("geo_data: 'missing'", "geoip.dat"),
    ] {
        put(
            workspace.path(),
            HOST,
            format!("{MODULE}, {NODE}, {options}\n"),
        );
        let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
}

#[test]
fn rejects_non_single_ports_and_extra_lines_that_can_change_managed_configuration() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for value in ["[12345, 12346]", "12345..12346"] {
        put(root, "ports.rb", format!("port :dae, {value}\n"));
        put(root, HOST, format!("{MODULE}, {NODE}\n"));
        let error = evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains("dae") && error.contains("port"), "{error}");
    }
    fs::remove_file(root.join("ports.rb")).unwrap();
    put(
        root,
        HOST,
        format!("port :other, fixed: 12345\n{MODULE}, {NODE}\n"),
    );
    let error = evaluate(root, "lab").unwrap_err().to_string();
    for expected in ["dae", "other", "12345"] {
        assert!(error.contains(expected), "{error}");
    }

    for extra in [
        "{check_interval: '10s'}",
        "['tproxy_port: 9999']",
        "['allow_insecure: true']",
        "['routing { fallback: direct }']",
        "['check_interval: 10s', 'check_interval: 15s']",
        r#"["check_interval: 10s\nlog_level: debug"]"#,
        "'check_interval: 10s; tproxy_port: 9999'",
        "'check_interval: -1s'",
        "'check_interval: 0s'",
        "'check_interval: 10'",
        "'check_tolerance: 9223372036855ms'",
        "'check_tolerance: 10s }'",
        r##""# comment\r\ncheck_interval: 10s""##,
    ] {
        put(
            root,
            HOST,
            format!("{MODULE}, {NODE}, extra_config: {extra}\n"),
        );
        let error = evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains("extra_config"), "{extra}: {error}");
    }
}

fn dotm(root: &Path, args: &[&str]) -> Command {
    let mut command = workspace::dotm(root);
    command.args(args);
    command
}

fn successful(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_no_bytes(bytes: &[u8], forbidden: &[u8]) {
    assert!(
        !bytes
            .windows(forbidden.len())
            .any(|window| window == forbidden)
    );
}

#[test]
fn cli_build_caches_verified_bundles_and_carries_only_referenced_ciphertext() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        HOST,
        format!(
            "warn 'dae fixture evaluated'\n{MODULE}, {NODE}, {SUBSCRIPTION}, direct: {{ domains: 'office.example' }}, proxy: {{ geosite: 'github' }}\n"
        ),
    );
    age_fixture::workspace_identity(root, &root.join("lab.key"));
    let fixtures: [(&str, &[u8]); 3] = [
        (
            "dae.node",
            b"socks5://node-fixture-credential@proxy.example:1080",
        ),
        (
            "dae.subscription",
            b"https://subscription.example/list?key=subscription-fixture-token",
        ),
        ("unused", b"unused-fixture-credential"),
    ];
    for (name, cleartext) in fixtures {
        let output = age_fixture::set_secret(
            &mut dotm(root, &[]),
            &format!("secrets/{name}.age"),
            cleartext,
        );
        successful(&output);
        assert_no_bytes(&output.stdout, cleartext);
        assert_no_bytes(&output.stderr, cleartext);
    }

    let build = || {
        let output = dotm(root, &["build", "--json", "--host", "lab"])
            .output()
            .unwrap();
        successful(&output);
        for (_, cleartext) in fixtures {
            assert_no_bytes(&output.stdout, cleartext);
            assert_no_bytes(&output.stderr, cleartext);
        }
        let info = build_report::single_bundle(&output);
        (info, output.stderr)
    };
    let (first, first_log) = build();
    let (second, second_log) = build();
    assert_eq!(first_log, b"dae fixture evaluated\n");
    assert!(second_log.is_empty());
    assert_eq!(first.sha256, second.sha256);
    assert_eq!(first.path, second.path);
    let bundle = read_verified(&fs::read(&first.path).unwrap(), &first.sha256).unwrap();
    for capability in ["file_validate", "secret_format", "workspace_age_key"] {
        assert!(
            bundle
                .manifest
                .required_capabilities
                .iter()
                .any(|entry| entry == capability),
            "missing {capability}"
        );
    }
    assert!(bundle.manifest.age_recipient.is_some());
    let file = declaration(&bundle.manifest.declarations, "file", CONFIG);
    let BlobData::Sensitive { secret_parts } = &file.content.as_ref().unwrap().data else {
        panic!("expected verified sensitive config blobs");
    };
    let mut names = Vec::new();
    for part in secret_parts {
        if let BlobFragment::Secret { blob, item, format } = part {
            assert_eq!(*format, SecretFormat::JsonString);
            let ciphertext = fs::read(root.join(&item.name)).unwrap();
            assert_eq!(bundle.blobs[blob], ciphertext);
            names.push(item.name.as_str());
        }
    }
    assert_eq!(
        names,
        ["secrets/dae.node.age", "secrets/dae.subscription.age"]
    );

    let manifest = serde_json::to_vec(&bundle.manifest).unwrap();
    let unused = fs::read(root.join("secrets/unused.age")).unwrap();
    assert!(bundle.blobs.values().all(|blob| blob != &unused));
    for (_, cleartext) in fixtures {
        assert_no_bytes(&manifest, cleartext);
        for blob in bundle.blobs.values() {
            assert_no_bytes(blob, cleartext);
        }
    }
}

#[test]
fn cli_build_tracks_geo_asset_updates_and_rechecks_symlinks_on_cache_hits() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        HOST,
        format!(
            "warn 'geo fixture evaluated'\n{MODULE}, {NODE}, geo_data: 'geo', direct: {{ geoip: 'test' }}, proxy: {{ geosite: 'test' }}\n"
        ),
    );
    let outside = TempDir::new().unwrap();
    let geosite_path = root.join("geo/geosite.dat");
    put(root, "geo/geoip.dat", GEOIP);
    put(root, "data/geosite.dat", GEOSITE);
    symlink("../data/geosite.dat", &geosite_path).unwrap();
    age_fixture::workspace_identity(root, &root.join("lab.key"));
    let node = b"socks5://geo-fixture-credential@proxy.example:1080";
    let ciphertext = age_fixture::seal(root, "dae.node", node);

    let build = || {
        let output = dotm(root, &["build", "--host", "lab", "--json"])
            .output()
            .unwrap();
        successful(&output);
        assert_no_bytes(&output.stdout, node);
        assert_no_bytes(&output.stderr, node);
        let info = build_report::single_bundle(&output);
        (info, output.stderr)
    };
    let (first, first_log) = build();
    let (cached, cached_log) = build();
    assert_eq!(first_log, b"geo fixture evaluated\n");
    assert!(cached_log.is_empty());
    assert_eq!(first.sha256, cached.sha256);

    let mut updated_ip = GEOIP.to_vec();
    updated_ip[15] += 1;
    put(root, "geo/geoip.dat", &updated_ip);
    let (updated, updated_log) = build();
    assert_eq!(updated_log, first_log);
    assert_ne!(updated.sha256, first.sha256);
    assert_eq!(
        fs::read(root.join("secrets/dae.node.age")).unwrap(),
        ciphertext
    );
    let bundle = read_verified(&fs::read(&updated.path).unwrap(), &updated.sha256).unwrap();
    assert!(bundle.blobs.values().all(|blob| blob != GEOIP));
    for (name, bytes) in [("geoip", updated_ip.as_slice()), ("geosite", GEOSITE)] {
        let path = geo_asset_path(name, bytes);
        let asset = declaration(&bundle.manifest.declarations, "file", &path);
        let BlobData::Plain { blob } = &asset.content.as_ref().unwrap().data else {
            panic!("expected ordinary Geo data blob");
        };
        assert_eq!(bundle.blobs[blob], bytes);
    }
    let file = declaration(&bundle.manifest.declarations, "file", CONFIG);
    let BlobData::Sensitive { secret_parts } = &file.content.as_ref().unwrap().data else {
        panic!("expected verified sensitive config blobs");
    };
    assert!(secret_parts.iter().any(|part| matches!(part,
        BlobFragment::Secret { blob, item, format: SecretFormat::JsonString }
            if item.name == "secrets/dae.node.age" && bundle.blobs[blob] == ciphertext)));
    for blob in bundle.blobs.values() {
        assert_no_bytes(blob, node);
    }

    put(outside.path(), "same-bytes.dat", GEOSITE);
    fs::remove_file(&geosite_path).unwrap();
    symlink(outside.path().join("same-bytes.dat"), &geosite_path).unwrap();
    let refused = dotm(root, &["build", "--host", "lab", "--json"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("geo/geosite.dat") && stderr.contains("workspace"),
        "{stderr}"
    );
}
