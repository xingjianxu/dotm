#[path = "support/workspace.rs"]
mod test_workspace;

use dotm::build::{self, BuildErrorKind, FileData};
use dotm::bundle::{self, DisksConfig, DisksDisk, DisksMount, DisksPartition};
use tempfile::TempDir;

use test_workspace::put;

fn fixture(host: &str, files: &[(&str, &str)]) -> TempDir {
    let workspace = TempDir::new().unwrap();
    put(workspace.path(), "hosts/lab.rb", host);
    for (path, source) in files {
        put(workspace.path(), path, source);
    }
    workspace
}

fn evaluate(workspace: &TempDir) -> build::Evaluation {
    let evaluation = build::evaluate(workspace.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable, "expected reusable evaluation");
    evaluation
}

fn file_text(evaluation: &build::Evaluation, path: &str) -> String {
    let decl = evaluation
        .declarations
        .iter()
        .find(|d| d.kind == "file" && d.arguments.first().and_then(|v| v.as_str()) == Some(path))
        .unwrap_or_else(|| panic!("missing file declaration for {path}"));
    let content = decl.content.as_ref().expect("file declaration has content");
    match &content.data {
        FileData::Plain { bytes } => String::from_utf8(bytes.clone()).unwrap(),
        FileData::Sensitive { fragments } => {
            let mut out = String::new();
            for fragment in fragments {
                match fragment {
                    build::FileFragment::Literal { bytes } => {
                        out.push_str(&String::from_utf8(bytes.clone()).unwrap());
                    }
                    build::FileFragment::Secret { item, .. } => {
                        out.push_str(&format!("<SECRET:{}>", item.name));
                    }
                }
            }
            out
        }
    }
}

fn has_file(evaluation: &build::Evaluation, path: &str) -> bool {
    evaluation
        .declarations
        .iter()
        .any(|d| d.kind == "file" && d.arguments.first().and_then(|v| v.as_str()) == Some(path))
}

fn rejects(host: &str, files: &[(&str, &str)], expected: &[&str]) {
    let workspace = fixture(host, files);
    let error = build::evaluate(workspace.path(), "lab").unwrap_err();
    assert_eq!(error.kind, BuildErrorKind::Ruby, "{error}");
    let message = error.to_string();
    for part in expected {
        assert!(
            message.contains(part),
            "unexpected error:\n{message}\nmissing: {part:?}"
        );
    }
}

#[test]
fn delayed_network_checks_identify_the_callers_of_a_nested_feature() {
    for (network, message) in [
        ("lan :home", "must specify an interface"),
        (
            "lan(:home, interface: 'eth0') { internet_via :missing }",
            "internet_via references undeclared network",
        ),
        (
            "endpoint :box, '192.0.2.1', via: :missing",
            "references undeclared network via:",
        ),
    ] {
        rejects(
            "dsl 2\nuse_feature 'router'",
            &[
                ("features/router.rb", "use_feature 'lan'"),
                ("features/lan.rb", &format!("networks do\n  {network}\nend")),
            ],
            &[
                message,
                "features/lan.rb:2",
                "features/router.rb:1",
                "hosts/lab.rb:2",
            ],
        );
    }
}

#[test]
fn workstation_dhcp_and_static_dns_uses_networkmanager_without_dnsmasq() {
    let workspace = fixture(
        r#"
networks do
  ethernet :eth0, interface: "enp3s0" do
    ipv4 :dhcp, ignore_auto_dns: true
    ipv6 :auto
  end

  dns do
    nameservers "223.5.5.5", "114.114.114.114"
  end
end
"#,
        &[],
    );
    let eval = evaluate(&workspace);
    let nm = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-eth0.nmconnection",
    );
    assert!(nm.contains("id=eth0\n"), "{nm}");
    assert!(nm.contains("interface-name=enp3s0\n"), "{nm}");
    assert!(
        nm.contains("[ipv4]\nmethod=auto\nignore-auto-dns=true\n"),
        "{nm}"
    );
    assert!(nm.contains("[ipv6]\nmethod=auto\n"), "{nm}");

    let dns_conf = file_text(&eval, "/etc/NetworkManager/conf.d/50-dotm-static-dns.conf");
    assert!(dns_conf.contains("dns=none\n"), "{dns_conf}");
    assert!(dns_conf.contains("systemd-resolved=false\n"), "{dns_conf}");

    let resolv = file_text(&eval, "/etc/resolv.conf");
    assert!(resolv.contains("nameserver 223.5.5.5\n"), "{resolv}");
    assert!(resolv.contains("nameserver 114.114.114.114\n"), "{resolv}");

    assert!(!has_file(&eval, "/etc/dnsmasq.conf"));
}

#[test]
fn static_multi_address_endpoint_and_net_queries_work_everywhere() {
    let workspace = fixture(
        r##"
networks do
  endpoint :onu, "192.168.1.1", via: :wan

  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24", name: :main, primary: true
    address "10.20.30.1/24", name: :vpro
    address "fd00:10::1/64", name: :ula
    route "10.99.0.0/16", via: "192.168.10.254", metric: 200
  end

  wan :wan, interface: "enp1s0" do
    ipv4 :manual
    address "192.168.1.2/24"
    gateway "192.168.1.1"
    ipv6 :disabled
  end
end

iface = net(:lan).interface
raise unless iface.instance_of?(String) && iface == "enp2s0" && iface.frozen?

v4 = net(:lan).ipv4
raise unless v4.address == "192.168.10.1"
raise unless v4.cidr == "192.168.10.1/24"
raise unless v4.subnet == "192.168.10.0/24"
raise unless v4.network == "192.168.10.0"
raise unless v4.netmask == "255.255.255.0"
raise unless v4.broadcast == "192.168.10.255"
raise unless v4.prefix == 24
raise unless v4.host(50) == "192.168.10.50"

v6 = net(:lan).ipv6
raise unless v6.address == "fd00:10::1"
raise unless v6.subnet == "fd00:10::/64"
raise unless v6.prefix == 64
raise unless v6.host(16) == "fd00:10::10"

vpro = net(:lan).addresses.vpro
raise unless vpro.cidr == "10.20.30.1/24"
raise unless net(:lan).addresses[:vpro].subnet == "10.20.30.0/24"
raise unless net(:onu).address == "192.168.1.1"
raise unless net(:onu).via == :wan

# Works as Hash keys and string interpolation.
map = {net(:lan).interface => "#{net(:lan).ipv4.subnet}|#{net(:onu).address}"}
raise unless map["enp2s0"] == "192.168.10.0/24|192.168.1.1"

file "/etc/net-summary.txt", content: template("net-summary.erb")
"##,
        &[(
            "hosts/lab/net-summary.erb",
            "lan=<%= net(:lan).interface %> subnet=<%= net(:lan).ipv4.subnet %> vpro=<%= net(:lan).addresses.vpro.cidr %> onu=<%= net(:onu).address %>\n",
        )],
    );
    let eval = evaluate(&workspace);
    assert_eq!(
        file_text(&eval, "/etc/net-summary.txt"),
        "lan=enp2s0 subnet=192.168.10.0/24 vpro=10.20.30.1/24 onu=192.168.1.1\n"
    );

    let lan = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-lan.nmconnection",
    );
    assert!(lan.contains("address1=192.168.10.1/24\n"), "{lan}");
    assert!(lan.contains("address2=10.20.30.1/24\n"), "{lan}");
    assert!(
        lan.contains("route1=10.99.0.0/16,192.168.10.254,200\n"),
        "{lan}"
    );
    assert!(
        lan.contains("[ipv6]\nmethod=manual\naddress1=fd00:10::1/64\n"),
        "{lan}"
    );

    let wan = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-wan.nmconnection",
    );
    assert!(wan.contains("gateway=192.168.1.1\n"), "{wan}");
    assert!(wan.contains("[ipv6]\nmethod=disabled\n"), "{wan}");
}

