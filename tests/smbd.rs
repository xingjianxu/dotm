use std::fs;
use std::path::Path;

use dotm::build::{Declaration, evaluate};
use dotm::bundle::{BlobContent, BlobData, Cache, VerifiedBundle, read_verified};
use serde_json::json;
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";
const CONFIG: &str = "/etc/samba/smb.conf";
const WSD: &str = "/etc/conf.d/wsdd";
const WSD_DROPIN: &str = "/etc/systemd/system/wsdd.service.d/50-dotm-config.conf";

fn put(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn build(root: &Path) -> VerifiedBundle {
    assert!(evaluate(root, "lab").unwrap().inputs.reusable);
    let output = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap()
}

fn declaration<'a>(
    bundle: &'a VerifiedBundle,
    kind: &str,
    argument: &str,
) -> &'a Declaration<BlobContent> {
    bundle
        .manifest
        .declarations
        .iter()
        .find(|item| item.kind == kind && item.arguments.contains(&json!(argument)))
        .unwrap_or_else(|| panic!("missing {kind} {argument}"))
}

fn assert_unit(bundle: &VerifiedBundle, unit: &str, enabled: bool) {
    let declaration = declaration(bundle, "systemd_unit", unit);
    assert_eq!(declaration.attributes["enabled"], enabled);
    assert_eq!(declaration.attributes["running"], enabled);
}

fn rendered<'a>(bundle: &'a VerifiedBundle, path: &str) -> &'a str {
    let file = declaration(bundle, "file", path);
    assert_eq!(file.target_user, None);
    let (package_name, service) = match path {
        CONFIG
            if declaration(bundle, "systemd_unit", "nmb.service").attributes["enabled"] == true =>
        {
            ("samba", json!(["smb.service", "nmb.service"]))
        }
        CONFIG => ("samba", json!("smb.service")),
        WSD => ("wsdd", json!("wsdd.service")),
        _ => panic!("unexpected Samba configuration {path}"),
    };
    let package_name = bundle
        .manifest
        .declarations
        .iter()
        .any(|declaration| {
            declaration.kind == "packages" && declaration.arguments.contains(&json!(package_name))
        })
        .then_some(package_name);
    assert_eq!(
        file.attributes["package_config"],
        serde_json::json!({"package": package_name, "service": service})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!file.attributes.contains_key(attribute), "{attribute}");
    }
    let BlobData::Plain { blob } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    let content = std::str::from_utf8(&bundle.blobs[blob]).unwrap();
    assert!(content.starts_with("# Managed by dotm (builtin/network/smbd)\n"));
    content
}

