use std::{fs, path::Path, process::Command};

use dotm::build::evaluate;
use dotm::bundle::{BlobData, Cache, VerifiedBundle, read_verified};
use serde_json::json;
use tempfile::TempDir;

const CONFIG: &str = "/etc/nftables.conf";
const UNIT: &str = "nftables.service";
const DROPIN: &str = "50-dotm-config.conf";

fn put(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn build(root: &Path, declaration: &str) -> VerifiedBundle {
    put(root, "hosts/lab.rb", declaration);
    assert!(evaluate(root, "lab").unwrap().inputs.reusable);
    let output = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap()
}

fn render_blob(bundle: &VerifiedBundle, kind: &str, name: &str) -> String {
    let file = bundle
        .manifest
        .declarations
        .iter()
        .find(|item| item.kind == kind && item.arguments.contains(&json!(name)))
        .unwrap_or_else(|| panic!("missing {kind} {name}"));
    assert_eq!(file.target_user, None);
    if kind == "file" {
        assert_eq!(file.attributes["owner"], "root");
        assert_eq!(file.attributes["group"], "root");
        assert_eq!(file.attributes["mode"], 0o644);
        assert_eq!(
            file.attributes["validate"],
            json!(["/usr/bin/nft", "-c", "-f", "%s"])
        );
    } else {
        assert_eq!(file.attributes["scope"], "system");
    }
    let BlobData::Plain { blob } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    String::from_utf8(bundle.blobs[blob].clone()).unwrap()
}

#[test]
fn host_declares_a_dual_stack_firewall_using_the_packaged_loader() {
    let root = TempDir::new().unwrap();
    let bundle = build(root.path(), "use_module 'network/nftables', role: :host");
    let rules = render_blob(&bundle, "file", CONFIG);
    for line in [
        "# Managed by dotm (builtin/network/nftables)",
        "destroy table inet dotm_filter",
        "destroy table ip dotm_nat",
        "type filter hook input priority filter; policy drop;",
        "iifname \"lo\" accept",
        "ct state { established, related } accept",
        "ip protocol icmp accept",
        "meta nfproto ipv6 meta l4proto ipv6-icmp accept",
    ] {
        assert!(rules.contains(line), "{rules}");
    }
    assert!(!rules.contains("flush ruleset"));
    assert!(!rules.contains("hook forward"));
    assert!(!rules.contains("hook prerouting"));
    let declarations = &bundle.manifest.declarations;
    let dropin = declarations
        .iter()
        .find(|entry| {
            entry.kind == "systemd_service" && entry.arguments == [json!(UNIT), json!(DROPIN)]
        })
        .expect("missing packaged-service reload drop-in");
    let BlobData::Plain { blob } = &dropin.content.as_ref().unwrap().data else {
        panic!("expected a plain drop-in");
    };
    let unit = std::str::from_utf8(&bundle.blobs[blob]).unwrap();
    assert!(unit.contains("RemainAfterExit=yes"), "{unit}");
    assert!(
        unit.contains("ExecReload=/usr/bin/nft -f /etc/nftables.conf"),
        "{unit}"
    );
    assert!(!unit.contains("ExecStart="), "{unit}");
    assert!(!unit.contains("ExecStop="), "{unit}");
    assert!(
        !declarations
            .iter()
            .any(|item| item.kind == "systemd_service"
                && item.arguments.contains(&json!("dotm-nftables.service")))
    );
    assert!(
        declarations
            .iter()
            .any(|item| { item.kind == "packages" && item.arguments.contains(&json!("nftables")) })
    );
    assert!(declarations.iter().any(|item| {
        item.kind == "systemd_unit"
            && item.arguments.contains(&json!(UNIT))
            && item.attributes["enabled"] == true
            && item.attributes["running"] == true
    }));
    assert!(declarations.iter().any(|item| {
        item.kind == "action"
            && item.attributes["command"] == json!(["/usr/bin/systemctl", "reload", UNIT])
    }));
}

#[test]
fn fixed_redirects_are_loaded_with_the_base_rules() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway,
  local_redirect: {fixed_dns: {
    in_interface: "lan0", destination: "10.0.0.1", protocol: :tcp_udp,
    port: 53, to_port: 1053, local_output: true
  }}
"#,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    assert!(rules.contains("local_redirect_prerouting"));
    assert!(rules.contains("local_redirect_output"));
    assert!(rules.contains("dnat to 10.0.0.1:1053"));
    assert!(!bundle.manifest.declarations.iter().any(|item| {
        item.kind == "systemd_unit"
            && item
                .arguments
                .contains(&json!("dotm-nftables-local-redirect.service"))
            && item.attributes["running"] == true
    }));
}

#[test]
fn external_loader_only_receives_a_native_rules_fragment() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        "use_module 'network/nftables', role: :host, loader: :external",
    );
    let rules = render_blob(&bundle, "file", "/etc/nftables.d/50-dotm.nft");
    assert!(rules.contains("table inet dotm_filter"));
    assert!(!bundle.manifest.declarations.iter().any(|item| {
        item.arguments.contains(&json!(CONFIG))
            || item.arguments.contains(&json!(DROPIN))
            || item.arguments.contains(&json!(UNIT))
            || item.arguments.contains(&json!("reload-nftables"))
    }));
}