#[test]
fn merges_across_include_file_and_feature_and_host_use_module_overrides() {
    let workspace = fixture(
        r#"
use_feature "corp_net"
include_file "extra_net.rb"

use_module "network/networkmanager",
  connections: {
    lan: {
      type: :ethernet,
      interface: "enp2s0",
      ipv4: {method: :manual, addresses: ["192.168.50.1/24"]}
    }
  },
  static_nameservers: ["1.1.1.1"]
"#,
        &[
            (
                "features/corp_net.rb",
                r#"
scope :system
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  dns do
    nameservers "223.5.5.5"
  end
end
"#,
            ),
            (
                "extra_net.rb",
                r#"
networks do
  ethernet :mgmt, interface: "enp4s0" do
    ipv4 :dhcp
  end
end
"#,
            ),
        ],
    );
    let eval = evaluate(&workspace);
    let lan = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-lan.nmconnection",
    );
    assert!(lan.contains("address1=192.168.50.1/24\n"), "{lan}");

    let mgmt = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-mgmt.nmconnection",
    );
    assert!(mgmt.contains("interface-name=enp4s0\n"), "{mgmt}");

    let resolv = file_text(&eval, "/etc/resolv.conf");
    assert!(resolv.contains("nameserver 1.1.1.1\n"), "{resolv}");
    assert!(!resolv.contains("223.5.5.5"), "{resolv}");
}

#[test]
fn for_user_warns_and_evaluates_in_system_scope() {
    let workspace = fixture(
        r#"
default_user "alice"
for_user "alice" do
  networks do
    ethernet :eth0, interface: "enp3s0" do
      ipv4 :dhcp
    end
  end
end
"#,
        &[],
    );
    let eval = evaluate(&workspace);
    let logs = String::from_utf8_lossy(&eval.logs);
    assert!(logs.contains("warning:"), "{logs}");
    assert!(logs.contains("ignoring for_user \"alice\""), "{logs}");
    assert!(has_file(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-eth0.nmconnection"
    ));
}

#[test]
fn install_mode_records_networks_connections() {
    let workspace = fixture(
        r#"
default_user "alice"
networks do
  ethernet :eth0, interface: "enp3s0" do
    ipv4 :manual
    address "192.168.10.2/24"
    gateway "192.168.10.1"
  end
end
"#,
        &[],
    );
    let disks = DisksConfig {
        disks: vec![DisksDisk {
            name: "main".to_owned(),
            is_system_disk: true,
            partitions: vec![
                DisksPartition {
                    name: "efi".to_owned(),
                    fs: "vfat".to_owned(),
                    label: Some("EFI".to_owned()),
                    fslabel: Some("EFI".to_owned()),
                    mounts: vec![DisksMount {
                        path: Some("/boot".to_owned()),
                        subvol: None,
                        options: vec!["umask=0077".to_owned()],
                        directories: Vec::new(),
                    }],
                },
                DisksPartition {
                    name: "root".to_owned(),
                    fs: "ext4".to_owned(),
                    label: Some("root".to_owned()),
                    fslabel: Some("root".to_owned()),
                    mounts: vec![DisksMount {
                        path: Some("/".to_owned()),
                        subvol: None,
                        options: vec!["defaults".to_owned()],
                        directories: Vec::new(),
                    }],
                },
            ],
        }],
        source: build::SourceLocation {
            path: "hosts/lab.rb".to_owned(),
            line: 1,
            builtin: false,
        },
    };
    let installed = bundle::encode_installation(workspace.path(), "lab", &disks).unwrap();
    let eth0 = installed
        .connections
        .get("eth0")
        .expect("eth0 recorded in install_connections");
    assert_eq!(eth0["interface"], "enp3s0");
    assert_eq!(eth0["ipv4"]["method"], "manual");
    assert_eq!(eth0["ipv4"]["addresses"][0], "192.168.10.2/24");
}

#[test]
fn rejects_invalid_declarations_and_diagnostics_locate_source() {
    // networks inside module is forbidden
    rejects(
        r#"use_module "@/bad""#,
        &[(
            "modules/bad.rb",
            "networks do\n  ethernet :e, interface: \"eth0\"\nend\n",
        )],
        &["modules/bad.rb:1", "not available inside modules"],
    );

    // duplicate interface across networks
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0" do
    address "10.0.0.1/24"
  end
  wan :b, interface: "enp1s0" do
    ipv4 :dhcp
  end
end
"#,
        &[],
        &["shares interface \"enp1s0\""],
    );

    // kind conflict on same logical name
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0"
  wan :a, interface: "enp1s0"
end
"#,
        &[],
        &["conflicts with :lan"],
    );

    // invalid CIDR and interface
    rejects(
        r#"
networks do
  lan :a, interface: "lo" do
    address "192.168.1.1/24"
  end
end
"#,
        &[],
        &["Linux interface name"],
    );
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0" do
    address "not-a-cidr"
  end
end
"#,
        &[],
        &["CIDR address"],
    );

    // reading via net() then mutating in later block
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0" do
    address "192.168.1.1/24"
  end
end
_ = net(:a).ipv4.subnet
networks do
  lan :a do
    address "192.168.2.1/24", primary: true
  end
end
"#,
        &[],
        &["changed after being read via net()"],
    );

    // ipv4 :disabled with address
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0" do
    ipv4 :disabled
    address "192.168.1.1/24"
  end
end
"#,
        &[],
        &["cannot combine ipv4 :disabled"],
    );

    // duplicate named address and multiple primary
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0" do
    address "192.168.1.1/24", name: :main
    address "192.168.2.1/24", name: :main
  end