#[test]
fn only_enabled_samba_services_claim_fixed_ports() {
    use dotm::build::{PortStatus, PortValue};
    let root = TempDir::new().unwrap();
    for discovery in ["[]", "[:wsd]", "[:netbios]", "[:wsd, :netbios]"] {
        let options = if discovery == "[]" {
            String::new()
        } else {
            format!(", discovery: {discovery}")
        };
        put(
            root.path(),
            HOST,
            &format!("use_module 'network/smbd'{options}"),
        );
        let result = evaluate(root.path(), "lab").unwrap();
        assert!(result.inputs.reusable);
        let mut expected = vec![("smb", PortValue::Single { port: 445 })];
        if discovery.contains("netbios") {
            expected.push((
                "smb_netbios",
                PortValue::List {
                    ports: vec![137, 138, 139],
                },
            ));
        }
        if discovery.contains("wsd") {
            expected.push((
                "smb_wsd",
                PortValue::List {
                    ports: vec![3702, 5357],
                },
            ));
        }
        assert!(result.ports.iter().all(|p| p.status == PortStatus::Fixed));
        assert_eq!(
            result
                .ports
                .iter()
                .map(|p| (p.name.as_str(), p.value.clone()))
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn defaults_bind_smb_on_all_interfaces_and_leave_name_to_the_target() {
    let root = TempDir::new().unwrap();
    put(root.path(), HOST, "use_module 'network/smbd'\n");
    let bundle = build(root.path());
    let config = rendered(&bundle, CONFIG);
    assert!(config.contains("bind interfaces only = no\n"), "{config}");
    assert!(!config.contains("\ninterfaces = "), "{config}");
    assert!(!config.contains("\nnetbios name = "), "{config}");
    for setting in [
        "workgroup = WORKGROUP",
        "server min protocol = SMB2_02",
        "smb ports = 445",
        "disable netbios = yes",
        "map to guest = Never",
        "server signing = mandatory",
    ] {
        assert!(config.lines().any(|line| line == setting), "{config}");
    }
    assert!(!config.contains("\n[homes]"));
    assert_eq!(
        declaration(&bundle, "file", CONFIG).attributes["validate"],
        json!(["/usr/bin/testparm", "-s", "%s"])
    );
    declaration(&bundle, "packages", "samba");
    assert_unit(&bundle, "smb.service", true);
    assert_eq!(
        declaration(&bundle, "systemd_unit", "smb.service").attributes["try_restart_on"],
        json!([CONFIG])
    );
    assert_unit(&bundle, "wsdd.service", false);
    assert_unit(&bundle, "nmb.service", false);
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| item.kind != "action")
    );
    for absent in [WSD, WSD_DROPIN] {
        assert!(
            bundle
                .manifest
                .declarations
                .iter()
                .all(|item| !item.arguments.contains(&json!(absent))),
            "unexpected declaration for {absent}"
        );
    }
}

#[test]
fn discovery_uses_native_samba_and_passes_names_to_wsdd() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        HOST,
        "use_module 'network/smbd', package: nil, discovery: :wsd\n",
    );
    let bundle = build(root.path());
    let wsd = rendered(&bundle, WSD);
    assert_eq!(
        wsd,
        "# Managed by dotm (builtin/network/smbd)\nWSDD_PARAMS=\"--workgroup WORKGROUP\"\n"
    );
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| item.kind != "packages")
    );
    assert_unit(&bundle, "smb.service", true);
    assert_eq!(
        declaration(&bundle, "systemd_unit", "smb.service").attributes["try_restart_on"],
        json!([CONFIG])
    );
    assert_unit(&bundle, "wsdd.service", true);
    let wsdd_unit = declaration(&bundle, "systemd_unit", "wsdd.service");
    assert_eq!(wsdd_unit.attributes["try_restart_on"], json!([WSD]));
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| item.kind != "action")
    );
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| !item.arguments.contains(&json!(WSD_DROPIN)))
    );

    put(
        root.path(),
        HOST,
        "use_module 'network/smbd', server_name: 'files', workgroup: 'LAB', \
         discovery: [:wsd, :netbios]\n",
    );
    let bundle = build(root.path());
    let config = rendered(&bundle, CONFIG);
    assert!(config.contains("bind interfaces only = no\n"));
    assert!(!config.contains("\ninterfaces = "));
    assert!(config.contains("netbios name = files\n"));
    assert!(config.contains("smb ports = 445 139\n"));
    assert!(config.contains("disable netbios = no\n"));
    let wsd = rendered(&bundle, WSD);
    assert_eq!(
        wsd,
        "# Managed by dotm (builtin/network/smbd)\nWSDD_PARAMS=\"--workgroup LAB --hostname files\"\n"
    );
    for removed in [
        "/etc/samba/dotm-smbd-interfaces.sh",
        "/etc/systemd/system/smb.service.d/50-dotm-config.conf",
        "/etc/systemd/system/nmb.service.d/50-dotm-config.conf",
        WSD_DROPIN,
    ] {
        assert!(
            bundle
                .manifest
                .declarations
                .iter()
                .all(|item| !item.arguments.contains(&json!(removed))),
            "unexpected declaration for {removed}"
        );
    }
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| item.kind != "action")
    );
    declaration(&bundle, "packages", "wsdd");
    assert_unit(&bundle, "smb.service", true);
    assert_eq!(
        declaration(&bundle, "systemd_unit", "smb.service").attributes["try_restart_on"],
        json!([CONFIG])
    );
    assert_unit(&bundle, "nmb.service", true);
    assert_eq!(
        declaration(&bundle, "systemd_unit", "nmb.service").attributes["try_restart_on"],
        json!([CONFIG])
    );
    assert_unit(&bundle, "wsdd.service", true);
    assert_eq!(
        declaration(&bundle, "systemd_unit", "wsdd.service").attributes["try_restart_on"],
        json!([WSD])
    );
}

