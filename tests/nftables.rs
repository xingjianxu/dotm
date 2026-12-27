#[path = "support/workspace.rs"]
mod workspace;

use workspace::put;

use std::{fs, path::Path};

use dotm::build::evaluate;
use dotm::bundle::{BlobData, Cache, VerifiedBundle, read_verified};
use serde_json::json;
use tempfile::TempDir;

const CONFIG: &str = "/etc/nftables.conf";
const UNIT: &str = "nftables.service";
const DROPIN: &str = "50-dotm-config.conf";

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
        if name == CONFIG {
            let package = bundle
                .manifest
                .declarations
                .iter()
                .any(|entry| {
                    entry.kind == "packages" && entry.arguments.contains(&json!("nftables"))
                })
                .then_some("nftables");
            assert_eq!(
                file.attributes["package_config"],
                serde_json::json!({"package": package, "service": "nftables.service"})
            );
            for attribute in ["owner", "group", "mode"] {
                assert!(!file.attributes.contains_key(attribute), "{attribute}");
            }
        } else {
            assert_eq!(file.attributes["owner"], "root");
            assert_eq!(file.attributes["group"], "root");
            assert_eq!(file.attributes["mode"], 0o644);
            assert!(!file.attributes.contains_key("package_config"));
        }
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
            && item.arguments == [json!(UNIT)]
            && item.attributes["enabled"] == true
            && item.attributes["running"] == true
            && item.attributes["reload_on"]
                == json!([CONFIG, format!("/etc/systemd/system/{UNIT}.d/{DROPIN}")])
    }));
    assert!(
        !declarations.iter().any(|item| item.kind == "action"),
        "{declarations:?}"
    );
    assert!(
        bundle
            .manifest
            .required_capabilities
            .iter()
            .any(|cap| cap == "systemd_unit_triggers")
    );
}

#[test]
fn static_local_redirects_are_loaded_with_the_base_rules() {
    let root = TempDir::new().unwrap();
    let with_output = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway,
  source_nat: {internet: {in_interface: "enp2s0", out_interface: "ppp0", source: "10.0.0.0/24"}},
  local_redirect: {fixed_dns: {
    in_interface: "enp2s0", destination: "10.0.0.1", protocol: :tcp_udp,
    port: 53, to_port: 1053, local_output: true
  }}
"#,
    );
    let rules = render_blob(&with_output, "file", CONFIG);
    assert!(rules.contains("masquerade"), "{rules}");
    assert!(rules.contains("local_redirect_prerouting"), "{rules}");
    assert!(rules.contains("local_redirect_output"), "{rules}");
    assert!(
        rules.contains(r#"iifname "enp2s0" ip daddr 10.0.0.1 fib daddr type local tcp dport 53 counter dnat to 10.0.0.1:1053"#),
        "{rules}"
    );
    assert!(
        rules.contains(
            "ip daddr 10.0.0.1 fib daddr type local udp dport 53 counter dnat to 10.0.0.1:1053"
        ),
        "{rules}"
    );
    assert!(!rules.contains("dotm_local_redirect"), "{rules}");
    assert!(!with_output.manifest.declarations.iter().any(|item| {
        item.kind == "action"
            || item.arguments.iter().any(|arg| {
                arg.as_str().is_some_and(|value| {
                    value.contains("dotm-nftables") || value.contains("local-redirect")
                })
            })
    }));

    let lan_only = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway,
  local_redirect: {lan_dns: {
    in_interface: "lan0", destination: "10.0.0.1", protocol: :udp,
    port: 53, to_port: 1053, local_output: false
  }}
"#,
    );
    let lan_rules = render_blob(&lan_only, "file", CONFIG);
    assert!(
        lan_rules.contains("local_redirect_prerouting"),
        "{lan_rules}"
    );
    assert!(!lan_rules.contains("local_redirect_output"), "{lan_rules}");
}

#[test]
fn external_loader_only_receives_a_native_rules_fragment() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway, loader: :external,
  local_redirect: {dns: {
    in_interface: "lan0", destination: "10.0.0.1", protocol: :tcp,
    port: 53, to_port: 1053, local_output: true
  }}
