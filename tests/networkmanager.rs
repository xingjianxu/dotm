use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use dotm::build::{Declaration, FileData, FileFragment, evaluate};
use dotm::bundle::{Cache, read_verified};
use serde_json::{Value, json};
use tempfile::TempDir;

const MODULE: &str = "network/networkmanager";
const SERVICE: &str = "NetworkManager.service";

fn put(root: &Path, path: &str, text: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn host(root: &Path, text: &str) {
    put(root, "hosts/lab.rb", text);
}

fn evaluate_host(root: &Path, input: &str) -> Vec<Declaration> {
    host(root, input);
    let evaluation = evaluate(root, "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    evaluation.declarations
}

fn profile_path(name: &str) -> String {
    format!("/etc/NetworkManager/system-connections/50-dotm-{name}.nmconnection")
}

fn profile<'a>(declarations: &'a [Declaration], name: &str) -> &'a Declaration {
    let path = profile_path(name);
    declarations
        .iter()
        .find(|item| item.kind == "file" && item.arguments == [json!(path)])
        .unwrap_or_else(|| panic!("missing connection {name}"))
}

fn plain(file: &Declaration) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain profile");
    };
    std::str::from_utf8(bytes).unwrap()
}

type Keyfile<'a> = BTreeMap<&'a str, BTreeMap<&'a str, &'a str>>;

fn keyfile(text: &str) -> Keyfile<'_> {
    assert!(text.starts_with("# Managed by dotm (builtin/network/networkmanager)\n"));
    let mut sections = Keyfile::new();
    let mut group = "";
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(section) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            assert!(sections.insert(section, BTreeMap::new()).is_none());
            group = section;
            continue;
        }
        let (key, value) = line.split_once('=').expect(line);
        assert!(
            sections
                .get_mut(group)
                .unwrap()
                .insert(key, value)
                .is_none()
        );
    }
    sections
}

fn uuid<'a>(settings: &'a Keyfile<'_>) -> &'a str {
    let value = settings["connection"]["uuid"];
    assert_eq!(value.len(), 36);
    for (index, byte) in value.bytes().enumerate() {
        if [8, 13, 18, 23].contains(&index) {
            assert_eq!(byte, b'-');
        } else {
            assert!(byte.is_ascii_hexdigit());
        }
    }
    value
}

fn watches(action: &Declaration) -> BTreeSet<&str> {
    action.attributes["watch"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| path.as_str().unwrap())
        .collect()
}

#[test]
fn opt_in_static_resolver_is_owned_and_preserves_nameserver_preference() {
    let workspace = TempDir::new().unwrap();
    let declarations = evaluate_host(
        workspace.path(),
        r#"use_module "network/networkmanager", static_nameservers: ["10.0.0.1", "2001:db8::53", "10.0.0.1"]"#,
    );
    let resolver = declarations
        .iter()
        .find(|entry| entry.kind == "file" && entry.arguments == [json!("/etc/resolv.conf")])
        .unwrap();
    assert_eq!(resolver.attributes["mode"], 0o644);
    assert_eq!(resolver.attributes["owner"], "root");
    assert_eq!(
        plain(resolver)
            .lines()
            .filter(|line| line.starts_with("nameserver "))
            .collect::<Vec<_>>(),
        ["nameserver 10.0.0.1", "nameserver 2001:db8::53"]
    );
    let drop_in = declarations
        .iter()
        .find(|entry| {
            entry.kind == "file"
                && entry.arguments[0]
                    .as_str()
                    .is_some_and(|path| path.starts_with("/etc/NetworkManager/conf.d/"))
        })
        .unwrap();
    assert!(drop_in.attributes["validate"].is_array());
    assert_eq!(keyfile(plain(drop_in))["main"]["dns"], "none");
}