#[test]
fn fixed_addresses_are_rendered_for_the_native_samba_service() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        HOST,
        "use_module 'network/smbd', listen_addresses: '192.0.2.53'",
    );
    let bundle = build(root.path());
    assert!(rendered(&bundle, CONFIG).contains("interfaces = 127.0.0.1/32 ::1 192.0.2.53/32\n"));

    put(
        root.path(),
        HOST,
        "use_module 'network/smbd', listen_addresses: ['2001:db8:0::53', '192.0.2.53', '2001:db8::53']",
    );
    let bundle = build(root.path());
    let config = rendered(&bundle, CONFIG);
    assert!(config.contains("bind interfaces only = yes\n"));
    assert!(config.contains("interfaces = 127.0.0.1/32 ::1 192.0.2.53/32 2001:db8::53\n"));
    for removed in [
        "/etc/samba/dotm-smbd-interfaces.sh",
        "/etc/systemd/system/smb.service.d/50-dotm-config.conf",
        "/etc/systemd/system/nmb.service.d/50-dotm-config.conf",
        WSD_DROPIN,
        WSD,
    ] {
        assert!(
            bundle
                .manifest
                .declarations
                .iter()
                .all(|item| !item.arguments.contains(&json!(removed))),
            "unexpected declaration for {removed}"
        );
    }
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| item.kind != "action")
    );
    assert_unit(&bundle, "smb.service", true);
    assert_eq!(
        declaration(&bundle, "systemd_unit", "smb.service").attributes["try_restart_on"],
        json!([CONFIG])
    );
    assert_unit(&bundle, "nmb.service", false);
    assert_unit(&bundle, "wsdd.service", false);
}

#[test]
fn merges_whole_shares_and_renders_guest_access_and_extra_settings() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/storage.rb",
        r#"use_module "network/smbd", shares: {
          archive: {path: "/srv/archive", access: :guest},
          public: {path: "/srv/public", access: :guest, writable: true},
          team: {path: "/srv/old", users: "alice", browseable: false}
        }"#,
    );
    put(
        root.path(),
        HOST,
        r#"use_feature "storage"
           use_module "network/smbd", shares: {
             team: {path: "/srv/team files", writable: true, groups: "staff", users: ["bob", "bob"]},
             archive: nil
           }, extra_config: ["SERVER  STRING = Test file service", "max log size = 100"]"#,
    );
    let bundle = build(root.path());
    let config = rendered(&bundle, CONFIG);
    assert!(config.contains("map to guest = Bad User\n"));
    assert!(config.contains("server signing = auto\n"));
    assert!(config.contains("[public]\npath = /srv/public\nbrowseable = yes\nread only = no\nguest ok = yes\nguest only = yes\n"));
    assert!(config.contains("[team]\npath = /srv/team files\nbrowseable = yes\nread only = no\nguest ok = no\nvalid users = bob +staff\n"));
    assert!(!config.contains("[archive]"));
    assert!(!config.contains("/srv/old"));
    assert!(config.ends_with("[global]\nserver string = Test file service\nmax log size = 100\n"));

    put(
        root.path(),
        HOST,
        r#"use_module "network/smbd", shares: {
             archive: nil,
             team: {users: "bob", groups: ["staff"], writable: true, path: "/srv/team files"}
           }, extra_config: "server string = Test file service\nmax log size = 100"
           use_feature "storage""#,
    );
    assert_eq!(rendered(&build(root.path()), CONFIG), config);
}