"#,
    );
    let rules = render_blob(&bundle, "file", "/etc/nftables.d/50-dotm.nft");
    assert!(rules.contains("table inet dotm_filter"), "{rules}");
    assert!(rules.contains("table ip dotm_nat"), "{rules}");
    assert!(rules.contains("local_redirect_prerouting"), "{rules}");
    assert!(rules.contains("local_redirect_output"), "{rules}");
    assert!(!bundle.manifest.declarations.iter().any(|item| {
        item.kind == "action"
            || item.arguments.contains(&json!(CONFIG))
            || item.arguments.contains(&json!(DROPIN))
            || item.arguments.contains(&json!(UNIT))
            || item.arguments.iter().any(|arg| {
                arg.as_str().is_some_and(|value| {
                    value.contains("dotm-nftables") || value.contains("local-redirect")
                })
            })
    }));
}

#[test]
fn local_redirect_rejects_removed_health_timeout_and_invalid_rules() {
    let root = TempDir::new().unwrap();
    let rule = r#"{in_interface: "lan0", destination: "10.0.0.1", protocol: :udp, port: 53, to_port: 1053, local_output: true}"#;
    for (role, rules, expected) in [
        ("host", format!("dns: {rule}"), "local_redirect"),
        (
            "gateway",
            format!(
                "dns: {rule}, duplicate: {}",
                rule.replace("lan0", "lan1").replace("1053", "2053")
            ),
            "local_redirect",
        ),
        (
            "gateway",
            format!("dns: {}", rule.replace("10.0.0.1", "2001:db8::1")),
            "local_redirect",
        ),
        (
            "gateway",
            r#"dns: {in_interface: "lan0", destination: "10.0.0.1", protocol: :udp, port: 53, to_port: 1053, health_timeout: 20}"#.into(),
            "health_timeout",
        ),
        (
            "gateway",
            r#"dns: {in_interface: "lan0", destination: "10.0.0.1", protocol: :udp, port: 53, to_port: 1053, health_timeout: nil}"#.into(),
            "health_timeout",
        ),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'network/nftables', role: :{role}, local_redirect: {{{rules}}}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            error.contains(expected),
            "{role} {rules}: expected {expected}, got {error}"
        );
    }
}

#[test]
fn gateway_only_allows_new_forwards_matching_its_nat_rules() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r##"
use_module "network/nftables", role: :gateway, package: nil, forward_policy: :drop,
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
fn source_nat_accepts_interface_pairs_and_disjoint_address_ranges() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r##"
use_module "network/nftables", role: :gateway, forward_policy: :drop,
  source_nat: {
    pair: {in_interface: "lan0", out_interface: "ppp0"},
    office: {in_interface: "lan0", out_interface: "wan0", source: "10.0.0.0/24",
             destination: "192.0.2.1"},
    devices: {in_interface: "lan0", out_interface: "wan0", source: "10.0.0.2",
              destination: "198.51.100.5/24", snat_to: "198.51.100.3"},
    lab: {in_interface: "lan0", out_interface: "wan0", source: "10.1.0.2",
          destination: "192.0.2.1"}
  }
"##,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    let pair = r#"iifname "lan0" oifname "ppp0""#;
    assert!(rules.contains(&format!("{pair} masquerade")), "{rules}");
    assert!(
        rules.lines().any(|line| line.contains(pair)
            && line.contains("meta nfproto ipv4")
            && line.contains("ct state new accept")),
        "{rules}"
    );

    let interfaces = r#"iifname "lan0" oifname "wan0""#;
    for (source, destination, translation) in [
        ("10.0.0.0/24", "192.0.2.1", "masquerade"),
        ("10.0.0.2", "198.51.100.0/24", "snat to 198.51.100.3"),
        ("10.1.0.2", "192.0.2.1", "masquerade"),
    ] {
        for tail in [translation, "ct state new accept"] {
            assert!(
                rules.lines().any(|line| line.contains(interfaces)
                    && line.contains(&format!("ip saddr {source}"))
                    && line.contains(&format!("ip daddr {destination}"))
                    && line.ends_with(tail)),
                "{source} to {destination} with {tail}: {rules}"
            );
        }
    }
}