end
"#,
        &[],
        &["repeats address name :main"],
    );
    rejects(
        r#"
networks do
  lan :a, interface: "enp1s0" do
    address "192.168.1.1/24", primary: true
    address "192.168.2.1/24", primary: true
  end
end
"#,
        &[],
        &["multiple primary ipv4 addresses"],
    );

    // undeclared endpoint via:
    rejects(
        r#"
networks do
  endpoint :onu, "192.168.1.1", via: :missing
end
"#,
        &[],
        &["undeclared network via: :missing"],
    );

    // more than 3 nameservers
    rejects(
        r#"
networks do
  dns do
    nameservers "1.1.1.1", "8.8.8.8", "9.9.9.9", "223.5.5.5"
  end
end
"#,
        &[],
        &["up to three distinct nameservers"],
    );
}

#[test]
fn router_full_stack_dhcp_ra_pppoe_pd_dns_upstream_and_sysctl() {
    let workspace = fixture(
        r#"
include_file "pppoe.rb"

networks do
  router

  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..220, lease: "24h" do
      reservation "AA:BB:CC:DD:EE:01", 60, hostname: "nas"
      reservation "aa:bb:cc:dd:ee:02", "192.168.10.61", hostname: "ap"
    end
    ra :stateless
  end

  wan :wan, interface: "enp1s0"

  dns do
    nameservers "127.0.0.1"
    upstream :isp
    domain "home.arpa"
    search "home.arpa", "lab.arpa"
    hosts "router.home.arpa" => "192.168.10.1"
    forward_zones "corp.example" => "10.0.0.53"
  end
end
"#,
        &[(
            "pppoe.rb",
            r#"
networks do
  pppoe :isp, over: :wan do
    username_secret "isp/user.age"
    password_secret "isp/pass.age"
    delegate :lan, subnet_id: 0
  end
end
"#,
        )],
    );
    let eval = evaluate(&workspace);

    // Carrier WAN without addresses defaults to disabled in NM.
    let wan = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-wan.nmconnection",
    );
    assert!(wan.contains("[ipv4]\nmethod=disabled\n"), "{wan}");
    assert!(wan.contains("[ipv6]\nmethod=disabled\n"), "{wan}");

    // LAN keeps IPv6 :auto so link-local stays enabled for RA/PD.
    let lan = file_text(
        &eval,
        "/etc/NetworkManager/system-connections/50-dotm-lan.nmconnection",
    );
    assert!(lan.contains("address1=192.168.10.1/24\n"), "{lan}");
    assert!(lan.contains("[ipv6]\nmethod=auto\n"), "{lan}");

    // PPPoE peer uses file DNS and delegates prefix to enp2s0.
    let peer_decl = eval
        .declarations
        .iter()
        .find(|d| {
            d.kind == "file"
                && d.arguments.first().and_then(|v| v.as_str()) == Some("/etc/ppp/peers/isp")
        })
        .expect("missing /etc/ppp/peers/isp");
    match &peer_decl.content.as_ref().unwrap().data {
        FileData::Sensitive { fragments } => {
            let names: Vec<_> = fragments
                .iter()
                .filter_map(|f| match f {
                    build::FileFragment::Secret { item, .. } => Some(item.name.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(names, vec!["isp/user.age", "isp/pass.age"]);
        }
        other => panic!("expected sensitive pppoe peer file, got {other:?}"),
    }
    let pd = file_text(&eval, "/etc/ppp/dotm-isp-pd.conf");
    assert!(pd.contains("ia_pd 1 enp2s0/0/64/1\n"), "{pd}");

    // dnsmasq receives module_output(:dns_resolv_file), DHCP pool, reservations, RA and DNS rules.
    let dnsmasq = file_text(&eval, "/etc/dnsmasq.conf");
    assert!(dnsmasq.contains("interface=enp2s0\n"), "{dnsmasq}");
    assert!(dnsmasq.contains("dhcp-authoritative\n"), "{dnsmasq}");
    assert!(dnsmasq.contains("enable-ra\n"), "{dnsmasq}");
    assert!(
        dnsmasq.contains("dhcp-range=tag:enp2s0,192.168.10.50,192.168.10.220,255.255.255.0,24h\n"),
        "{dnsmasq}"
    );
    assert!(
        dnsmasq.contains("dhcp-host=tag:enp2s0,aa:bb:cc:dd:ee:01,192.168.10.60,nas\n"),
        "{dnsmasq}"
    );
    assert!(
        dnsmasq.contains("dhcp-host=tag:enp2s0,aa:bb:cc:dd:ee:02,192.168.10.61,ap\n"),
        "{dnsmasq}"
    );
    assert!(dnsmasq.contains("ra-stateless,64\n"), "{dnsmasq}");
    assert!(
        dnsmasq.contains("resolv-file=/run/dotm-isp-dns.conf\n"),
        "{dnsmasq}"
    );
    assert!(dnsmasq.contains("domain=home.arpa\n"), "{dnsmasq}");
    assert!(
        dnsmasq.contains("dhcp-option=option:domain-search,home.arpa,lab.arpa\n"),
        "{dnsmasq}"
    );
    assert!(
        dnsmasq.contains("host-record=router.home.arpa,192.168.10.1\n"),
        "{dnsmasq}"
    );
    assert!(
        dnsmasq.contains("server=/corp.example/10.0.0.53\n"),
        "{dnsmasq}"
    );

    // sysctl enables IPv4/IPv6 forwarding, disables LAN redirects, and sets PPP accept_ra=2.
    let sysctl = file_text(&eval, "/etc/sysctl.d/60-dotm-system.conf");
    assert!(sysctl.contains("net.ipv4.ip_forward = 1\n"), "{sysctl}");
    assert!(
        sysctl.contains("net.ipv4.conf.all.send_redirects = 0\n"),
        "{sysctl}"
    );
    assert!(
        sysctl.contains("net.ipv4.conf.enp2s0.send_redirects = 0\n"),
        "{sysctl}"
    );
    assert!(
        sysctl.contains("net.ipv6.conf.all.forwarding = 1\n"),
        "{sysctl}"
    );
    assert!(
        sysctl.contains("net.ipv6.conf.ppp0.accept_ra = 2\n"),
        "{sysctl}"
    );
}

#[test]
fn wan_nested_pppoe_matches_standalone_and_order_is_independent() {
    let workspace = fixture(
        r#"
networks do
  dns do
    upstream :internet
  end

  lan :lan, interface: "enp2s0" do
    address "192.168.20.1/24"
    dhcp start: "192.168.20.100", end: "192.168.20.200",
         gateway: "192.168.20.1", dns_servers: ["192.168.20.1"]
    ra :only
  end

  wan :internet, interface: "enp1s0" do
    pppoe do
      username "alice"
      password_secret "isp/pass.age"
    end
  end
end

raise unless net(:internet).interface == "enp1s0"
raise unless net(:internet).ifname == "ppp0"
raise unless net(:internet).pppoe.ifname == "ppp0"
"#,
        &[],
    );
    let eval = evaluate(&workspace);
    let dnsmasq = file_text(&eval, "/etc/dnsmasq.conf");
    assert!(
        dnsmasq.contains("resolv-file=/run/dotm-internet-dns.conf\n"),
        "{dnsmasq}"
    );
    assert!(
        dnsmasq.contains("option:router,192.168.20.1\n"),
        "{dnsmasq}"
    );
    assert!(
        dnsmasq.contains("option:dns-server,192.168.20.1\n"),
        "{dnsmasq}"
    );
    assert!(dnsmasq.contains("ra-only,64\n"), "{dnsmasq}");
}

#[test]
fn host_use_module_dnsmasq_merges_and_precollects_port_before_networks() {
    let workspace = fixture(
        r#"
raise unless port(:dnsmasq) == 53

networks do
  router
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..100
  end
  dns do
    nameservers "223.5.5.5"
  end
end

use_module "network/dnsmasq",
  hosts: {"custom.home.arpa" => "192.168.10.99"}
"#,
        &[],
    );
    let eval = evaluate(&workspace);
    let dnsmasq = file_text(&eval, "/etc/dnsmasq.conf");
    assert!(dnsmasq.contains("server=223.5.5.5\n"), "{dnsmasq}");
    assert!(
        dnsmasq.contains("host-record=custom.home.arpa,192.168.10.99\n"),
        "{dnsmasq}"
    );
}

#[test]
fn rejects_invalid_router_dhcp_pppoe_and_dns_configs() {
    // DHCP range includes gateway
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 1..50
  end
end
"#,
        &[],
        &["includes gateway address 192.168.10.1"],
    );

    // DHCP range includes broadcast
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..255
  end
end
"#,
        &[],
        &["network or broadcast address"],
    );

    // DHCP without static IPv4
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    dhcp 50..100
  end
end
"#,
        &[],
        &["requires a static IPv4 address"],
    );

    // Duplicate MAC reservation
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..100 do
      reservation "aa:bb:cc:dd:ee:01", 10
      reservation "AA:BB:CC:DD:EE:01", 11
    end
  end