#[test]
fn rejects_invalid_or_out_of_scope_declarations() {
    let root = TempDir::new().unwrap();
    for (params, reason) in [
        ("package: 'smbclient'", "package"),
        ("interfaces: 'eth0'", "interfaces"),
        ("listen_addresses: []", "listen_addresses"),
        ("listen_addresses: '0.0.0.0'", "listen_addresses"),
        ("listen_addresses: '::'", "listen_addresses"),
        ("listen_addresses: '255.255.255.255'", "listen_addresses"),
        ("listen_addresses: 'ff02::1'", "listen_addresses"),
        ("listen_addresses: 'fe80::1'", "listen_addresses"),
        ("listen_addresses: '::ffff:192.0.2.53'", "listen_addresses"),
        ("listen_addresses: '192.0.2.0/24'", "listen_addresses"),
        (
            "listen_addresses: '192.0.2.53', discovery: :netbios",
            "discovery",
        ),
        (
            "listen_addresses: '192.0.2.53', discovery: :wsd",
            "discovery",
        ),
        ("server_name: 'bad name'", "server_name"),
        ("workgroup: '-bad'", "workgroup"),
        ("server_name: 'Lab', workgroup: 'LAB'", "workgroup"),
        ("discovery: 'wsd'", "discovery"),
        ("discovery: []", "discovery"),
        ("shares: {home: {path: '/srv/home'}}", "users"),
        ("shares: {Homes: nil}", "share"),
        ("shares: {global: nil}", "share"),
        ("shares: {'K' => nil}", "share"),
        ("shares: {team: nil, 'TEAM' => nil}", "duplicate key"),
        ("shares: {team: nil, 'team' => nil}", "duplicate key"),
        ("shares: {a: {path: '/srv/%u', users: 'bob'}}", "path"),
        ("shares: {a: {path: '/srv/a ', users: 'bob'}}", "path"),
        (
            "shares: {a: {path: '/srv/two  spaces', users: 'bob'}}",
            "path",
        ),
        ("shares: {a: {path: 'relative', users: 'bob'}}", "path"),
        (
            "shares: {a: {path: '/srv/link/../data', users: 'bob'}}",
            "path",
        ),
        ("shares: {a: {path: '/srv/a', users: '@staff'}}", "users"),
        (
            "shares: {a: {path: '/srv/a', access: :guest, users: nil}}",
            "users",
        ),
        ("shares: {a: {path: '/srv/a', access: 'guest'}}", "access"),
        ("shares: {a: {path: '/srv/a', writable: 'yes'}}", "writable"),
        (
            "extra_config: 'include = /etc/samba/alternate'",
            "extra_config",
        ),
        (
            "extra_config: ['[public]', 'path = /srv/public']",
            "extra_config",
        ),
        ("extra_config: [' Foo = bar']", "extra_config"),
        (
            "extra_config: 'log level = 2 auth:10@/tmp/other-log'",
            "extra_config",
        ),
        ("extra_config: 'log level = unknown'", "extra_config"),
        (
            "extra_config: ['log level = 2', 'LOG  LEVEL = 3']",
            "extra_config",
        ),
        (
            "extra_config: ['server string = continued' + 92.chr]",
            "extra_config",
        ),
    ] {
        put(
            root.path(),
            HOST,
            &format!("use_module 'network/smbd', {params}\n"),
        );
        let Err(error) = evaluate(root.path(), "lab") else {
            panic!("accepted invalid declaration: {params}");
        };
        let error = error.to_string();
        assert!(!error.contains("no module"), "{params}: {error}");
        assert!(error.contains(reason), "{params}: {error}");
    }
}