#[test]
fn local_dns_redirect_has_its_own_validated_rules_and_expiring_guard() {
    const REDIRECT: &str = "/etc/dotm-nftables/local-redirect.nft";
    const HELPER: &str = "/etc/dotm-nftables/local-redirect-health";
    const REDIRECT_UNIT: &str = "dotm-nftables-local-redirect.service";
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway,
  source_nat: {internet: {in_interface: "enp2s0", out_interface: "ppp0", source: "10.0.0.0/24"}},
  local_redirect: {dns: {
    in_interface: "enp2s0", destination: "10.0.0.1", protocol: :tcp_udp,
    port: 53, to_port: 1053, local_output: true, health_timeout: 20
  }}
"#,
    );
    let base = render_blob(&bundle, "file", CONFIG);
    let rules = render_blob(&bundle, "file", REDIRECT);
    assert!(base.contains("masquerade"));
    assert!(!base.contains("dotm_local_redirect"), "{base}");
    assert!(!rules.contains("flush ruleset"), "{rules}");
    for fragment in [
        "destroy table ip dotm_local_redirect",
        "hook prerouting",
        "hook output",
        "iifname \"enp2s0\"",
        "10.0.0.1",
        "flags timeout",
        "dnat to 10.0.0.1:1053",
    ] {
        assert!(rules.contains(fragment), "missing {fragment}: {rules}");
    }
    let helper = bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| entry.kind == "file" && entry.arguments == [json!(HELPER)])
        .unwrap();
    assert_eq!(helper.attributes["owner"], "root");
    assert_eq!(helper.attributes["mode"], 0o700);
    let BlobData::Plain { blob } = &helper.content.as_ref().unwrap().data else {
        panic!("expected a literal helper script");
    };
    let script = std::str::from_utf8(&bundle.blobs[blob]).unwrap();
    assert!(script.contains("timeout=20s"), "{script}");
    let dedicated = render_blob(&bundle, "systemd_service", REDIRECT_UNIT);
    assert!(dedicated.contains("ExecReload="));
    assert!(dedicated.contains("ExecStop="));
}

#[test]
fn local_redirect_rejects_nonlocal_type_and_conflicting_output_matches() {
    let root = TempDir::new().unwrap();
    let rule = r#"{in_interface: "lan0", destination: "10.0.0.1", protocol: :udp, port: 53, to_port: 1053, local_output: true}"#;
    for (role, rules) in [
        ("host", format!("dns: {rule}")),
        (
            "gateway",
            format!(
                "dns: {rule}, duplicate: {}",
                rule.replace("lan0", "lan1").replace("1053", "2053")
            ),
        ),
        (
            "gateway",
            format!("dns: {}", rule.replace("10.0.0.1", "2001:db8::1")),
        ),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            &format!("use_module 'network/nftables', role: :{role}, local_redirect: {{{rules}}}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains("local_redirect"), "{role} {rules}: {error}");
    }
}

#[test]
fn local_redirect_health_helper_quotes_shell_keyword_rule_names() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway, local_redirect: {
  esac: {in_interface: "lan0", destination: "10.0.0.1", protocol: :udp, port: 53, to_port: 1053, health_timeout: 20}
}
"#,
    );
    let declaration = bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| entry.arguments == [json!("/etc/dotm-nftables/local-redirect-health")])
        .unwrap();
    let BlobData::Plain { blob } = &declaration.content.as_ref().unwrap().data else {
        panic!("expected a literal helper script");
    };
    let script = root.path().join("health");
    fs::write(&script, &bundle.blobs[blob]).unwrap();
    let output = Command::new("sh").arg("-n").arg(script).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn gateway_only_allows_new_forwards_matching_its_nat_rules() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r##"
use_module "network/nftables", role: :gateway, package: nil,
  source_nat: {
    lan: {in_interface: "lan0", out_interface: "wan0", source: "192.168.10.1/24"},
    guest: {in_interface: "lan1", out_interface: "wan0", source: "192.168.20.0/24", snat_to: "198.51.100.3"}
  },
  port_forward: {
    https: {in_interface: "wan0", protocol: :tcp_udp, port: 8443, destination: "198.51.100.2", to_address: "192.168.10.20", to_port: 443},
    dns: {in_interface: "wan0", protocol: :udp, port: 53, to_address: "192.168.10.53"}
  }