end
"#,
        &[],
        &["repeats MAC reservation"],
    );

    // Overlapping DHCP subnets
    rejects(
        r#"
networks do
  lan :a, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..100
  end
  lan :b, interface: "enp3s0" do
    address "192.168.10.2/24"
    dhcp 110..150
  end
end
"#,
        &[],
        &["overlapping DHCP subnets"],
    );

    // Two PPPoE networks on one host
    rejects(
        r#"
networks do
  wan :w1, interface: "enp1s0"
  wan :w2, interface: "enp2s0"
  pppoe :p1, over: :w1 do
    username "a"
    password_secret "a.age"
  end
  pppoe :p2, over: :w2 do
    username "b"
    password_secret "b.age"
  end
end
"#,
        &[],
        &["only one pppoe network is supported per host"],
    );

    // PD requires ipv6: true
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  wan :wan, interface: "enp1s0"
  pppoe :isp, over: :wan do
    username "a"
    password_secret "a.age"
    ipv6 false
    delegate :lan, subnet_id: 0
  end
end
"#,
        &[],
        &["delegate requires ipv6: true"],
    );

    // Duplicate PD subnet_id
    rejects(
        r#"
networks do
  lan :l1, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  lan :l2, interface: "enp3s0" do
    address "192.168.20.1/24"
  end
  wan :wan, interface: "enp1s0"
  pppoe :isp, over: :wan do
    username "a"
    password_secret "a.age"
    delegate :l1, subnet_id: 0
    delegate :l2, subnet_id: 0
  end
end
"#,
        &[],
        &["repeats delegate subnet_id 0"],
    );

    // Loopback DNS loop when dnsmasq has no upstream
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..100
  end
  dns do
    nameservers "127.0.0.1"
  end
end
"#,
        &[],
        &["loopback address while dnsmasq has no upstream"],
    );

    // Undeclared DNS upstream network
    rejects(
        r#"
networks do
  dns do
    upstream :missing
  end
end
"#,
        &[],
        &["must name a declared pppoe network"],
    );
}

#[test]
fn firewall_masquerade_endpoint_forward_and_mss_clamp() {
    let workspace = fixture(
        r#"
networks do
  router

  endpoint :onu, "192.168.1.1", via: :wan

  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..150
    ra :stateless
  end

  wan :wan, interface: "enp1s0" do
    ipv4 :manual
    address "192.168.1.2/24"
    ipv6 :disabled
  end

  pppoe :isp, over: :wan do
    username "alice"
    password_secret "isp/pass.age"
    delegate :lan, subnet_id: 0
  end

  firewall do
    input_policy :drop
    allow_input :ssh, protocol: :tcp, ports: 22, interface: :lan
    masquerade :lan, to: :isp
    masquerade :lan, to: :onu
    forward :lan, to: :isp, ipv6: true
    port_forward :web, from: :isp, protocol: :tcp, port: 8443, to_address: "192.168.10.50", to_port: 443
  end
end
"#,
        &[],
    );
    let eval = evaluate(&workspace);
    let nft = file_text(&eval, "/etc/nftables.conf");
    assert!(
        nft.contains("iifname \"enp2s0\" oifname \"ppp0\" masquerade"),
        "{nft}"
    );
    assert!(
        nft.contains("iifname \"enp2s0\" oifname \"enp1s0\" ip daddr 192.168.1.1 masquerade"),
        "{nft}"
    );
    assert!(
        nft.contains("meta nfproto ipv6 iifname \"enp2s0\" oifname \"ppp0\" ct state new accept"),
        "{nft}"
    );
    assert!(
        nft.contains("iifname \"enp2s0\" tcp dport 22 accept"),
        "{nft}"
    );
    assert!(nft.contains("tcp dport 8443"), "{nft}");
    assert!(nft.contains("oifname \"ppp0\" tcp flags syn"), "{nft}");
}