#[test]
fn defaults_use_arch_package_and_guarded_service_with_offline_profile_validation() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let empty = evaluate_host(root, "use_module 'network/networkmanager'");
    assert!(
        !empty
            .iter()
            .any(|d| matches!(d.kind.as_str(), "file" | "action"))
    );

    let declarations = evaluate_host(
        root,
        r#"
default_user "alice"
use_module "network/networkmanager", connections: {
  wired: { type: :ethernet, interface: "enp1s0" }
}
"#,
    );
    assert!(
        declarations
            .iter()
            .any(|d| { d.kind == "packages" && d.arguments == [json!("networkmanager")] })
    );
    let unit = declarations
        .iter()
        .find(|d| d.kind == "systemd_unit" && d.arguments == [json!(SERVICE)])
        .unwrap();
    assert_eq!(unit.attributes["scope"], "system");
    assert_eq!(unit.attributes["enabled"], true);
    assert_eq!(unit.attributes["running"], true);
    let guard = unit.attributes["refuse_if_active"].as_array().unwrap();
    for other in [
        "systemd-networkd.service",
        "dhcpcd.service",
        "connman.service",
    ] {
        assert!(guard.contains(&json!(other)), "missing guard for {other}");
    }
    let file = profile(&declarations, "wired");
    assert_eq!(file.target_user, None);
    assert_eq!(file.attributes["owner"], "root");
    assert_eq!(file.attributes["group"], "root");
    assert_eq!(file.attributes["mode"], 0o600);
    assert_eq!(file.attributes["backup"], "hidden");
    let validate = file.attributes["validate"].as_array().unwrap();
    assert!(validate.iter().any(|arg| arg == "%s"));
    let command = validate
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        command.contains("nmcli") && command.contains("--offline") && command.contains("modify")
    );
    let rendered = keyfile(plain(file));
    uuid(&rendered);
    assert_eq!(rendered["connection"]["id"], "wired");
    assert_eq!(rendered["connection"]["interface-name"], "enp1s0");
    assert_eq!(rendered["connection"]["autoconnect"], "true");
    for family in ["ipv4", "ipv6"] {
        assert_eq!(rendered[family]["method"], "auto");
    }
    let actions: Vec<_> = declarations.iter().filter(|d| d.kind == "action").collect();
    assert_eq!(actions.len(), 1);
    assert_eq!(
        watches(actions[0]),
        BTreeSet::from([profile_path("wired").as_str()])
    );
    let command = actions[0].attributes["command"].to_string();
    assert!(
        command.contains("nmcli") && command.contains("reload"),
        "{command}"
    );
    assert!(!command.contains("connection up"), "{command}");

    let info = Cache::at(root.join("cache"))
        .build(root, "lab")
        .unwrap()
        .info;
    let manifest = read_verified(&fs::read(info.path).unwrap(), &info.sha256)
        .unwrap()
        .manifest;
    assert_eq!(manifest.format_version, 2);
    for expected in [
        "file_hidden_backup",
        "file_validate",
        "systemd_unit_refuse_if_active",
    ] {
        assert!(
            manifest
                .required_capabilities
                .iter()
                .any(|cap| cap == expected),
            "missing {expected}"
        );
    }
}

#[test]
fn feature_merges_are_deterministic_and_host_can_override_or_withdraw_by_key() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/lan.rb",
        r#"use_module "network/networkmanager", connections: {
  "wired" => { type: :ethernet, interface: "eno1" },
  retired: { type: :ethernet, interface: "eno2" }
}"#,
    );
    put(
        root,
        "features/backup.rb",
        r#"use_module "network/networkmanager", connections: {
  standby: { interface: "eno3", type: :ethernet, autoconnect: false }
}"#,
    );
    let override_code = r##"
use_module "network/networkmanager",
    package: nil,
    extra_config: ["# site defaults", "metered=1"],
    connections: {
      "wired" => { type: :ethernet, interface: "eno4",
                   extra_config: ["metered=2", "autoconnect-retries=3"] },
      retired: nil
    }
