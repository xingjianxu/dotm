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
        other => panic!("unexpected content variant for {path}: {other:?}"),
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