#[test]
fn internet_via_expands_nat_mss_clamp_dns_upstream_and_ipv6_forward() {
    let workspace = fixture(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..200
    ra :stateless
    internet_via :internet
  end

  wan :internet, interface: "enp1s0" do
    pppoe do
      username "bob"
      password_secret "isp/pass.age"
      delegate :lan, subnet_id: 0
    end
  end
end
"#,
        &[],
    );
    let eval = evaluate(&workspace);
    let nft = file_text(&eval, "/etc/nftables.conf");
    assert!(
        nft.contains("iifname \"enp2s0\" oifname \"ppp0\" masquerade"),
        "{nft}"
    );
    assert!(
        nft.contains("meta nfproto ipv6 iifname \"enp2s0\" oifname \"ppp0\" ct state new accept"),
        "{nft}"
    );
    assert!(nft.contains("oifname \"ppp0\" tcp flags syn"), "{nft}");

    let dnsmasq = file_text(&eval, "/etc/dnsmasq.conf");
    assert!(
        dnsmasq.contains("resolv-file=/run/dotm-internet-dns.conf\n"),
        "{dnsmasq}"
    );
}

#[test]
fn ipv6_accept_skips_only_the_implicit_internet_via_whitelist() {
    let host = r#"
networks do
  lan :lan, interface: "lan0" do
    address "192.168.10.1/24"
    internet_via :isp, ipv6: true
  end
  wan :isp, interface: "wan0" do
    ipv4 :dhcp
  end
  firewall do
    ipv6_forward_policy :accept
    extra_config "add rule inet dotm_filter ipv6_forward_extra counter"
  end
end
"#;
    let nft = file_text(&evaluate(&fixture(host, &[])), "/etc/nftables.conf");
    assert!(
        nft.contains("meta nfproto ipv6 jump ipv6_forward_extra"),
        "{nft}"
    );
    assert!(nft.contains("add rule inet dotm_filter ipv6_forward_extra counter"));
    assert!(!nft.contains("meta nfproto ipv6 drop"));
    assert!(!nft.contains("meta nfproto ipv6 iifname"));
    assert!(nft.contains("masquerade") && nft.contains("meta nfproto ipv4 drop"));

    for policy in [":accept", ":unmanaged"] {
        rejects(
            &host.replace(
                "ipv6_forward_policy :accept",
                &format!("ipv6_forward_policy {policy}\n    forward :lan, to: :isp, ipv6: true"),
            ),
            &[],
            &["firewall ipv6 forward requires ipv6_forward_policy: :drop"],
        );
    }
    rejects(
        "networks { firewall { ipv6_forward_policy :allow } }",
        &[],
        &["ipv6_forward_policy must be :accept, :drop or :unmanaged"],
    );
    rejects(
        "networks { firewall { role :host; ipv6_forward_policy :accept } }",
        &[],
        &["ipv6_forward_policy requires role :gateway"],
    );
}

#[test]
fn explicit_policy_authorization_and_host_nftables_override() {
    // Declaring lan/wan without firewall or internet_via does NOT enable nftables forwarding.
    let minimal = fixture(
        r#"
networks do
  router
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50..100
  end
  wan :wan, interface: "enp1s0" do
    ipv4 :dhcp
  end
end
"#,
        &[],
    );
    let eval = evaluate(&minimal);
    assert!(!has_file(&eval, "/etc/nftables.conf"));

    // Host use_module "network/nftables" can disable generated mss_clamp or add source_nat.
    let overridden = fixture(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    internet_via :internet
  end
  wan :internet, interface: "enp1s0" do
    pppoe do
      username "bob"
      password_secret "isp/pass.age"
    end
  end
end

use_module "network/nftables", mss_clamp: nil
"#,
        &[],
    );
    let eval = evaluate(&overridden);
    let nft = file_text(&eval, "/etc/nftables.conf");
    assert!(!nft.contains("maxseg size set rt mtu"), "{nft}");
    assert!(
        nft.contains("iifname \"enp2s0\" oifname \"ppp0\" masquerade"),
        "{nft}"
    );
}

#[test]
fn rejects_invalid_firewall_and_policy_conflicts() {
    // same ingress and egress interface
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  firewall do
    masquerade :lan, to: :lan
  end
end
"#,
        &[],
        &["same interface \"enp2s0\""],
    );

    // overlapping NAT rules on same interfaces
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  wan :wan, interface: "enp1s0" do
    ipv4 :dhcp
  end
  firewall do
    masquerade :lan, to: :wan
    masquerade :lan, to: :wan, source: "192.168.10.0/24"
  end
end
"#,
        &[],
        &["masquerade overlaps"],
    );

    // IPv6 forward to PPPoE with ipv6: false
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  wan :wan, interface: "enp1s0"
  pppoe :isp, over: :wan do
    username "a"
    password_secret "a.age"
    ipv6 false
  end
  firewall do
    forward :lan, to: :isp, ipv6: true
  end
end
"#,
        &[],
        &["requires pppoe ipv6: true"],
    );

    // masquerade to IPv6 endpoint
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  wan :wan, interface: "enp1s0" do
    ipv4 :dhcp
  end
  endpoint :v6ep, "2001:db8::1", via: :wan
  firewall do
    masquerade :lan, to: :v6ep
  end
end
"#,
        &[],
        &["IPv6 endpoint :v6ep is not supported"],
    );

    // role :host cannot declare masquerade
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  wan :wan, interface: "enp1s0" do
    ipv4 :dhcp
  end
  firewall do
    role :host
    masquerade :lan, to: :wan
  end
end
"#,
        &[],
        &["role :host cannot declare masquerade"],
    );

    // undeclared internet_via target
    rejects(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    internet_via :missing
  end
end
"#,
        &[],
        &["internet_via references undeclared network :missing"],
    );
}