"##;
    let ordered = evaluate_host(
        root,
        &format!("use_feature 'lan'\nuse_feature 'backup'\n{override_code}"),
    );
    let reversed = evaluate_host(
        root,
        &format!("use_feature 'backup'\nuse_feature 'lan'\n{override_code}"),
    );
    assert!(!ordered.iter().any(|d| d.kind == "packages"));
    assert!(
        !ordered
            .iter()
            .any(|d| d.arguments == [json!(profile_path("retired"))])
    );
    for name in ["wired", "standby"] {
        assert_eq!(
            plain(profile(&ordered, name)),
            plain(profile(&reversed, name))
        );
    }
    let wired = keyfile(plain(profile(&ordered, "wired")));
    assert_eq!(wired["connection"]["interface-name"], "eno4");
    assert_eq!(wired["connection"]["metered"], "2");
    assert_eq!(wired["connection"]["autoconnect-retries"], "3");
    let standby = keyfile(plain(profile(&ordered, "standby")));
    assert_eq!(standby["connection"]["autoconnect"], "false");
    assert_eq!(standby["connection"]["metered"], "1");
    assert!(
        ordered
            .iter()
            .filter(|d| d.kind == "action")
            .any(|action| watches(action).contains(profile_path("retired").as_str()))
    );

    let inherited = evaluate_host(root, "use_feature 'lan'");
    let before = keyfile(plain(profile(&inherited, "wired")));
    assert_eq!(uuid(&before), uuid(&wired));
    assert_ne!(uuid(&wired), uuid(&standby));

    put(
        root,
        "features/other.rb",
        "use_module 'network/networkmanager', connections: { 'wired' => {type: :ethernet, interface: 'eno5'} }",
    );
    host(root, "use_feature 'lan'\nuse_feature 'other'");
    let error = evaluate(root, "lab").unwrap_err().to_string();
    assert!(
        error.contains("connections") && error.contains("wired"),
        "{error}"
    );
}

#[test]
fn bond_vlan_bridge_references_and_dual_stack_routing_render_together() {
    let workspace = TempDir::new().unwrap();
    let declarations = evaluate_host(
        workspace.path(),
        r#"
use_module "network/networkmanager", connections: {
  "MainLAN" => {
    type: :bridge, interface: "br0", ports: :TaggedLAN,
    activate: true, autoconnect_priority: 10,
    ipv4: {
      method: :manual, addresses: ["192.0.2.5/24", "192.0.2.6/24", "192.0.2.5/24"],
      gateway: "192.0.2.1", dns: ["192.0.2.53", "192.0.2.54"],
      route_metric: 100, routes: { to: "198.51.100.0/24", via: "192.0.2.9", metric: 60 }
    },
    ipv6: {
      method: :auto, dns: "2001:db8::53", ignore_auto_dns: true,
      never_default: true, route_metric: 200, routes: { to: "2001:db8:1::/64" }
    }
  },
  TaggedLAN: {
    type: :vlan, interface: "bond0.12", parent: "MainBond", vlan_id: 12, autoconnect: false
  },
  "MainBond" => { type: :bond, interface: "bond0", ports: [:a, :b], mode: :active_backup },
  a: { type: :ethernet, interface: "eno1", autoconnect: false },
  b: { type: :ethernet, interface: "eno2", autoconnect: false },
  unrelated: { type: :ethernet, interface: "eno3" }
}
"#,
    );
    let parse = |name| keyfile(plain(profile(&declarations, name)));
    let lan = parse("MainLAN");
    assert_eq!(lan["connection"]["id"], "MainLAN");
    assert_eq!(lan["connection"]["autoconnect-ports"], "1");
    assert_eq!(lan["connection"]["autoconnect-priority"], "10");
    assert_eq!(lan["bridge"]["stp"], "true");
    assert_eq!(lan["ipv4"]["method"], "manual");
    assert_eq!(lan["ipv4"]["address1"], "192.0.2.5/24");
    assert_eq!(lan["ipv4"]["address2"], "192.0.2.6/24");
    assert!(!lan["ipv4"].contains_key("address3"));
    assert_eq!(lan["ipv4"]["gateway"], "192.0.2.1");
    assert_eq!(
        lan["ipv4"]["dns"].trim_end_matches(';'),
        "192.0.2.53;192.0.2.54"
    );
    assert_eq!(lan["ipv4"]["route-metric"], "100");
    assert_eq!(lan["ipv4"]["route1"], "198.51.100.0/24,192.0.2.9,60");
    assert_eq!(lan["ipv6"]["method"], "auto");
    assert_eq!(lan["ipv6"]["dns"].trim_end_matches(';'), "2001:db8::53");
    assert_eq!(lan["ipv6"]["ignore-auto-dns"], "true");
    assert_eq!(lan["ipv6"]["never-default"], "true");
    assert_eq!(lan["ipv6"]["route-metric"], "200");
    assert_eq!(lan["ipv6"]["route1"], "2001:db8:1::/64");

    let bond = parse("MainBond");
    assert_eq!(bond["bond"]["mode"], "active-backup");
    assert_eq!(bond["bond"]["miimon"], "100");
    assert_eq!(bond["ipv4"]["method"], "disabled");
    assert_eq!(bond["ipv6"]["method"], "disabled");
    let vlan = parse("TaggedLAN");
    assert_eq!(vlan["connection"]["id"], "TaggedLAN");
    assert_eq!(bond["connection"]["id"], "MainBond");
    assert_eq!(bond["connection"]["autoconnect-ports"], "1");
    assert_eq!(vlan["connection"]["autoconnect"], "false");
    assert_eq!(vlan["vlan"]["id"], "12");
    assert_eq!(vlan["vlan"]["parent"], uuid(&bond));
    assert_eq!(vlan["connection"]["controller"], uuid(&lan));
    assert_eq!(vlan["connection"]["port-type"], "bridge");
    let activator = declarations
        .iter()
        .filter(|d| d.kind == "action")
        .find(|action| {
            action.attributes["command"]
                .to_string()
                .contains(uuid(&lan))
        })
        .expect("expected activation of the bridge UUID");
    let watch = watches(activator);
    for name in ["MainLAN", "TaggedLAN", "MainBond", "a", "b"] {
        assert!(
            watch.contains(profile_path(name).as_str()),
            "missing dependency {name}"
        );
    }
    assert!(!watch.contains(profile_path("unrelated").as_str()));
    for name in ["a", "b"] {
        let member = parse(name);
        assert_eq!(member["connection"]["controller"], uuid(&bond));
        assert_eq!(member["connection"]["port-type"], "bond");
        assert_eq!(member["connection"]["autoconnect"], "false");
        assert!(!member.contains_key("ipv4") && !member.contains_key("ipv6"));
    }

    let lacp = evaluate_host(
        workspace.path(),
        r#"
use_module "network/networkmanager", connections: {
  port1: { type: :ethernet, interface: "eno1" },
  port2: { type: :ethernet, interface: "eno2" },
  trunk: { type: :bond, interface: "bond0", ports: [:port1, :port2], mode: :lacp }
}
"#,
    );
    assert_eq!(
        keyfile(plain(profile(&lacp, "trunk")))["bond"]["mode"],
        "802.3ad"
    );
}