"##,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    for line in [
        r#"iifname "lan0" oifname "wan0" ip saddr 192.168.10.0/24 masquerade"#,
        r#"iifname "lan1" oifname "wan0" ip saddr 192.168.20.0/24 snat to 198.51.100.3"#,
        r#"iifname "wan0" fib daddr type local ip daddr 198.51.100.2 tcp dport 8443 ct label set 127 dnat to 192.168.10.20:443"#,
        r#"iifname "wan0" fib daddr type local udp dport 53 ct label set 127 dnat to 192.168.10.53:53"#,
        "udp dport 8443 ct label set 127 dnat to 192.168.10.20:443",
        "ip daddr 192.168.10.20 tcp dport 443 ct state new ct status dnat ct label 127 ct original ip daddr 198.51.100.2 ct original proto-dst 8443 accept",
        "meta nfproto ipv4 drop",
    ] {
        assert!(rules.contains(line), "{rules}");
    }
    assert!(!rules.contains("hook input"));
    assert!(
        !bundle
            .manifest
            .declarations
            .iter()
            .any(|item| item.kind == "packages")
    );
}

#[test]
fn rule_maps_merge_by_name_and_extra_rules_follow_structured_rules() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/firewall.rb",
        r##"
use_module "network/nftables", role: :gateway, input_policy: :drop,
  allow_input: {unused: {protocol: :tcp, ports: 5900}, ssh: {protocol: :tcp, ports: 22}}
"##,
    );
    let first = build(
        root.path(),
        r##"
use_feature "firewall"
use_module "network/nftables", forward_policy: :unmanaged,
  allow_input: {web: {protocol: :tcp, ports: [443, 80, 443]}, unused: nil,
                ssh: {protocol: :tcp, ports: 2222, source: "2001:0db8::/64", interface: "mgmt0"}},
  extra_config: "# test extension\nadd rule inet dotm_filter input_extra udp dport 5353 counter accept"
"##,
    );
    let second = build(
        root.path(),
        r##"
use_feature "firewall"
use_module "network/nftables", forward_policy: :unmanaged,
  extra_config: ["# test extension", "add rule inet dotm_filter input_extra udp dport 5353 counter accept"],
  allow_input: {unused: nil, ssh: {interface: "mgmt0", source: "2001:db8::/64", ports: 2222, protocol: :tcp},
                web: {ports: [80, 443], protocol: :tcp}}
"##,
    );
    let rendered = render_blob(&first, "file", CONFIG);
    assert_eq!(rendered, render_blob(&second, "file", CONFIG));
    assert!(rendered.contains(r#"iifname "mgmt0" ip6 saddr 2001:db8::/64 tcp dport 2222 accept"#));
    assert!(rendered.contains("tcp dport { 80, 443 } accept"));
    assert!(!rendered.contains("5900"));
    assert!(!rendered.contains("hook forward"));
    assert!(rendered.ends_with(
        "# test extension\nadd rule inet dotm_filter input_extra udp dport 5353 counter accept\n"
    ));
}

#[test]
fn invalid_rules_are_rejected_during_evaluation() {
    let root = TempDir::new().unwrap();
    for (args, expected) in [
        ("", "role"),
        (", role: :host, port_forward: nil", "port_forward"),
        (", role: :host, input_policy: nil", "input_policy"),
        (
            ", role: :host, allow_input: {dup: nil, 'DUP' => nil}",
            "duplicate",
        ),
        (
            ", role: :gateway, allow_input: {ssh: {protocol: :tcp, ports: 22}}",
            "input_policy",
        ),
        (
            ", role: :host, allow_input: {web: {protocol: 'tcp', ports: 443}}",
            "protocol",
        ),
        (
            ", role: :host, allow_input: {web: {protocol: :tcp, ports: [0]}}",
            "1..65535",
        ),
        (
            ", role: :host, allow_input: {web: {protocol: :tcp, ports: 443, interface: 'en*'}}",
            "interface",
        ),
        (
            ", role: :host, allow_input: {web: {protocol: :tcp, ports: 443, source: '2001:db8::/129'}}",
            "source",
        ),
        (
            ", role: :gateway, source_nat: {lan: {in_interface: 'lan0', out_interface: 'wan0', source: '2001:db8::/64'}}",
            "IPv4",
        ),
        (
            ", role: :gateway, source_nat: {lan: {in_interface: 'lan0', out_interface: 'wan0', source: '192.0.2.0/24'}, other: {in_interface: 'lan0', out_interface: 'wan0', source: '192.0.2.128/25'}}",
            "overlap",
        ),
        (
            ", role: :gateway, port_forward: {a: {in_interface: 'wan0', protocol: :tcp_udp, port: 53, to_address: '192.0.2.1'}, b: {in_interface: 'wan0', protocol: :udp, port: 53, destination: '198.51.100.2', to_address: '192.0.2.2'}}",
            "overlap",
        ),
        (
            r###", role: :host, extra_config: ['add rule inet dotm_filter input_extra counter comment "open', '# close "']"###,
            "extra_config",
        ),
        (
            ", role: :host, extra_config: 'flush ruleset'",
            "extra_config",
        ),
        (
            ", role: :host, extra_config: 'add rule inet dotm_filter input_extra accept; flush ruleset'",
            "extra_config",
        ),
        (
            ", role: :host, extra_config: 'add rule ip dotm_nat prerouting_extra redirect to :8080'",
            "extra_config",
        ),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            &format!("use_module 'network/nftables'{args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            error.contains(expected),
            "{args}: expected {expected}, got {error}"
        );
    }
}