#[test]
fn ros_full_router_with_easytier_remote_subnets_proxy_dae_and_custom_backend() {
    let workspace = fixture(
        r#"
raise unless port(:dae) == 12345
raise unless port(:easytier_rpc) == (15888..15899).to_a

networks do
  router

  endpoint :onu, "192.168.1.1", via: :wan

  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24", primary: true
    dhcp 50..220, lease: "24h"
    ra :stateless
  end

  wan :wan, interface: "enp1s0" do
    ipv4 :manual
    address "192.168.1.2/24"
    ipv6 :disabled
  end

  pppoe :isp, over: :wan do
    username_secret "isp/user.age"
    password_secret "isp/pass.age"
    delegate :lan, subnet_id: 0
  end

  easytier :pnet do
    interface "et0"
    address "10.144.144.1/24"
    network_name "home-mesh"
    network_key_secret "et/key.age"
    peer "tcp://peer.example:11010"
    listen "tcp://0.0.0.0:11010"
    remote_subnet "10.200.0.0/16", "10.201.0.0/24"
    proxy_network "192.168.10.0/24"
  end

  dns do
    nameservers "127.0.0.1"
    upstream :isp
    domain "home.arpa"
  end

  firewall do
    masquerade :lan, to: :isp
    masquerade :lan, to: :onu
    masquerade :lan, to: :pnet
    forward :lan, to: :isp, ipv6: true
  end

  proxy :dae do
    lan :lan
    wan :auto, :isp
    direct :pnet
    dns :local
  end

  backend "@/custom_obs" do |ctx|
    {
      lan_iface: ctx.net(:lan).interface,
      pnet_subnets: ctx.net(:pnet).subnets.join(",")
    }
  end
end

# Host supplies dae secrets while merging with compiler-generated network/dae.
use_module "network/dae", node_secrets: "dae/node.age"

raise unless net(:pnet).interface == "et0"
raise unless net(:pnet).ipv4.address == "10.144.144.1"
raise unless net(:pnet).remote_subnets == ["10.200.0.0/16", "10.201.0.0/24"]
raise unless net(:pnet).subnets == ["10.144.144.0/24", "10.200.0.0/16", "10.201.0.0/24"]
"#,
        &[(
            "modules/custom_obs.rb",
            r##"scope :system
param :lan_iface, required: true
param :pnet_subnets, required: true
file "/etc/custom-obs.txt", owner: "root", group: "root", mode: 0o644,
  content: "#{params[:lan_iface]}|#{params[:pnet_subnets]}\n"
"##,
        )],
    );
    let eval = evaluate(&workspace);

    let et = file_text(&eval, "/etc/easytier/config.toml");
    assert!(et.contains("dev_name = \"et0\"\n"), "{et}");
    assert!(et.contains("ipv4 = \"10.144.144.1/24\"\n"), "{et}");
    assert!(et.contains("cidr = \"192.168.10.0/24\"\n"), "{et}");

    // masquerade :lan, to: :pnet expanded across direct + 2 remote subnets.
    let nft = file_text(&eval, "/etc/nftables.conf");
    for subnet in ["10.144.144.0/24", "10.200.0.0/16", "10.201.0.0/24"] {
        assert!(
            nft.contains(&format!(
                "iifname \"enp2s0\" oifname \"et0\" ip daddr {subnet} masquerade"
            )),
            "missing NAT for {subnet}:\n{nft}"
        );
    }

    // proxy :dae configured lan, wan, direct.cidrs, dns :local, and merged host node_secrets.
    let dae = file_text(&eval, "/etc/dae/config.dae");
    assert!(dae.contains("lan_interface: 'enp2s0'\n"), "{dae}");
    assert!(dae.contains("wan_interface: 'auto,ppp0'\n"), "{dae}");
    assert!(
        dae.contains("dip(10.144.144.0/24, 10.200.0.0/16, 10.201.0.0/24) -> direct\n"),
        "{dae}"
    );
    assert!(dae.contains("local: 'udp://127.0.0.1:53'\n"), "{dae}");
    assert!(dae.contains("fallback: local\n"), "{dae}");

    // sysctl includes LAN IPv6 forwarding required by dae.
    let sysctl = file_text(&eval, "/etc/sysctl.d/60-dotm-system.conf");
    assert!(
        sysctl.contains("net.ipv6.conf.enp2s0.forwarding = 1\n"),
        "{sysctl}"
    );
    assert!(
        sysctl.contains("net.ipv4.conf.enp2s0.send_redirects = 0\n"),
        "{sysctl}"
    );

    // custom backend received resolved topology via BackendContext#net.
    assert_eq!(
        file_text(&eval, "/etc/custom-obs.txt"),
        "enp2s0|10.144.144.0/24,10.200.0.0/16,10.201.0.0/24\n"
    );
}

#[test]
fn custom_proxy_module_and_easytier_validation() {
    let workspace = fixture(
        r#"
networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
  end
  proxy :custom, module: "@/my_proxy" do
    lan :lan
    direct "10.99.0.0/16"
  end
end
"#,
        &[(
            "modules/my_proxy.rb",
            r##"scope :system
param :lan_interfaces, required: true
param :direct_cidrs, required: true
file "/etc/my-proxy.txt", owner: "root", group: "root", mode: 0o644,
  content: "#{params[:lan_interfaces].join(',')}|#{params[:direct_cidrs].join(',')}\n"
"##,
        )],
    );
    let eval = evaluate(&workspace);
    assert_eq!(
        file_text(&eval, "/etc/my-proxy.txt"),
        "enp2s0|10.99.0.0/16\n"
    );

    // multiple easytier instances rejected
    rejects(
        r#"
networks do
  easytier :a do
    network_name "a"
    network_key_secret "a.age"
    peer "tcp://1.2.3.4:11010"
  end
  easytier :b do
    network_name "b"
    network_key_secret "b.age"
    peer "tcp://1.2.3.4:11011"
  end
end
"#,
        &[],
        &["only one easytier network is supported per host"],
    );
}