#[test]
fn gateway_default_accepts_ipv4_without_nat_whitelist_rules() {
    let root = TempDir::new().unwrap();
    let declaration = r#"use_module "network/nftables", role: :gateway"#;
    let router = build(root.path(), declaration);
    let router_rules = render_blob(&router, "file", CONFIG);
    let filter = r#"  chain forward_extra {}
  chain forward {
    type filter hook forward priority filter; policy accept;
    meta nfproto ipv4 ct state invalid drop
    meta nfproto ipv4 ct state { established, related } accept
    meta nfproto ipv4 jump forward_extra
  }"#;
    assert!(router_rules.contains(filter), "{router_rules}");
    assert!(!router_rules.contains("chain input"), "{router_rules}");

    let with_nat = r#",
  source_nat: {internet: {in_interface: ["lan1", "lan0", "lan1"], out_interface: ["wan1", "wan0"]}},
  port_forward: {web: {in_interface: "wan0", protocol: :tcp, port: 8443, to_address: "192.0.2.1", to_port: 443}},
  extra_config: "add rule inet dotm_filter forward_extra iifname \"guest0\" drop"
"#;
    let gateway = build(root.path(), &format!("{declaration}{with_nat}"));
    let rules = render_blob(&gateway, "file", CONFIG);
    assert!(rules.contains(filter), "{rules}");
    assert!(!rules.contains("ct label"), "{rules}");
    assert!(rules.contains("dnat to 192.0.2.1:443"), "{rules}");
    assert!(rules.ends_with("add rule inet dotm_filter forward_extra iifname \"guest0\" drop\n"));
    assert_eq!(
        rules
            .lines()
            .filter(|line| line.ends_with("masquerade"))
            .map(str::trim)
            .collect::<Vec<_>>(),
        [
            r#"iifname "lan0" oifname "wan0" masquerade"#,
            r#"iifname "lan0" oifname "wan1" masquerade"#,
            r#"iifname "lan1" oifname "wan0" masquerade"#,
            r#"iifname "lan1" oifname "wan1" masquerade"#,
        ]
    );
    let reordered = with_nat
        .replace(r#"["lan1", "lan0", "lan1"]"#, r#"["lan0", "lan1"]"#)
        .replace(r#"["wan1", "wan0"]"#, r#"["wan0", "wan1"]"#);
    let same = build(root.path(), &format!("{declaration}{reordered}"));
    assert_eq!(render_blob(&same, "file", CONFIG), rules);
}

#[test]
fn forward_merges_by_name_and_sorts_distinct_ordered_pairs() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/firewall.rb",
        r#"
use_module "network/nftables", role: :gateway,
  forward: {
    removed: {interfaces: ["wan0", "lan0"]},
    management: {interfaces: ["wan0", "lan1"]}
  }
"#,
    );
    let bundle = build(
        root.path(),
        r#"
use_feature "firewall"
use_module "network/nftables", forward_policy: :drop,
  forward: {
    removed: nil,
    management: {in_interface: ["lan1", "lan0", "lan1"], out_interface: "mx0"},
    local: {interfaces: ["wg0", "lan1", "lan0", "wg0"]},
    same_pair: {in_interface: "lan1", out_interface: ["lan0", "wg0"]}
  },
  source_nat: {overlap: {in_interface: "lan1", out_interface: ["wg0", "ppp0"]}},
  extra_config: "add rule inet dotm_filter forward_extra counter"
"#,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    let pairs = rules
        .lines()
        .filter_map(|line| line.trim().strip_prefix("meta nfproto ipv4 iifname "))
        .map(|line| line.strip_suffix(" ct state new accept").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        pairs,
        [
            r#""lan0" oifname "lan1""#,
            r#""lan0" oifname "mx0""#,
            r#""lan0" oifname "wg0""#,
            r#""lan1" oifname "lan0""#,
            r#""lan1" oifname "mx0""#,
            r#""lan1" oifname "wg0""#,
            r#""wg0" oifname "lan0""#,
            r#""wg0" oifname "lan1""#,
            r#""lan1" oifname "ppp0""#,
        ]
    );
    assert!(rules.contains("meta nfproto ipv4 jump forward_extra\n    meta nfproto ipv4 drop\n"));

    for policy in [":accept", ":unmanaged"] {
        let bundle = build(
            root.path(),
            &format!(
                "use_feature 'firewall'\nuse_module 'network/nftables', forward_policy: {policy}, forward: {{removed: nil, management: nil}}"
            ),
        );
        let rules = render_blob(&bundle, "file", CONFIG);
        assert!(!rules.contains("ct state new accept"), "{rules}");
        assert_eq!(rules.contains("chain forward_extra"), policy == ":accept");
        assert_eq!(
            rules.contains("table inet dotm_filter {"),
            policy == ":accept"
        );
    }
}

#[test]
fn unmanaged_source_nat_supports_nil_and_withdrawal_by_name() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/firewall.rb",
        r##"
use_module "network/nftables", role: :gateway, forward_policy: :unmanaged,
  source_nat: {
    retained: {in_interface: "lan0", out_interface: "wan0", source: nil, destination: nil},
    removed: {in_interface: "lan0", out_interface: "ppp0"}
  }
"##,
    );
    let bundle = build(
        root.path(),
        r##"
use_feature "firewall"
use_module "network/nftables", source_nat: {removed: nil}
"##,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    assert!(
        rules.contains(r#"iifname "lan0" oifname "wan0" masquerade"#),
        "{rules}"
    );
    assert!(!rules.contains("ppp0"), "{rules}");
    assert!(!rules.contains("chain forward {"), "{rules}");
}

