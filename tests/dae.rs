#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use dotm::build::{
    Declaration, Evaluation, FileData, FileFragment, PortStatus, PortValue, SecretFormat, evaluate,
};
use dotm::bundle::{BlobData, BlobFragment, BundleInfo, read_verified};
use serde_json::json;
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";
const MODULE: &str = "use_module 'network/dae'";
const CONFIG: &str = "/etc/dae/config.dae";
const DROPIN: &str = "/etc/systemd/system/dae.service.d/50-dotm-config.conf";
const NODE: &str = "node_secrets: 'dae.node'";
const SUBSCRIPTION: &str = "subscription_secrets: 'dae.subscription'";

fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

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

fn has_line(text: &str, expected: &str) {
    assert!(
        text.lines().any(|line| line.trim() == expected),
        "missing {expected:?} in {text}"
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
    assert_eq!(file.attributes["owner"], "root");
    assert_eq!(file.attributes["group"], "root");
    assert_eq!(file.attributes["mode"], 0o600);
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
    assert_eq!(secrets, ["dae.node"]);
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
    assert!(!text.contains("lan_interface:"));
    assert!(!text.contains("allow_insecure: true"));

    let dropin = declaration(declarations, "systemd_service", "dae.service");
    assert_eq!(dropin.arguments, ["dae.service", "50-dotm-config.conf"]);
    assert_eq!(dropin.attributes["scope"], "system");
    let FileData::Plain { bytes } = &dropin.content.as_ref().unwrap().data else {
        panic!("expected a plain systemd drop-in");
    };
    let text = std::str::from_utf8(bytes).unwrap();
    for line in [
        "[Service]",
        "StandardOutput=null",
        "StandardError=null",
        "LimitCORE=0",
    ] {
        has_line(text, line);
    }
    assert!(!text.contains("ExecStart"));
    let unit = declaration(declarations, "systemd_unit", "dae.service");
    assert_eq!(unit.attributes["scope"], "system");
    assert_eq!(unit.attributes["enabled"], true);
    assert_eq!(unit.attributes["running"], true);

    let action = declaration(declarations, "action", "restart-dae");
    assert_eq!(action.attributes["watch"], json!([CONFIG, DROPIN]));
    assert_eq!(
        action.attributes["command"],
        json!(["/usr/bin/systemctl", "try-restart", "dae.service"])
    );
    assert_eq!(
        action
            .attributes
            .get("on_install")
            .and_then(|value| value.as_str())
            .unwrap_or("skip"),
        "skip"
    );
}

#[test]
fn renders_canonical_domain_rules_after_direct_management_and_local_traffic() {
    let workspace = TempDir::new().unwrap();
    let first = module(
        workspace.path(),
        &format!(
            "{NODE}, direct_domains: ['Zebra.example', 'Alpha.Example', 'alpha.example'], proxy_domains: 'Proxy.EXAMPLE', fallback: :direct"
        ),
    );
    let second = module(
        workspace.path(),
        &format!(
            "fallback: :direct, proxy_domains: ['proxy.example'], direct_domains: ['alpha.example', 'zebra.example'], {NODE}"
        ),
    );
    let (text, secrets) = config(&first.declarations);
    let (other, other_secrets) = config(&second.declarations);
    assert_eq!(text, other);
    assert_eq!(secrets, other_secrets);

    let routing = text.split_once("routing {").unwrap().1;
    let first_domain = routing.find("domain(").unwrap();
    let guard_rules = &routing[..first_domain];
    for subnet in [
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "224.0.0.0/4",
        "fc00::/7",
        "ff00::/8",
    ] {
        assert!(
            guard_rules
                .lines()
                .any(|line| line.contains(subnet) && line.ends_with("-> direct")),
            "{routing}"
        );
    }
    has_line(guard_rules, "l4proto(tcp) && sport(22) -> direct");
    has_line(guard_rules, "l4proto(tcp) && dport(22) -> direct");
    assert!(
        guard_rules.lines().any(|line| {
            line.trim_start().starts_with("pname(")
                && line.contains("sshd")
                && line.ends_with("-> direct")
        }),
        "{routing}"
    );
    has_line(
        routing,
        "domain(suffix: 'alpha.example', suffix: 'zebra.example') -> direct",
    );
    has_line(routing, "domain(suffix: 'proxy.example') -> proxy");
    has_line(routing, "fallback: direct");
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
    assert_eq!(secrets, ["dae.node", "dae.subscription"]);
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
    assert_eq!(secrets, ["dae.subscription"]);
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
    let common = "node_secrets: ['second.node', 'first.node', 'second.node'], subscription_secrets: ['second.sub', 'first.sub', 'second.sub'], wan_interface: 'wan0', lan_interface: 'lan0', policy: :random, log_level: :error";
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
        ["second.node", "first.node", "second.sub", "first.sub"]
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
            ", subscription_secrets: ['sub', nil]",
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
        ("wan_interface: ['wan0', :auto]", "wan_interface"),
        ("wan_interface: 'wan0', lan_interface: 'wan0'", "interface"),
        ("lan_interface: []", "lan_interface"),
        ("lan_interface: :auto", "lan_interface"),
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
        ("direct_domains: []", "direct_domains"),
        ("direct_domains: 'bad.example) -> proxy'", "direct_domains"),
        ("proxy_domains: '*.example'", "proxy_domains"),
        (
            "direct_domains: 'Both.example', proxy_domains: 'both.Example'",
            "direct_domains and proxy_domains",
        ),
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .args(args);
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
        format!("warn 'dae fixture evaluated'\n{MODULE}, {NODE}, {SUBSCRIPTION}\n"),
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
        let output = age_fixture::set_secret(&mut dotm(root, &[]), name, cleartext);
        successful(&output);
        assert_no_bytes(&output.stdout, cleartext);
        assert_no_bytes(&output.stderr, cleartext);
    }

    let build = || {
        let output = dotm(root, &["build", "--host", "lab"]).output().unwrap();
        successful(&output);
        for (_, cleartext) in fixtures {
            assert_no_bytes(&output.stdout, cleartext);
            assert_no_bytes(&output.stderr, cleartext);
        }
        let info = serde_json::from_slice::<BundleInfo>(&output.stdout).unwrap();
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
            let ciphertext = fs::read(root.join(format!("secrets/{}.age", item.name))).unwrap();
            assert_eq!(bundle.blobs[blob], ciphertext);
            names.push(item.name.as_str());
        }
    }
    assert_eq!(names, ["dae.node", "dae.subscription"]);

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