#[test]
fn ros_networks_dsl_matches_handwritten_modules_resource_set() {
    let dsl_ws = fixture(
        r#"
networks do
  router
  endpoint :onu, "192.168.1.1", via: :wan
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24", primary: true
    dhcp 50..220, lease: "24h"
    ra :stateless
  end
  wan :wan, interface: "enp1s0" do
    ipv4 :manual
    address "192.168.1.2/24"
    ipv6 :disabled
  end
  pppoe :isp, over: :wan do
    username_secret "isp/user.age"
    password_secret "isp/pass.age"
    delegate :lan, subnet_id: 0
  end
  easytier :pnet do
    interface "et0"
    address "10.144.144.1/24"
    network_name "home-mesh"
    network_key_secret "et/key.age"
    peer "tcp://peer.example:11010"
    remote_subnet "10.200.0.0/16"
  end
  dns do
    nameservers "127.0.0.1"
    upstream :isp
    domain "home.arpa"
  end
  firewall do
    masquerade :lan, to: :isp
    masquerade :lan, to: :onu
    masquerade :lan, to: :pnet
    forward :lan, to: :isp, ipv6: true
  end
  proxy :dae do
    lan :lan
    wan :auto, :isp
    direct :pnet
    dns :local
    node_secrets "dae/node.age"
  end
end
"#,
        &[],
    );

    let legacy_ws = fixture(
        r#"
use_module "network/networkmanager",
  connections: {
    lan: {type: :ethernet, interface: "enp2s0", ipv4: {method: :manual, addresses: ["192.168.10.1/24"]}, ipv6: {method: :auto}},
    wan: {type: :ethernet, interface: "enp1s0", ipv4: {method: :manual, addresses: ["192.168.1.2/24"]}, ipv6: {method: :disabled}}
  },
  static_nameservers: ["127.0.0.1"]

use_module "network/pppoe",
  name: "isp",
  interface: "enp1s0",
  ifname: "ppp0",
  username_secret: "isp/user.age",
  password_secret: "isp/pass.age",
  use_peer_dns: :file,
  dhcpv6_pd: {downstream: {"enp2s0" => 0}}

use_module "network/easytier",
  interface: "et0",
  network_name: "home-mesh",
  network_key_secret: "et/key.age",
  ipv4: "10.144.144.1/24",
  peers: ["tcp://peer.example:11010"]

use_module "network/dnsmasq",
  role: :router,
  dhcp_authoritative: true,
  domain: "home.arpa",
  resolv_file: module_output("network/pppoe", :dns_resolv_file),
  pools: {
    lan: {
      interface: "enp2s0",
      ipv4: {subnet: "192.168.10.0/24", start: "192.168.10.50", end: "192.168.10.220", lease_time: "24h"},
      ipv6: {prefix: :interface, mode: :stateless}
    }
  }

use_module "system/base",
  sysctl: {
    "net.ipv4.ip_forward" => true,
    "net.ipv4.conf.all.send_redirects" => false,
    "net/ipv4/conf/enp2s0/send_redirects" => false,
    "net.ipv6.conf.all.forwarding" => true,
    "net/ipv6/conf/ppp0/accept_ra" => 2,
    "net/ipv6/conf/enp2s0/forwarding" => true
  }

use_module "network/nftables",
  role: :gateway,
  input_policy: :unmanaged,
  forward_policy: :drop,
  ipv6_forward_policy: :drop,
  source_nat: {
    lan_to_isp: {in_interface: "enp2s0", out_interface: "ppp0"},
    lan_to_onu: {in_interface: "enp2s0", out_interface: "enp1s0", destination: "192.168.1.1"},
    lan_to_pnet_1: {in_interface: "enp2s0", out_interface: "et0", destination: "10.144.144.0/24"},
    lan_to_pnet_2: {in_interface: "enp2s0", out_interface: "et0", destination: "10.200.0.0/16"}
  },
  ipv6_forward: {
    lan_to_isp_v6: {in_interface: "enp2s0", out_interface: "ppp0"}
  },
  mss_clamp: ["ppp0"]

use_module "network/dae",
  lan_interface: "enp2s0",
  wan_interface: [:auto, "ppp0"],
  direct: {cidrs: ["10.144.144.0/24", "10.200.0.0/16"]},
  dns: {upstreams: {local: "udp://127.0.0.1:53"}, request: {fallback: :local}},
  node_secrets: "dae/node.age"
"#,
        &[],
    );

    let dsl_eval = evaluate(&dsl_ws);
    let legacy_eval = evaluate(&legacy_ws);

    let collect = |eval: &build::Evaluation, kind: &str| {
        let mut items: Vec<String> = eval
            .declarations
            .iter()
            .filter(|d| d.kind == kind)
            .filter_map(|d| {
                d.arguments
                    .first()
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
            })
            .collect();
        items.sort();
        items.dedup();
        items
    };

    assert_eq!(collect(&dsl_eval, "file"), collect(&legacy_eval, "file"));
    assert_eq!(
        collect(&dsl_eval, "packages"),
        collect(&legacy_eval, "packages")
    );
    assert_eq!(
        collect(&dsl_eval, "systemd_unit"),
        collect(&legacy_eval, "systemd_unit")
    );
    assert_eq!(dsl_eval.ports.len(), legacy_eval.ports.len());
    for (a, b) in dsl_eval.ports.iter().zip(legacy_eval.ports.iter()) {
        assert_eq!(a.name, b.name);
        assert_eq!(a.value, b.value);
    }

    for path in [
        "/etc/NetworkManager/system-connections/50-dotm-lan.nmconnection",
        "/etc/NetworkManager/system-connections/50-dotm-wan.nmconnection",
        "/etc/ppp/peers/isp",
        "/etc/ppp/dotm-isp-pd.conf",
        "/etc/easytier/config.toml",
        "/etc/dnsmasq.conf",
        "/etc/sysctl.d/60-dotm-system.conf",
        "/etc/nftables.conf",
        "/etc/dae/config.dae",
    ] {
        assert_eq!(
            file_text(&dsl_eval, path),
            file_text(&legacy_eval, path),
            "mismatch on {path}"
        );
    }
}

fn firewall_host(rules: &str) -> String {
    format!(
        r#"networks do
  wan :wan, interface: "enp1s0"
  lan :lan, interface: "enp2s0"
  firewall do
    {rules}
  end
end"#
    )
}