#[test]
fn wifi_profiles_accept_alternatives_and_emit_only_host_secret_reference() {
    let workspace = TempDir::new().unwrap();
    let declarations = evaluate_host(
        workspace.path(),
        r#"
use_module "network/networkmanager", connections: {
  home: {
    type: :wifi, interface: "wlan0", ssid: "新家 ; 99",
    psk_secret: "@/secrets/wifi.home.age", hidden: true
  },
  guest: { type: :wifi, interface: "wlan0", ssid: "Guest", security: :open }
}
"#,
    );
    let file = profile(&declarations, "home");
    let FileData::Sensitive { fragments } = &file.content.as_ref().unwrap().data else {
        panic!("expected a sensitive Wi-Fi profile");
    };
    let mut rendered = Vec::new();
    let mut secrets = 0;
    for fragment in fragments {
        match fragment {
            FileFragment::Literal { bytes } => rendered.extend_from_slice(bytes),
            FileFragment::Secret { item, format, .. } => {
                assert_eq!(serde_json::to_value(format).unwrap(), "nm_psk");
                assert_eq!(item.name, "secrets/wifi.home.age");
                rendered.extend_from_slice(b"TEST_VALUE");
                secrets += 1;
            }
        }
    }
    assert_eq!(secrets, 1);
    let rendered = keyfile(std::str::from_utf8(&rendered).unwrap());
    let ssid: Vec<u8> = rendered["wifi"]["ssid"]
        .trim_end_matches(';')
        .split(';')
        .map(|byte| byte.parse().unwrap())
        .collect();
    assert_eq!(ssid, "新家 ; 99".as_bytes());
    assert_eq!(rendered["wifi"]["hidden"], "true");
    assert_eq!(rendered["wifi-security"]["key-mgmt"], "wpa-psk");
    assert_eq!(rendered["wifi-security"]["psk"], "TEST_VALUE");
    let guest = keyfile(plain(profile(&declarations, "guest")));
    assert!(!guest.contains_key("wifi-security"));
}

