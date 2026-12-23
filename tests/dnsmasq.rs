use std::{fs, path::Path};

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use tempfile::TempDir;

const CONFIG: &str = "/etc/dnsmasq.conf";
const USE: &str = "use_module 'network/dnsmasq'";
const V4: &str = "{subnet: '192.168.10.0/24', start: '192.168.10.100', end: '192.168.10.199', reservations: {'02:00:00:00:00:20' => '192.168.10.20'}}";

fn put(root: &Path, name: &str, contents: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn build(root: &Path, host: &str) -> Vec<Declaration<FileContent>> {
    put(root, "hosts/lab.rb", host);
    let evaluation = evaluate(root, "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    evaluation.declarations
}

fn file(items: &[Declaration<FileContent>]) -> &Declaration<FileContent> {
    items
        .iter()
        .find(|d| d.kind == "file" && d.arguments == [json!(CONFIG)])
        .unwrap()
}

fn config(items: &[Declaration<FileContent>]) -> &str {
    let FileData::Plain { bytes } = &file(items).content.as_ref().unwrap().data else {
        panic!("expected literal config")
    };
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn default_local_dns_uses_the_packaged_service_and_validates_before_installation() {
    let temp = TempDir::new().unwrap();
    let items = build(temp.path(), USE);
    assert!(items.iter().all(|d| d.target_user.is_none()));
    assert!(
        items
            .iter()
            .any(|d| d.kind == "packages" && d.arguments == [json!("dnsmasq")])
    );
    let unit = items.iter().find(|d| d.kind == "systemd_unit").unwrap();
    assert_eq!(unit.arguments, [json!("dnsmasq.service")]);
    assert_eq!(unit.attributes["enabled"], true);
    assert_eq!(unit.attributes["running"], true);
    assert_eq!(unit.attributes["restart_on"], json!([CONFIG]));
    let f = file(&items);
    assert_eq!(
        f.attributes["validate"],
        json!(["/usr/bin/dnsmasq", "--test", "-C", "%s"])
    );
    assert_eq!(
        f.attributes["package_config"],
        serde_json::json!({"package": "dnsmasq", "service": "dnsmasq.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!f.attributes.contains_key(attribute), "{attribute}");
    }
    assert!(!items.iter().any(|d| d.kind == "action"));
    assert_eq!(
        config(&items),
        "# Managed by dotm (builtin/network/dnsmasq)\nbind-dynamic\ncache-size=40960\ninterface=lo\n"
    );
    let upstream_default = build(temp.path(), &format!("{USE}, cache_size: nil"));
    assert!(!config(&upstream_default).contains("cache-size="));
}

#[test]
fn router_options_render_isp_resolver_and_scoped_dhcp_values() {
    let workspace = TempDir::new().unwrap();
    let declarations = build(
        workspace.path(),
        r#"
use_module "network/dnsmasq", role: :router, resolv_file: "/run/dotm-pppoe-dns.conf",
  cache_size: 4096, dhcp_authoritative: true, domain: "lan",
  domain_search: ["lan", "local", "example.test"], pools: {
    lan: { interface: "lan0", ipv4: {
      subnet: "10.0.0.0/24", start: "10.0.0.50", end: "10.0.0.220",
      lease_time: "24h", gateway: "10.0.0.1", dns_servers: "10.0.0.1",
      reservations: {
        "02:00:00:00:00:20" => "10.0.0.20",
        "04:7c:16:b5:3f:1f" => { address: "10.0.0.30", hostname: "wks-hl" }
      }
    }}
  }
"#,
    );
    let rendered = config(&declarations);
    for fragment in [
        "resolv-file=/run/dotm-pppoe-dns.conf",
        "cache-size=4096",
        "dhcp-authoritative",
        "domain=lan",
        "lan,local,example.test",
        "10.0.0.50,10.0.0.220,255.255.255.0,",
        "02:00:00:00:00:20,10.0.0.20",
    ] {
        assert!(
            rendered.contains(fragment),
            "missing {fragment}: {rendered}"
        );
    }
    assert!(!rendered.contains("no-resolv"), "{rendered}");
    let reservation = rendered
        .lines()
        .find(|line| line.starts_with("dhcp-host=") && line.contains("04:7c:16:b5:3f:1f"))
        .unwrap();
    assert!(reservation.contains("wks-hl") && reservation.contains("10.0.0.30"));
    assert_eq!(
        rendered
            .lines()
            .filter(|line| line.starts_with("dhcp-option=") && line.contains("10.0.0.1"))
            .count(),
        2,
        "{rendered}"
    );
}

#[test]
fn pppoe_hooks_and_dnsmasq_use_the_same_resolver_file() {
    let workspace = TempDir::new().unwrap();
    for (name_option, peer_name) in [("", "pppoe"), (r#", name: "unicom_pppoe""#, "unicom_pppoe")] {
        let resolver = format!("/run/dotm-{peer_name}-dns.conf");
        let declarations = build(
            workspace.path(),
            &format!(
                r#"
use_module "network/pppoe", interface: "wan0", ifname: "ppp0",
  username: "fixture", password_secret: "@/secrets/ppp.age",
  use_peer_dns: :file{name_option}
use_module "network/dnsmasq", resolv_file: "{resolver}"
"#
            ),
        );
        let expected = format!("resolv-file={resolver}");
        assert!(config(&declarations).lines().any(|line| line == expected));
        for direction in ["up", "down"] {
            let path = format!("/etc/ppp/ip-{direction}.d/50-dotm-{peer_name}-dns.sh");
            let hook = declarations
                .iter()
                .find(|entry| entry.kind == "file" && entry.arguments == [json!(path)])
                .unwrap_or_else(|| panic!("missing PPPoE hook {path}"));
            let FileData::Plain { bytes } = &hook.content.as_ref().unwrap().data else {
                panic!("expected literal hook at {path}");
            };
            let script = std::str::from_utf8(bytes).unwrap();
            assert!(
                script.contains(&resolver),
                "{path} points elsewhere: {script}"
            );
        }
    }
}

#[test]
fn resolver_file_conflicts_and_router_only_options_fail_at_build() {
    let workspace = TempDir::new().unwrap();
    for (options, diagnostic) in [
        (
            r#"resolv_file: "/run/dynamic-dns.conf", upstreams: "192.0.2.53""#,
            "resolv_file",
        ),
        (r#"resolv_file: "dynamic-dns.conf""#, "resolv_file"),
        (r#"resolv_file: "/run/dns\nno-resolv""#, "resolv_file"),
        ("dhcp_authoritative: false", "dhcp_authoritative"),
        (r#"domain_search: "lan""#, "domain_search"),
        ("cache_size: -1", "cache_size"),
    ] {
        put(
            workspace.path(),
            "hosts/lab.rb",
            &format!("{USE}, {options}"),
        );
        let error = evaluate(workspace.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
}

#[test]
fn wildcard_and_explicit_interfaces_select_matching_links() {
    let temp = TempDir::new().unwrap();
    let router = |binding: &str| {
        format!(
            "{USE}, role: :router, pools: {{home: {{{binding} ipv4: {V4}, ipv6: {{prefix: :interface, mode: :stateless}}}}}}"
        )
    };
    let items = build(temp.path(), &router(""));
    let raw = config(&items);
    assert_eq!(
        raw,
        config(&build(temp.path(), &router("interface: :\"*\",")))
    );
    assert_eq!(raw, config(&build(temp.path(), &router("interface: nil,"))));
    for line in [
        "local-service=net",
        "enable-ra",
        "dhcp-range=192.168.10.100,192.168.10.199,255.255.255.0",
        "dhcp-host=02:00:00:00:00:20,192.168.10.20",
        "dhcp-range=::,constructor:*,ra-stateless,64",
    ] {
        assert!(raw.lines().any(|s| s == line), "{line}: {raw}");
    }
    assert!(!raw.lines().any(|s| s.starts_with("interface=")));
    let named = build(temp.path(), &router("interface: 'br0',"));
    let raw = config(&named);
    for fragment in [
        "interface=br0",
        "dhcp-range=tag:br0,192.168.10.100",
        "constructor:br0",
        "dhcp-host=tag:br0,02:00:00:00:00:20",
    ] {
        assert!(raw.contains(fragment), "{fragment}: {raw}");
    }
}

#[test]
fn dns_and_named_pools_merge_and_withdraw_across_features() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    put(
        root,
        "features/base.rb",
        &format!(
            "{USE}, pools: {{old: {{ipv4: {V4}}}, retained: {{interface: 'eth2', ipv6: {{prefix: :interface, mode: :stateful, start: '::10', end: '::90'}}}}}}, hosts: {{'old.test' => '192.0.2.7'}}"
        ),
    );
    let items = build(
        root,
        &format!(
            "use_feature 'base'\n{USE}, role: :router, package: nil, pools: {{old: nil, lan: {{interface: 'eth1', ipv6: {{prefix: :interface, mode: :ra_only}}}}, wildcard: {{ipv4: {{subnet: '10.0.0.0/24', start: '10.0.0.1', end: '10.0.0.2'}}}}}}, hosts: {{'old.test' => nil, 'lan.test' => ['fd01::2','192.0.2.2']}}, upstreams: '192.0.2.53', forward_zones: {{'corp.test' => 'fd01::53'}}, extra_config: ['# note', 'local-ttl=99']"
        ),
    );
    let raw = config(&items);
    for fragment in [
        "no-resolv",
        "server=192.0.2.53",
        "server=/corp.test/fd01::53",
        "host-record=lan.test,192.0.2.2",
        "fd01::2",
        "dhcp-range=tag:eth1,::,constructor:eth1,ra-only,64",
        "::10,::90,constructor:eth2,64",
        "local-service=net",
    ] {
        assert!(raw.contains(fragment), "{fragment}: {raw}");
    }
    assert!(!raw.contains("192.168.10.") && !raw.contains("old.test"));
    assert!(raw.ends_with("# note\nlocal-ttl=99\n"));
    assert!(!items.iter().any(|d| d.kind == "packages"));
}

#[test]
fn invalid_roles_pools_and_escape_directives_are_rejected() {
    let temp = TempDir::new().unwrap();
    for (opts, why) in [
        ("package: 'other'", "package"),
        ("role: :other", "role"),
        ("pools: nil", "pools"),
        ("role: :router, interfaces: nil", "interfaces"),
        ("role: :router", "pools"),
        ("interfaces: []", "interfaces"),
        ("interfaces: '*'", "interfaces"),
        ("hosts: {'invalid/name'=>'1.2.3.4'}", "hosts"),
        ("upstreams: 'host.test'", "upstreams"),
        ("forward_zones: {'corp' => []}", "forward_zones"),
        ("extra_config: 'conf-script=/tmp/script'", "extra_config"),
        ("extra_config: 'local-ttl=30\\ninterface=*'", "extra_config"),
        ("role: :router, pools: {x: {}}", "pools"),
        (
            "role: :router, pools: {x: {ipv4: {subnet: '10.1.0.0/24', start: '10.1.2.4', end: '10.1.2.7'}}}",
            "ipv4",
        ),
        (
            "role: :router, pools: {x: {ipv6: {prefix: 'fd00::/56', mode: :ra_only}}}",
            "ipv6",
        ),
        (
            "role: :router, pools: {x: {ipv6: {prefix: :interface, mode: :stateful, start: 'fd00::4', end: 'fd00::5'}}}",
            "ipv6",
        ),
        (
            "role: :router, pools: {x: {ipv6: {prefix: :interface, mode: :ra_only, start: nil}}}",
            "ipv6",
        ),
    ] {
        put(temp.path(), "hosts/lab.rb", &format!("{USE}, {opts}"));
        let error = evaluate(temp.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(why), "{opts}: {error}");
    }
}

#[test]
fn address_ranges_and_reservations_are_checked_across_applicable_pools() {
    let temp = TempDir::new().unwrap();
    let v4 = "{subnet: '10.0.0.0/24', start: '10.0.0.80', end: '10.0.0.90'}";
    let pools =
        |a: &str, b: &str| format!("{USE}, role: :router, pools: {{a: {{{a}}}, b: {{{b}}}}}");
    let a = format!("interface: 'br0', ipv4: {v4}");
    let b = format!("interface: 'br1', ipv4: {v4}");
    let scoped = build(temp.path(), &pools(&a, &b));
    assert!(config(&scoped).contains("dhcp-range=tag:br1,10.0.0.80"));
    for (a,b,why) in [
        (a,format!("ipv4: {v4}"),"overlapping ipv4"),
        (format!("ipv4: {V4}"),format!("ipv4: {V4}"),"reserved address"),
        ("interface: 'br0', ipv6: {prefix: 'fd01::/64', mode: :stateful, start: 'fd01::11', end: 'fd01::20'}".into(),
         "interface: 'br0', ipv6: {prefix: 'fd01::/64', mode: :stateful, start: 'fd01::20', end: 'fd01::30'}".into(),"overlapping ipv6"),
        ("ipv6: {prefix: :interface, mode: :ra_only}".into(),
         "interface: 'br0', ipv6: {prefix: :interface, mode: :stateless}".into(),"overlapping ipv6"),
    ] {
        put(temp.path(), "hosts/lab.rb", &pools(&a,&b));
        let error=evaluate(temp.path(),"lab").unwrap_err().to_string();
        assert!(error.contains(why),"{why}: {error}");
    }
}

#[test]
fn malformed_networks_addresses_and_unknown_nested_fields_fail_at_build() {
    let temp = TempDir::new().unwrap();
    for pool in [
        "interface: false, ipv4: {}",
        "interface: 'bad,tag', ipv4: {}",
        "ipv4: {subnet: '10.0.0.1/24', start: '10.0.0.4', end: '10.0.0.9'}",
        "ipv4: {subnet: '10.0.0.0/24', start: '10.0.0.9', end: '10.0.0.4'}",
        "ipv4: {subnet: '10.0.0.0/24', start: '10.0.0.4', end: '10.0.0.255'}",
        "ipv4: {subnet: '10.0.0.0/24', start: '10.0.0.4', end: '10.0.0.9', reservations: {'bad' => '10.0.0.4'}}",
        "ipv4: {subnet: '10.0.0.0/24', start: '10.0.0.4', end: '10.0.0.9', reservations: {'02:00:00:00:00:03' => '10.0.1.4'}}",
        "ipv6: {prefix: 'fd00::/64', mode: :stateful}",
        "ipv6: {prefix: 'fd00::/64', mode: :stateful, start: 'fd00::21', end: 'fd01::30'}",
        "ipv6: {prefix: :interface, mode: :stateful, start: '::', end: '::10'}",
        "ipv6: {prefix: 'fd01::/64', mode: :stateful, start: 'fd01::', end: 'fd01::10'}",
        "ipv6: {prefix: :interface, mode: 'ra_only'}",
        "ipv6: {prefix: :interface, mode: :ra_only, typo: 1}",
        "ipv6: {prefix: '::/64', mode: :ra_only}",
        "ipv6: {prefix: 'ff00::/64', mode: :ra_only}",
    ] {
        put(
            temp.path(),
            "hosts/lab.rb",
            &format!("{USE}, role: :router, pools: {{x: {{{pool}}}}}"),
        );
        let error = evaluate(temp.path(), "lab").unwrap_err().to_string();
        assert!(error.contains("pools"), "{pool}: {error}");
    }
}

#[test]
fn dns_interfaces_and_unordered_maps_render_deterministically() {
    let temp = TempDir::new().unwrap();
    let first = build(
        temp.path(),
        &format!(
            "{USE}, interfaces: ['eth1','eth0','eth1'], hosts: {{'b.example'=>'10.1.2.3', 'a.example'=>['fd00::1','10.1.2.2']}}"
        ),
    );
    let second = build(
        temp.path(),
        &format!(
            "{USE}, interfaces: ['eth0','eth1'], hosts: {{'a.example'=>['10.1.2.2','fd00:0::1'], 'b.example'=>'10.1.2.3'}}"
        ),
    );
    assert_eq!(config(&first), config(&second));
    assert!(config(&first).contains("interface=eth0\ninterface=eth1\n"));
}

#[test]
fn fixed_and_constructed_ipv6_ranges_must_not_shadow_each_other() {
    let temp = TempDir::new().unwrap();
    for binding in ["interface: 'br0',", ""] {
        let host = format!(
            "{USE}, role: :router, pools: {{fixed: {{{binding} ipv6: {{prefix: 'fd00::/64', mode: :ra_only}}}}, dynamic: {{{binding} ipv6: {{prefix: :interface, mode: :stateless}}}}}}"
        );
        put(temp.path(), "hosts/lab.rb", &host);
        let error = evaluate(temp.path(), "lab").unwrap_err().to_string();
        assert!(error.contains("overlapping ipv6"), "{error}");
    }
}

#[test]
fn host_record_names_must_be_parsed_as_names_by_dnsmasq() {
    let temp = TempDir::new().unwrap();
    let valid = build(
        temp.path(),
        &format!(
            "{USE}, hosts: {{'123' => '192.0.2.20', '192.0.2.10' => '192.0.2.20', '123.example' => '192.0.2.20'}}"
        ),
    );
    for name in ["123.", "192.0.2.10.", "123.example"] {
        assert!(config(&valid).contains(&format!("host-record={name},192.0.2.20")));
    }
}

#[test]
fn named_fixed_prefix_rejects_every_pool_that_widens_the_listeners() {
    let temp = TempDir::new().unwrap();
    for (mode, extra_interface) in [
        ("mode: :ra_only", ""),
        ("mode: :stateless", "interface: nil,"),
        (
            "mode: :stateful, start: 'fd00::10', end: 'fd00::20'",
            "interface: :\"*\",",
        ),
        ("mode: :ra_only", "interface: 'br1',"),
    ] {
        let source = format!(
            "{USE}, role: :router, pools: {{v4: {{{extra_interface} ipv4: {V4}}}, fixed: {{interface: 'br0', ipv6: {{prefix: 'fd00::/64', {mode}}}}}}}"
        );
        put(temp.path(), "hosts/lab.rb", &source);
        let error = evaluate(temp.path(), "lab")
            .expect_err("named fixed prefix is not isolated")
            .to_string();
        for expected in ["fixed IPv6 prefix", "br0", "v4"] {
            assert!(error.contains(expected), "{source}: {error}");
        }
    }
}

#[test]
fn named_fixed_prefix_can_share_one_interface_after_pool_withdrawal() {
    let temp = TempDir::new().unwrap();
    put(
        temp.path(),
        "features/router.rb",
        &format!(
            "{USE}, role: :router, pools: {{wide: {{ipv4: {V4}}}, fixed: {{interface: 'br0', ipv6: {{prefix: 'fd01::/64', mode: :ra_only}}}}}}"
        ),
    );
    let source = format!(
        "use_feature 'router'\n{USE}, pools: {{wide: nil, local: {{interface: 'br0', ipv4: {V4}}}}}"
    );
    let decl = build(temp.path(), &source);
    let raw = config(&decl);
    assert_eq!(
        raw.lines()
            .filter(|l| l.starts_with("interface="))
            .collect::<Vec<_>>(),
        ["interface=br0"]
    );
    assert!(raw.contains("dhcp-range=tag:br0,fd01::,ra-only,64"));
}

#[test]
fn wildcard_fixed_prefix_can_coexist_with_an_interface_specific_pool() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let host = |binding: &str| {
        format!(
            "{USE}, role: :router, pools: {{fixed: {{{binding} ipv6: {{prefix: 'fd10::/64', mode: :stateful, start: 'fd10::20', end: 'fd10::30'}}}}, other: {{interface: 'br1', ipv6: {{prefix: :interface, mode: :stateful, start: '::1', end: '::10'}}}}}}"
        )
    };
    let items = build(root, &host(""));
    assert!(config(&items).contains("local-service=net"));
    assert!(config(&items).contains("dhcp-range=fd10::20,fd10::30,64"));
    put(root, "hosts/lab.rb", &host("interface: 'br0',"));
    let error = evaluate(root, "lab").unwrap_err().to_string();
    assert!(error.contains("fixed IPv6 prefix"), "{error}");
}