#[test]
fn forwarding_restrictions_survive_compilation_or_fail_at_the_rule() {
    let fields = [
        r#", destination: "2001:db8::a""#,
        ", protocol: :tcp",
        ", ports: 443",
    ];
    for ipv6 in [false, true] {
        for mask in 0..8 {
            let mut rule = format!("forward :wan, to: :lan, ipv6: {ipv6}");
            for (bit, field) in fields.iter().enumerate() {
                if mask & (1 << bit) != 0 {
                    rule.push_str(field);
                }
            }
            let host = firewall_host(&rule);
            if mask != 0 && !(ipv6 && mask == 7) {
                rejects(
                    &host,
                    &[],
                    &[
                        "hosts/lab.rb:5",
                        "firewall forward",
                        "destination",
                        "protocol",
                        "ports",
                    ],
                );
                continue;
            }
            let eval = evaluate(&fixture(&host, &[]));
            let nft = file_text(&eval, "/etc/nftables.conf");
            let fw = &eval.networks.as_ref().unwrap()["firewall"];
            let policy = if ipv6 {
                "ipv6_forward_policy"
            } else {
                "forward_policy"
            };
            assert_eq!(fw[policy], "drop");
            assert_eq!(fw["forwards"][0]["ipv6"], ipv6);
            assert!(
                nft.contains(r#"iifname "enp1s0" oifname "enp2s0""#),
                "{nft}"
            );
            if mask == 7 {
                assert!(
                    nft.contains("ip6 daddr 2001:db8::a tcp dport 443 ct state new accept"),
                    "{nft}"
                );
                assert_eq!(fw["forwards"][0]["ports"], 443);
                assert_eq!(fw["forwards"][0]["protocol"], "tcp");
            }
        }
    }
    for flag in ["false", "true"] {
        rejects(
            &firewall_host(&format!("forward :wan, to: :lan, ipv6: {flag}, ports: nil")),
            &[],
            &["hosts/lab.rb:5", "ports"],
        );
    }
    for option in [
        "input_policy :drop",
        "forward_policy :accept",
        "ipv6_forward_policy :drop",
        "mss_clamp false",
    ] {
        rejects(
            &firewall_host(&format!("role :host\n{option}")),
            &[],
            &["hosts/lab.rb:6", "requires role :gateway"],
        );
    }
}

#[test]
fn firewall_generated_and_explicit_keys_cannot_overwrite_rules() {
    let first = r#"forward :wan, to: :lan, ipv6: true, destination: "2001:db8::a", protocol: :tcp, ports: 443"#;
    let second = first.replace("443", "8443");
    rejects(
        &firewall_host(&format!("{first}\n{second}")),
        &[],
        &["hosts/lab.rb:5", "hosts/lab.rb:6", "name:", "wan_to_lan_v6"],
    );
    for (rule, other) in [
        (
            "allow_input :admin, protocol: :tcp, ports: 22",
            "allow_input :admin, protocol: :tcp, ports: 2222",
        ),
        (
            r#"masquerade :lan, to: :wan, source: "10.0.0.0/24", name: :vpn"#,
            r#"masquerade :lan, to: :wan, source: "10.0.1.0/24", name: :vpn"#,
        ),
        (
            r#"port_forward :web, from: :wan, protocol: :tcp, port: 80, to_address: "10.0.0.1""#,
            r#"port_forward :web, from: :wan, protocol: :tcp, port: 443, to_address: "10.0.0.2""#,
        ),
    ] {
        rejects(
            &firewall_host(&format!("{rule}\n{other}")),
            &[],
            &["hosts/lab.rb:5", "hosts/lab.rb:6", "conflicts"],
        );
    }
    let host = firewall_host(&format!(
        "{first}, name: :a\n{first}, name: :a\n{second}, name: :b"
    ));
    let eval = evaluate(&fixture(&host, &[]));
    let nft = file_text(&eval, "/etc/nftables.conf");
    assert!(
        nft.contains("dport 443 ") && nft.contains("dport 8443 "),
        "{nft}"
    );
    let rules = eval.networks.unwrap()["firewall"]["forwards"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[1]["name"], "b");
}

#[test]
fn dhcp_exclusive_ranges_and_dns_only_declarations_keep_their_meaning() {
    let host = r#"networks do
  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24"
    dhcp 50...100
  end
end"#;
    let eval = evaluate(&fixture(host, &[]));
    let dns = file_text(&eval, "/etc/dnsmasq.conf");
    assert!(dns.contains("192.168.10.50,192.168.10.99"), "{dns}");
    assert_eq!(
        eval.networks.unwrap()["networks"][0]["dhcp"]["end"],
        "192.168.10.99"
    );
    assert_eq!(
        file_text(
            &evaluate(&fixture(&host.replace("...100", "..99"), &[])),
            "/etc/dnsmasq.conf"
        ),
        dns
    );
    rejects(
        &host.replace("...100", "...50"),
        &[],
        &["hosts/lab.rb:4", "empty"],
    );
    for (directive, expected) in [
        (
            r#"hosts "router.home.arpa" => "192.168.1.1""#,
            "host-record=router.home.arpa,192.168.1.1",
        ),
        (
            r#"forward_zones "corp.example" => "10.0.0.53""#,
            "server=/corp.example/10.0.0.53",
        ),
    ] {
        let eval = evaluate(&fixture(
            &format!("networks do\n dns do\n {directive}\n end\nend"),
            &[],
        ));
        assert!(file_text(&eval, "/etc/dnsmasq.conf").contains(expected));
        assert!(
            eval.networks.unwrap()["generated_modules"][0]["site"]
                .as_str()
                .unwrap()
                .contains("hosts/lab.rb:3")
        );
    }
    rejects(
        "networks { dns { search \"home.arpa\" } }",
        &[],
        &["hosts/lab.rb:1", "dns search", ":router"],
    );
    rejects(
        "networks { dns { hosts a: \"10.0.0.1\"\n hosts a: \"10.0.0.2\" } }",
        &[],
        &["hosts/lab.rb:1", "hosts/lab.rb:2", "conflicts"],
    );
}

#[test]
fn network_queries_freeze_the_property_actually_read() {
    let host = r#"networks { lan(:lan, interface: "eth0") { address "192.168.1.1/24", name: :home } }
net(:lan).addresses.to_a
networks { lan(:lan) { address "10.0.0.1/24" } }"#;
    rejects(
        host,
        &[],
        &[
            "hosts/lab.rb:2",
            "hosts/lab.rb:3",
            "changed after being read",
        ],
    );
    evaluate(&fixture(&host.replace(".to_a", "[:home]"), &[]));
    let carrier = r#"wan :internet, interface: "enp1s0""#;
    let peer =
        r#"pppoe(:isp, over: :internet) { username "test"; password_secret "isp/pass.age" }"#;
    for body in [
        format!("{carrier}\n{peer}"),
        format!("{peer}\n{carrier}"),
        format!(
            "{carrier} do\n {}\nend",
            peer.replace("(:isp, over: :internet)", "")
        ),
    ] {
        let host = format!(
            r#"networks do
{body}
end
raise unless net(:internet).interface == "enp1s0" && net(:internet).ifname == "ppp0"
raise unless net(:internet).pppoe.ifname == "ppp0""#
        );
        let eval = evaluate(&fixture(&host, &[]));
        let props = &eval.networks.unwrap()["properties"];
        assert_eq!(props["internet.interface"], "enp1s0");
        assert_eq!(props["internet.ifname"], "ppp0");
    }
    rejects(
        &format!("networks {{ {carrier} }}\nnet(:internet).ifname\nnetworks {{ {peer} }}"),
        &[],
        &[
            "hosts/lab.rb:2",
            "hosts/lab.rb:3",
            "ifname changed after being read",
        ],
    );
}

#[test]
fn firewall_snapshot_only_carries_validated_conditions_even_after_host_withdrawal() {
    for (rule, key, field) in [
        (
            "allow_input :test, protocol: :tcp, ports: 22, source: 'invalid-source'",
            "allow_input",
            "source:",
        ),
        (
            "allow_input :test, protocol: :tcp, ports: 22, interface: '../bad'",
            "allow_input",
            "interface:",
        ),
        (
            "port_forward :test, from: :wan, protocol: :tcp, port: 80, to_address: 'invalid-target'",
            "port_forward",
            "to_address:",
        ),
    ] {
        let host = format!(
            "{}\nuse_module 'network/nftables', {key}: {{test: nil}}",
            firewall_host(rule)
        );
        rejects(&host, &[], &["hosts/lab.rb:5", field]);
    }

    let host = firewall_host(
        "ports = [443, 80, 80]\nallow_input :test, protocol: :tcp, interface: 'lo', ports: ports, source: '192.0.2.8/24'\nports.clear",
    );
    let eval = evaluate(&fixture(&host, &[]));
    let nft = file_text(&eval, "/etc/nftables.conf");
    assert!(
        nft.contains("ip saddr 192.0.2.0/24 tcp dport { 80, 443 }"),
        "{nft}"
    );
    let rule = &eval.networks.unwrap()["firewall"]["allow_inputs"][0];
    assert_eq!(rule["source"], "192.0.2.0/24");
    assert_eq!(rule["ports"], serde_json::json!([80, 443]));
}