#[test]
fn rejects_invalid_profile_names_topologies_addresses_and_extensions() {
    let workspace = TempDir::new().unwrap();
    let reject = |parameters: &str, expected| {
        host(
            workspace.path(),
            &format!("use_module '{MODULE}', {parameters}"),
        );
        let error = evaluate(workspace.path(), "lab")
            .expect_err(parameters)
            .to_string();
        assert!(
            error
                .to_ascii_lowercase()
                .replace('-', "_")
                .contains(expected),
            "{parameters} should report {expected:?}, got {error}"
        );
    };
    for (parameters, expected) in [
        ("package: 'networkmanager-git'", "package"),
        ("connections: []", "connections"),
        ("connections: { '../lan' => nil }", "connections key"),
        ("connections: { 'lan' => nil, lan: nil }", "lan"),
        ("connections: { LAN: nil, lan: nil }", "lan"),
        ("extra_config: '[wifi-security]'", "extra_config"),
        ("extra_config: 'autoconnect=false'", "extra_config"),
        ("extra_config: 'metered=999'", "metered"),
        ("extra_config: ['metered=1', 'metered=2']", "duplicate"),
    ] {
        reject(parameters, expected);
    }
    for (options, expected) in [
        ("type: 'ethernet', interface: 'eno1'", "type"),
        ("type: :ethernet, interface: 'eth 0'", "interface"),
        ("type: :ethernet, interface: 'eno1', ssid: nil", "ssid"),
        (
            "type: :ethernet, interface: 'eno1', activate: 1",
            "activate",
        ),
        (
            "type: :ethernet, interface: 'eno1', autoconnect_priority: 1000",
            "autoconnect_priority",
        ),
        (
            "type: :ethernet, interface: 'eno1', extra_config: ['psk=plain']",
            "extra_config",
        ),
        ("type: :wifi, ssid: 'a' * 33", "ssid"),
        ("type: :wifi, ssid: 'Home'", "psk_secret"),
        (
            "type: :wifi, ssid: 'Home', security: :open, psk_secret: '@/secrets/key.age'",
            "psk_secret",
        ),
        ("type: :wifi, ssid: 'Home', psk: 'password!'", "psk"),
    ] {
        reject(
            &format!("connections: {{ lan: {{ {options} }} }}"),
            expected,
        );
    }
    for (settings, expected) in [
        ("ipv4: { method: :manual }", "addresses"),
        (
            "ipv4: { method: :manual, addresses: '192.0.2.5/33' }",
            "addresses",
        ),
        (
            "ipv6: { method: :manual, addresses: '192.0.2.5/24' }",
            "addresses",
        ),
        (
            "ipv6: { method: :disabled, dns: '2001:db8::53' }",
            "disabled",
        ),
        (
            "ipv4: { method: :manual, addresses: '192.0.2.5/24',
                     gateway: '192.0.2.1', never_default: true }",
            "gateway",
        ),
        (
            "ipv4: { routes: { to: '198.51.100.0/24', via: '2001:db8::1' } }",
            "via",
        ),
        ("ipv6: { routes: { to: '198.51.100.0/24' } }", "ipv6 routes"),
    ] {
        reject(
            &format!(
                "connections: {{ lan: {{ type: :ethernet, interface: 'eno1', {settings} }} }}"
            ),
            expected,
        );
    }
    for (connections, expected) in [
        (
            "a: { type: :ethernet, interface: 'eno1' },
             b: { type: :ethernet, interface: 'eno1' }",
            "eno1",
        ),
        (
            "lan: { type: :bridge, interface: 'br0', ports: :missing }",
            "missing",
        ),
        (
            "lan: { type: :vlan, interface: 'eth0.4095', parent: :p, vlan_id: 4095 },
             p: { type: :ethernet, interface: 'eth0' }",
            "vlan_id",
        ),
        (
            "lan: { type: :bridge, interface: 'br0', ports: :v },
             v: { type: :vlan, interface: 'br0.1', parent: :lan, vlan_id: 1 }",
            "dependency cycle",
        ),
        (
            "a: { type: :bridge, interface: 'br0', ports: :p },
             b: { type: :bridge, interface: 'br1', ports: :p },
             p: { type: :ethernet, interface: 'eno1' }",
            "belongs to both",
        ),
        (
            "b: { type: :bridge, interface: 'br0', ports: :p },
             p: { type: :ethernet, interface: 'eno1',
                  ipv4: { method: :manual, addresses: '192.0.2.5/24' } }",
            "controller ports",
        ),
    ] {
        reject(&format!("connections: {{ {connections} }}"), expected);
    }
}