#[test]
fn source_nat_rejects_overlapping_address_pairs() {
    let root = TempDir::new().unwrap();
    for blanket in [
        "",
        ", source: '0.0.0.0/0', destination: '0.0.0.0/0'",
        ", source: '10.0.0.0/24', destination: '192.0.2.0/24'",
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!(
                r##"
use_module "network/nftables", role: :gateway, source_nat: {{
  blanket: {{in_interface: ["lan0", "lan1"], out_interface: ["wan0", "wan1"]{blanket}}},
  specific: {{in_interface: ["lan1", "lan2"], out_interface: ["wan1", "wan2"], source: "10.0.0.2",
              destination: "192.0.2.1"}}
}}
"##
            ),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains("overlapping source NAT"), "{error}");
    }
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
fn gateway_mss_clamp_emits_bidirectional_mangle_rules_and_merges_as_a_set() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/wan.rb",
        r#"use_module "network/nftables", role: :gateway, mss_clamp: ["ppp1", "ppp0"]"#,
    );
    let single = build(
        root.path(),
        r#"use_module "network/nftables", role: :gateway, mss_clamp: "ppp0""#,
    );
    let single_rules = render_blob(&single, "file", CONFIG);
    for line in [
        "table inet dotm_filter {",
        "  chain forward_mangle {",
        "    type filter hook forward priority mangle; policy accept;",
        r#"    iifname "ppp0" tcp flags syn / syn,rst tcp option maxseg size set rt mtu"#,
        r#"    oifname "ppp0" tcp flags syn / syn,rst tcp option maxseg size set rt mtu"#,
    ] {
        assert!(single_rules.contains(line), "{single_rules}");
    }
    assert!(
        !single
            .manifest
            .declarations
            .iter()
            .any(|item| item.kind == "action"),
        "{:?}",
        single.manifest.declarations
    );

    let merged = build(
        root.path(),
        r#"
use_feature "wan"
use_module "network/nftables", input_policy: :unmanaged, forward_policy: :unmanaged,
  mss_clamp: ["ppp0", "ppp1", "ppp0"]
"#,
    );
    let merged_rules = render_blob(&merged, "file", CONFIG);
    assert!(
        merged_rules.contains("table inet dotm_filter {"),
        "{merged_rules}"
    );
    assert!(
        merged_rules.contains("chain forward_mangle {"),
        "{merged_rules}"
    );
    assert!(!merged_rules.contains("chain input {"), "{merged_rules}");
    assert!(!merged_rules.contains("chain forward {"), "{merged_rules}");
    let p0 = merged_rules.find(r#"iifname "ppp0""#).unwrap();
    let p1 = merged_rules.find(r#"iifname "ppp1""#).unwrap();
    assert!(p0 < p1, "{merged_rules}");
    assert_eq!(merged_rules.matches(r#"iifname "ppp0""#).count(), 1);
    assert_eq!(merged_rules.matches(r#"oifname "ppp0""#).count(), 1);

    let external = build(
        root.path(),
        r#"use_module "network/nftables", role: :gateway, loader: :external, forward_policy: :unmanaged, mss_clamp: "ppp0""#,
    );
    let fragment = render_blob(&external, "file", "/etc/nftables.d/50-dotm.nft");
    assert!(fragment.contains("chain forward_mangle {"), "{fragment}");
    assert!(
        fragment.contains(
            r#"oifname "ppp0" tcp flags syn / syn,rst tcp option maxseg size set rt mtu"#
        )
    );
    assert!(!fragment.contains("chain forward {"), "{fragment}");

    let withdrawn = build(
        root.path(),
        r#"
use_feature "wan"
use_module "network/nftables", forward_policy: :unmanaged, mss_clamp: nil
"#,
    );
    let withdrawn_rules = render_blob(&withdrawn, "file", CONFIG);
    assert!(
        !withdrawn_rules.contains("forward_mangle"),
        "{withdrawn_rules}"
    );
    assert!(
        !withdrawn_rules.contains("table inet dotm_filter {"),
        "{withdrawn_rules}"
    );
}

#[test]
fn gateway_mss_clamp_keeps_input_filter_with_unmanaged_forwarding() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway, input_policy: :drop,
  forward_policy: :unmanaged, mss_clamp: "ppp0"
"#,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    assert!(rules.contains("chain forward_mangle {"), "{rules}");
    assert!(rules.contains("chain input {"), "{rules}");
    assert!(
        rules.contains("type filter hook input priority filter; policy drop;"),
        "{rules}"
    );
    assert!(!rules.contains("chain forward {"), "{rules}");
}

#[test]
fn invalid_forward_rules_and_nat_interface_lists_are_rejected() {
    let root = TempDir::new().unwrap();
    for (args, expected) in [
        (
            "role: :host, forward: {test: nil}",
            "requires role: :gateway",
        ),
        ("role: :host, forward: nil", "parameter :forward"),
        (
            "role: :host, forward_policy: :accept",
            "requires role: :gateway",
        ),
        ("role: :gateway, forward_policy: 'accept'", "forward_policy"),
        (
            "role: :gateway, forward: {test: {interfaces: ['lan0', 'lan1']}}",
            "requires forward_policy: :drop",
        ),
        (
            "role: :gateway, forward_policy: :unmanaged, forward: {test: {interfaces: ['lan0', 'lan1']}}",
            "requires forward_policy: :drop",
        ),
        (
            "role: :gateway, forward_policy: :unmanaged, extra_config: 'add rule inet dotm_filter forward_extra drop'",
            "active extension chains",
        ),
        (
            "role: :gateway, source_nat: {test: {in_interface: [], out_interface: 'wan0'}}",
            "in_interface must not be empty",
        ),
        (
            "role: :gateway, source_nat: {test: {in_interface: 'lan0', out_interface: ['wan0', 'wan*']}}",
            "literal Linux interface name",
        ),
        (
            "role: :gateway, source_nat: {test: {in_interface: ['lan0', 'lan1'], out_interface: ['wan0', 'lan1']}}",
            "different in_interface and out_interface",
        ),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'network/nftables', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{args}: {error}");
    }
    for (entry, expected) in [
        (
            "interfaces: ['lan0', 'lan1'], in_interface: nil",
            "mutually exclusive",
        ),
        ("interfaces: ['lan0', 'lan0']", "two distinct interfaces"),
        ("interfaces: 'lan0'", "must be an array"),
        (
            "interfaces: ['lan0', 'lan*']",
            "literal Linux interface name",
        ),
        (
            "in_interface: 'lan0'",
            "requires both in_interface and out_interface",
        ),
        (
            "in_interface: 'lan0', out_interface: []",
            "out_interface must not be empty",
        ),
        (
            "in_interface: [:lan0], out_interface: 'lan1'",
            "literal Linux interface name",
        ),
        (
            "in_interface: ['lan0', 'lan1'], out_interface: ['lan2', 'lan1']",
            "disjoint",
        ),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!(
                "use_module 'network/nftables', role: :gateway, forward_policy: :drop, forward: {{test: {{{entry}}}}}"
            ),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{entry}: {error}");
    }
}

#[test]
fn invalid_rules_are_rejected_during_evaluation() {
    let root = TempDir::new().unwrap();
    for (args, expected) in [
        ("", "role"),
        (", role: :host, port_forward: nil", "port_forward"),
        (", role: :host, input_policy: nil", "input_policy"),
        (", role: :host, mss_clamp: nil", "mss_clamp"),
        (", role: :host, mss_clamp: 'ppp0'", "mss_clamp"),
        (", role: :gateway, mss_clamp: []", "mss_clamp"),
        (", role: :gateway, mss_clamp: :ppp0", "mss_clamp"),
        (", role: :gateway, mss_clamp: 'en*'", "mss_clamp"),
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
            ", role: :gateway, source_nat: {lan: {in_interface: 'lan0'}}",
            "out_interface",
        ),
        (
            ", role: :gateway, source_nat: {lan: {in_interface: 'lan0', out_interface: 'lan0'}}",
            "different",
        ),
        (
            ", role: :gateway, source_nat: {lan: {in_interface: 'lan0', out_interface: 'wan0', destination: '2001:db8::1'}}",
            "IPv4",
        ),
        (
            ", role: :gateway, source_nat: {lan: {in_interface: 'lan0', out_interface: 'wan0', destination: '192.0.2.0/33'}}",
            "prefix",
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
            format!("use_module 'network/nftables'{args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            error.contains(expected),
            "{args}: expected {expected}, got {error}"
        );
    }
}

#[test]
fn ipv6_accept_manages_only_ipv6_when_ipv4_is_unmanaged() {
    let root = TempDir::new().unwrap();
    let bundle = build(
        root.path(),
        r#"
use_module "network/nftables", role: :gateway, package: nil,
  forward_policy: :unmanaged, ipv6_forward_policy: :accept,
  extra_config: "add rule inet dotm_filter ipv6_forward_extra tcp dport 25 drop"
"#,
    );
    let rules = render_blob(&bundle, "file", CONFIG);
    let filter = r#"table inet dotm_filter {
  chain ipv6_forward_extra {}
  chain ipv6_forward {
    type filter hook forward priority filter; policy accept;
    meta nfproto ipv6 ct state invalid drop
    meta nfproto ipv6 ct state { established, related } accept
    meta nfproto ipv6 jump ipv6_forward_extra
  }
}
"#;
    assert!(rules.contains(filter), "{rules}");
    assert!(rules.ends_with("add rule inet dotm_filter ipv6_forward_extra tcp dport 25 drop\n"));
}

#[test]
fn strict_ipv6_forwarding_keeps_ipv4_nat_and_matches_the_destination_and_port() {
    let root = TempDir::new().unwrap();
    let ipv4 = r#"
use_module "network/nftables", role: :gateway, forward_policy: :drop,
  source_nat: {wan: {in_interface: "eno3", out_interface: "ppp0", source: "10.0.0.0/24"}}
"#;
    let baseline = render_blob(&build(root.path(), ipv4), "file", CONFIG);
    let unmanaged = render_blob(
        &build(
            root.path(),
            &format!("{}, ipv6_forward_policy: :unmanaged", ipv4.trim_end()),
        ),
        "file",
        CONFIG,
    );
    assert_eq!(unmanaged, baseline);
    assert!(!baseline.contains("ipv6_forward"));

    let strict = render_blob(
        &build(
            root.path(),
            &format!(
                r#"{},
  ipv6_forward_policy: :drop, ipv6_forward: {{
    lan_to_wan: {{in_interface: "eno3", out_interface: "ppp0"}},
    public_https: {{in_interface: "ppp0", out_interface: "eno3",
                    destination: "2001:db8:1234:5670::20", protocol: :tcp, ports: 443}}
  }}"#,
                ipv4.trim_end()
            ),
        ),
        "file",
        CONFIG,
    );
    let (_, strict_forward) = strict.split_once("  chain ipv6_forward {\n").unwrap();
    let (forward, _) = strict_forward.split_once("  }\n").unwrap();
    for rule in [
        "meta nfproto ipv6 ct state { established, related } accept",
        r#"meta nfproto ipv6 iifname "eno3" oifname "ppp0" ct state new accept"#,
        r#"meta nfproto ipv6 iifname "ppp0" oifname "eno3" ip6 daddr 2001:db8:1234:5670::20 tcp dport 443 ct state new accept"#,
    ] {
        assert!(forward.lines().any(|line| line.trim() == rule), "{forward}");
    }
    assert!(forward.ends_with(
        "ct state new accept\n    meta nfproto ipv6 jump ipv6_forward_extra\n    meta nfproto ipv6 drop\n"
    ), "{forward}");
    assert_eq!(
        strict.replace(
            &format!("  chain ipv6_forward_extra {{}}\n  chain ipv6_forward {{\n{forward}  }}\n"),
            ""
        ),
        baseline,
    );
}

#[test]
fn ipv6_forwarding_rejects_invalid_or_inactive_rules() {
    let root = TempDir::new().unwrap();
    for (args, expected) in [
        (
            "role: :host, ipv6_forward_policy: :drop",
            "ipv6_forward_policy",
        ),
        (
            "role: :gateway, ipv6_forward_policy: :accept, ipv6_forward: {test: {in_interface: 'lan0', out_interface: 'ppp0'}}",
            "requires ipv6_forward_policy: :drop",
        ),
        (
            "role: :gateway, extra_config: 'add rule inet dotm_filter ipv6_forward_extra drop'",
            "active extension chains",
        ),
        (
            "role: :gateway, forward_policy: :unmanaged, ipv6_forward_policy: :accept, extra_config: 'add rule inet dotm_filter forward_extra drop'",
            "active extension chains",
        ),
        ("role: :host, ipv6_forward: nil", "ipv6_forward"),
        (
            "role: :gateway, ipv6_forward_policy: 'drop'",
            "ipv6_forward_policy",
        ),
        (
            "role: :gateway, ipv6_forward: {test: {in_interface: 'lan0', out_interface: 'ppp0'}}",
            "ipv6_forward_policy",
        ),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'network/nftables', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{args}: {error}");
    }
    for (rule, expected) in [
        (
            "in_interface: 'ppp0', out_interface: 'lan*'",
            "out_interface",
        ),
        ("in_interface: 'ppp0'", "out_interface"),
        ("in_interface: 'ppp0', out_interface: 'ppp0'", "interface"),
        (
            "destination: '192.0.2.20', protocol: :tcp, ports: 443",
            "destination",
        ),
        ("destination: '2001:db8:::20'", "destination"),
        (
            "destination: '::ffff:192.0.2.20', protocol: :tcp, ports: 443",
            "destination",
        ),
        (
            "destination: '2001:db8::20', protocol: 'tcp', ports: 443",
            "protocol",
        ),
        ("destination: '2001:db8::20', ports: 443", "ports"),
        (
            "destination: '2001:db8::20', protocol: :tcp, ports: 0",
            "ports",
        ),
        (
            "destination: '2001:db8::20', protocol: :tcp, ports: 65536",
            "ports",
        ),
        ("destinaton: '2001:db8::20'", "destinaton"),
    ] {
        let matches = if rule.starts_with("in_interface:") {
            rule.to_owned()
        } else {
            format!("in_interface: 'ppp0', out_interface: 'lan0', {rule}")
        };
        put(
            root.path(),
            "hosts/lab.rb",
            format!(
                "use_module 'network/nftables', role: :gateway, ipv6_forward_policy: :drop, ipv6_forward: {{test: {{{matches}}}}}"
            ),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{rule}: {error}");
    }
}
