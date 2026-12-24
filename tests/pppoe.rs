#[path = "support/workspace.rs"]
mod workspace;

use workspace::put;

#[path = "support/age_fixture.rs"]
mod age_fixture;
#[path = "support/bundle_assertions.rs"]
mod bundle_assertions;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, evaluate};
use dotm::bundle::{Cache, read_verified};
use serde_json::{Value, json};
use tempfile::TempDir;

const MODULE: &str = "use_module 'network/pppoe'";
const REQUIRED: &str =
    "interface: 'enp1s0', username: 'example@isp', password_secret: '@/secrets/ppp.pass.age'";
const PEER: &str = "/etc/ppp/peers/pppoe";
const DNS_UP_HOOK: &str = "/etc/ppp/ip-up.d/50-dotm-pppoe-dns.sh";
const DNS_DOWN_HOOK: &str = "/etc/ppp/ip-down.d/50-dotm-pppoe-dns.sh";
const PPP_UNIT: &str = "ppp@pppoe.service";
const DROPIN_PATH: &str = "/etc/systemd/system/ppp@pppoe.service.d/50-dotm-pppoe.conf";

fn host(root: &Path, options: &str) {
    put(root, "hosts/lab.rb", format!("{MODULE}, {options}\n"));
}

fn lab(root: &Path) -> Evaluation {
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    result
}

fn declaration<'a>(entries: &'a [Declaration], kind: &str, name: &str) -> &'a Declaration {
    let mut matches = entries
        .iter()
        .filter(|d| d.kind == kind && d.arguments.first().is_some_and(|arg| arg == name));
    let found = matches
        .next()
        .unwrap_or_else(|| panic!("missing {kind} {name}"));
    assert!(
        matches.next().is_none(),
        "multiple {kind} declarations for {name}"
    );
    assert!(
        found.target_user.is_none(),
        "{kind} {name} must be system scoped"
    );
    found
}

fn plain(entry: &Declaration) -> &str {
    let FileData::Plain { bytes } = &entry.content.as_ref().unwrap().data else {
        panic!("expected plain resource {:?}", entry.arguments);
    };
    std::str::from_utf8(bytes).unwrap()
}

fn peer_at<'a>(declarations: &'a [Declaration], path: &str) -> (String, Vec<&'a str>) {
    let file = declaration(declarations, "file", path);
    let FileData::Sensitive { fragments } = &file.content.as_ref().unwrap().data else {
        panic!("expected sensitive peer");
    };
    let mut contents = Vec::new();
    let mut names = Vec::new();
    for fragment in fragments {
        match fragment {
            FileFragment::Literal { bytes } => contents.extend_from_slice(bytes),
            FileFragment::Secret { item, format, .. } => {
                assert_eq!(serde_json::to_value(format).unwrap(), "ppp_word");
                names.push(item.name.as_str());
                contents.extend_from_slice(format!("\"SECRET:{}\"", item.name).as_bytes());
            }
        }
    }
    (String::from_utf8(contents).unwrap(), names)
}

fn peer(declarations: &[Declaration]) -> (String, Vec<&str>) {
    peer_at(declarations, PEER)
}

fn packages(entries: &[Declaration]) -> BTreeSet<&str> {
    entries
        .iter()
        .filter(|d| d.kind == "packages")
        .flat_map(|d| d.arguments.iter().map(|arg| arg.as_str().unwrap()))
        .collect()
}

fn assert_lines(text: &str, lines: &[&str]) {
    for line in lines {
        assert!(
            text.lines().any(|actual| actual == *line),
            "missing {line:?} in {text}"
        );
    }
}

fn assert_unit<'a>(entries: &'a [Declaration], name: &str, enabled: bool) -> &'a Declaration {
    let unit = declaration(entries, "systemd_unit", name);
    assert_eq!(unit.attributes["scope"], "system");
    assert_eq!(unit.attributes["enabled"], enabled);
    assert_eq!(unit.attributes["running"], enabled);
    unit
}

#[test]
fn defaults_enable_one_line_and_stage_a_sensitive_peer() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        format!("default_user 'operator', nopasswd: false\n{MODULE}, {REQUIRED}\n"),
    );
    let result = lab(root);
    let entries = &result.declarations;
    assert_eq!(
        packages(entries),
        BTreeSet::from(["iproute2", "ppp", "util-linux"])
    );

    let unit = assert_unit(entries, PPP_UNIT, true);
    assert!(!unit.attributes.contains_key("try_restart_on"));

    let files: Vec<_> = entries
        .iter()
        .filter(|d| d.kind == "file")
        .map(|d| d.arguments[0].as_str().unwrap())
        .collect();
    assert_eq!(files, [PEER]);

    let services: Vec<_> = entries
        .iter()
        .filter(|d| d.kind == "systemd_service")
        .map(|d| d.arguments[0].as_str().unwrap())
        .collect();
    assert_eq!(services, [PPP_UNIT]);

    assert!(
        entries.iter().all(|d| d.kind != "action"),
        "unexpected action declarations: {entries:?}"
    );

    let config = declaration(entries, "file", PEER);
    assert_eq!(config.attributes["owner"], "root");
    assert_eq!(config.attributes["group"], "root");
    assert_eq!(config.attributes["mode"], 0o600);
    assert_eq!(config.attributes["backup"], "hidden");
    let validate = config.attributes["validate"].as_array().unwrap();
    assert!(validate.iter().any(|arg| arg == "%s"));
    let validate = validate
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    for word in ["pppd", "dryrun", "unshare"] {
        assert!(validate.contains(word), "{validate}");
    }

    let (configured, names) = peer(entries);
    assert_eq!(names, ["secrets/ppp.pass.age"]);
    assert!(configured.starts_with("# Managed by dotm (builtin/network/pppoe)\n"));
    assert_lines(
        &configured,
        &[
            "plugin pppoe.so",
            "nic-enp1s0",
            "ifname ppp0",
            "ipparam pppoe",
            "noauth",
            "noproxyarp",
            "hide-password",
            "mtu 1492",
            "mru 1492",
            "persist",
            "holdoff 10",
            "maxfail 0",
            "lcp-echo-interval 30",
            "lcp-echo-failure 4",
            "lcp-echo-adaptive",
            "pppoe-padi-timeout 5",
            "pppoe-padi-attempts 3",
            "defaultroute",
            "defaultroute-metric 600",
            "noresolvconf",
            "+ipv6",
            "password \"SECRET:secrets/ppp.pass.age\"",
        ],
    );
    assert!(!configured.lines().any(|line| line == "usepeerdns"));
}

#[test]
fn dns_modes_are_reusable_and_keep_boolean_compatibility() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let evaluate_mode = |setting: &str| {
        host(root, &format!("{REQUIRED}, ipv6: false{setting}"));
        let eval = lab(root);
        let files: Vec<String> = eval
            .declarations
            .iter()
            .filter(|d| d.kind == "file")
            .map(|d| d.arguments[0].as_str().unwrap().to_owned())
            .collect();
        (peer(&eval.declarations).0, files, eval)
    };

    let (default, default_files, _) = evaluate_mode("");
    assert_eq!(default_files, [PEER]);
    for setting in [", use_peer_dns: :none", ", use_peer_dns: false"] {
        let (configured, files, _) = evaluate_mode(setting);
        assert_eq!(configured, default);
        assert_eq!(files, [PEER]);
    }
    assert!(!default.lines().any(|line| line == "usepeerdns"));
    assert_lines(&default, &["noresolvconf"]);

    let (system, system_files, _) = evaluate_mode(", use_peer_dns: :system");
    assert_eq!(system_files, [PEER]);
    assert_eq!(evaluate_mode(", use_peer_dns: true").0, system);
    assert_lines(&system, &["usepeerdns"]);
    assert!(!system.lines().any(|line| line == "noresolvconf"));

    let (file_mode, file_paths, file_eval) = evaluate_mode(", use_peer_dns: :file");
    assert_lines(&file_mode, &["usepeerdns", "noresolvconf"]);
    assert_eq!(file_paths, [PEER, DNS_UP_HOOK, DNS_DOWN_HOOK]);
    for hook in [DNS_UP_HOOK, DNS_DOWN_HOOK] {
        let entry = declaration(&file_eval.declarations, "file", hook);
        assert_eq!(entry.attributes["owner"], "root");
        assert_eq!(entry.attributes["group"], "root");
        assert_eq!(entry.attributes["mode"], 0o755);
        assert_eq!(
            entry.attributes["validate"],
            json!(["/usr/bin/sh", "-n", "%s"])
        );
        let script = plain(entry);
        assert!(script.contains("# Managed by dotm (builtin/network/pppoe)"));
        assert!(script.contains(r#"[ "$6" = pppoe ] || exit 0"#));
        assert!(script.contains("/run/dotm-pppoe-dns.conf"));
    }
    let up_script = plain(declaration(&file_eval.declarations, "file", DNS_UP_HOOK));
    assert!(up_script.contains("chmod 0644"));
    assert!(up_script.contains("mktemp /run/.dotm-pppoe-dns.XXXXXX"));
}

#[test]
fn custom_name_updates_peer_unit_ipparam_and_dns_hook_filter() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let max_name = format!("u{}", "a".repeat(63));
    for name in ["unicom_pppoe", "wan1.pppoe", max_name.as_str()] {
        host(
            root,
            &format!("{REQUIRED}, name: '{name}', use_peer_dns: :file, restart_on_change: true"),
        );
        let eval = lab(root);
        let entries = &eval.declarations;
        let expected_peer = format!("/etc/ppp/peers/{name}");
        let expected_up_hook = format!("/etc/ppp/ip-up.d/50-dotm-{name}-dns.sh");
        let expected_down_hook = format!("/etc/ppp/ip-down.d/50-dotm-{name}-dns.sh");
        let expected_dns_file = format!("/run/dotm-{name}-dns.conf");
        let expected_mktemp = format!("mktemp /run/.dotm-{name}-dns.XXXXXX");
        let expected_unit = format!("ppp@{name}.service");
        let expected_dropin = format!("/etc/systemd/system/{expected_unit}.d/50-dotm-pppoe.conf");

        let files: Vec<_> = entries
            .iter()
            .filter(|d| d.kind == "file")
            .map(|d| d.arguments[0].as_str().unwrap())
            .collect();
        assert_eq!(
            files,
            [
                expected_peer.as_str(),
                expected_up_hook.as_str(),
                expected_down_hook.as_str(),
            ]
        );

        let services: Vec<_> = entries
            .iter()
            .filter(|d| d.kind == "systemd_service")
            .map(|d| d.arguments[0].as_str().unwrap())
            .collect();
        assert_eq!(services, [expected_unit.as_str()]);

        let unit = assert_unit(entries, &expected_unit, true);
        assert_eq!(
            unit.attributes["try_restart_on"],
            json!([expected_peer, expected_dropin])
        );

        let (configured, _) = peer_at(entries, &expected_peer);
        assert_lines(&configured, &[&format!("ipparam {name}")]);

        for hook in [expected_up_hook.as_str(), expected_down_hook.as_str()] {
            let script = plain(declaration(entries, "file", hook));
            assert!(
                script.contains(&format!(r#"[ "$6" = {name} ] || exit 0"#)),
                "{script}"
            );
            assert!(script.contains(&expected_dns_file), "{script}");
        }
        let up_script = plain(declaration(entries, "file", &expected_up_hook));
        assert!(up_script.contains(&expected_mktemp), "{up_script}");
    }
}

#[test]
fn dropin_keeps_native_notify_and_minimal_device_dependency() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (iface, expected_device, mode) in [
        ("enp1s0", "sys-subsystem-net-devices-enp1s0.device", ":none"),
        (
            "wan-0",
            r"sys-subsystem-net-devices-wan\x2d0.device",
            ":system",
        ),
        (
            ".vlan7",
            r"sys-subsystem-net-devices-\x2evlan7.device",
            "true",
        ),
        ("enp2s0", "sys-subsystem-net-devices-enp2s0.device", ":file"),
    ] {
        host(
            root,
            &format!(
                "interface: '{iface}', username: 'example@isp', password_secret: '@/secrets/ppp.pass.age', use_peer_dns: {mode}"
            ),
        );
        let entries = &lab(root).declarations;
        assert!(entries.iter().all(|d| d.kind != "action"));
        let dropin = plain(declaration(entries, "systemd_service", PPP_UNIT));
        assert_eq!(
            dropin,
            format!(
                "[Unit]\nAfter={expected_device}\nBindsTo={expected_device}\n\n[Service]\nExecStartPre=/usr/bin/ip link set dev {iface} up\n"
            )
        );
        for forbidden in [
            "Type=",
            "ExecStart=",
            "TimeoutStartSec",
            "JobTimeoutSec",
            "InaccessiblePaths",
            "BindPaths",
            "StateDirectory",
            "ExecStopPost",
            "dotm-pppoe-dns-input",
            "LimitCORE",
            "StandardOutput",
            "StandardError",
            "/dev/log",
        ] {
            assert!(!dropin.contains(forbidden), "{dropin}");
        }
    }
}

#[test]
fn restart_on_change_uses_builtin_try_restart_on_triggers() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    age_fixture::workspace_identity(root, &root.join("host.key"));
    age_fixture::seal(root, "ppp.pass", b"ppp-secret");

    for (enabled, restart) in [(true, false), (true, true), (false, true), (false, false)] {
        host(
            root,
            &format!("{REQUIRED}, ipv6: false, enabled: {enabled}, restart_on_change: {restart}"),
        );
        let entries = &lab(root).declarations;
        let unit = assert_unit(entries, PPP_UNIT, enabled);
        assert!(entries.iter().all(|d| d.kind != "action"));
        assert_lines(&peer(entries).0, &["noipv6"]);
        if enabled && restart {
            assert_eq!(
                unit.attributes["try_restart_on"],
                json!([PEER, DROPIN_PATH])
            );
            let built = Cache::at(root.join("cache")).build(root, "lab").unwrap();
            let bundle =
                read_verified(&fs::read(&built.info.path).unwrap(), &built.info.sha256).unwrap();
            assert!(
                bundle
                    .manifest
                    .required_capabilities
                    .iter()
                    .any(|cap| cap == "systemd_unit_triggers")
            );
        } else {
            assert!(!unit.attributes.contains_key("try_restart_on"));
        }
    }
}

#[test]
fn overrides_dial_parameters_and_appends_extra_configuration_in_order() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let settings = r#"
  interface: "uplink.7", ifname: "wanppp", username_secret: "@/secrets/ppp.login.age",
  password_secret: "@/secrets/ppp.pass.age", package: nil, enabled: false, ipv6: false,
  mtu: 1500, mru: 1450, auth: :pap, persist: true, holdoff: 21, maxfail: 4,
  lcp_echo_interval: 3, lcp_echo_failure: 6, lcp_echo_adaptive: false,
  service_name: "ISP service", ac_name: "edge-7", padi_timeout: 4, padi_attempts: 5,
  default_route: false, use_peer_dns: true
"#;
    for extra in [
        r##"["# Negotiation", "lcp-restart 3", "ipcp-max-configure 20", "noipdefault", "noccp", "novj"]"##,
        r##""# Negotiation\nlcp-restart 3\nipcp-max-configure 20\nnoipdefault\nnoccp\nnovj""##,
    ] {
        host(root, &format!("{}, extra_config: {extra}", settings.trim()));
        let entries = &lab(root).declarations;
        assert!(packages(entries).is_empty());
        assert_unit(entries, PPP_UNIT, false);

        let (configured, names) = peer(entries);
        assert_eq!(
            names.into_iter().collect::<BTreeSet<_>>(),
            BTreeSet::from(["secrets/ppp.login.age", "secrets/ppp.pass.age"])
        );
        assert!(configured.contains("nic-uplink.7"), "{configured}");
        assert!(configured.contains("wanppp"), "{configured}");
        assert_lines(
            &configured,
            &[
                "mtu 1500",
                "mru 1450",
                "holdoff 21",
                "maxfail 4",
                "refuse-chap",
                "refuse-eap",
                "refuse-mschap",
                "refuse-mschap-v2",
                "lcp-echo-interval 3",
                "lcp-echo-failure 6",
                "pppoe-padi-timeout 4",
                "pppoe-padi-attempts 5",
                "nodefaultroute",
                "usepeerdns",
                "noipv6",
                r#"pppoe-service "ISP service""#,
                r#"pppoe-ac "edge-7""#,
                "user \"SECRET:secrets/ppp.login.age\"",
            ],
        );
        assert!(!configured.lines().any(|line| matches!(
            line,
            "defaultroute" | "refuse-pap" | "lcp-echo-adaptive" | "+ipv6" | "noresolvconf"
        )));
        assert!(
            configured.ends_with(
                "# Negotiation\nlcp-restart 3\nipcp-max-configure 20\nnoipdefault\nnoccp\nnovj\n"
            ),
            "{configured}"
        );
    }
}

#[test]
fn merges_one_system_instance_and_host_resolves_feature_conflicts() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/base.rb",
        format!("{MODULE}, {REQUIRED}, name: 'isp_a', mtu: 1470, extra_config: ['noccp']\n"),
    );
    put(
        root,
        "features/site.rb",
        format!("{MODULE}, name: 'isp_b', mtu: 1480\n"),
    );
    let references = "use_feature 'base'\nuse_feature 'site'\n";
    put(root, "hosts/lab.rb", references);
    let error = evaluate(root, "lab").unwrap_err().to_string();
    for piece in ["features/base.rb", "features/site.rb"] {
        assert!(error.contains(piece), "{error}");
    }

    let overrides =
        format!("{MODULE}, name: 'pppoe', mtu: 1492, extra_config: nil, restart_on_change: true\n");
    put(root, "hosts/lab.rb", format!("{references}{overrides}"));
    let entries = &lab(root).declarations;
    let (configured, _) = peer(entries);
    assert_lines(&configured, &["mtu 1492"]);
    assert!(!configured.contains("noccp"), "{configured}");
    let unit = assert_unit(entries, PPP_UNIT, true);
    assert_eq!(
        unit.attributes["try_restart_on"],
        json!([PEER, DROPIN_PATH])
    );
    assert!(entries.iter().all(|d| d.kind != "action"));

    put(
        root,
        "hosts/lab.rb",
        format!("use_feature 'site'\nuse_feature 'base'\n{overrides}"),
    );
    assert_eq!(configured, peer(&lab(root).declarations).0);
}

#[test]
fn rejects_invalid_parameters_and_extra_options_at_evaluation() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (options, expected) in [
        (
            "username: 'example@isp', password_secret: '@/secrets/ppp.pass.age'",
            "interface",
        ),
        (
            "interface: 'enp1s0', password_secret: '@/secrets/ppp.pass.age'",
            "username",
        ),
        (
            "interface: 'enp1s0', username: 'example@isp'",
            "password_secret",
        ),
        (
            "interface: 'enp1s0', username: 'example@isp', password: 'plain'",
            "password",
        ),
        (
            "interface: '../wan', username: 'example@isp', password_secret: '@/secrets/ppp.pass.age'",
            "interface",
        ),
        (
            "interface: 'enp1s0', username: '', password_secret: '@/secrets/ppp.pass.age'",
            "username",
        ),
        (
            "interface: 'enp1s0', username: 'example@isp', password_secret: '../ppp'",
            "password_secret",
        ),
    ] {
        host(root, options);
        reject(root, options, expected);
    }
    for (options, expected) in [
        ("name: ''", "name"),
        ("name: nil", "name"),
        ("name: :pppoe", "name"),
        ("name: 1", "name"),
        ("name: 'unicom-pppoe'", "name"),
        ("name: 'unicom/pppoe'", "name"),
        ("name: '.pppoe'", "name"),
        ("name: '_pppoe'", "name"),
        ("name: 'unicom pppoe'", "name"),
        ("name: '宽带'", "name"),
        (&format!("name: '{}'", "a".repeat(65)), "name"),
        ("username_secret: '@/secrets/ppp.login.age'", "username"),
        ("ifname: 'enp1s0'", "ifname"),
        ("ifname: 'an interface'", "ifname"),
        ("enabled: 1", "enabled"),
        ("restart_on_change: 'true'", "restart_on_change"),
        ("ipv6: nil", "ipv6"),
        ("package: 'rp-pppoe'", "package"),
        ("mtu: 1501", "mtu"),
        ("mtu: 1279", "mtu"),
        ("mru: 1279", "mru"),
        ("auth: 'chap'", "auth"),
        ("auth: :eap", "auth"),
        ("holdoff: -1", "holdoff"),
        ("maxfail: -1", "maxfail"),
        ("persist: 1", "persist"),
        ("lcp_echo_interval: 0, lcp_echo_failure: 4", "lcp_echo"),
        ("lcp_echo_failure: -1", "lcp_echo_failure"),
        ("lcp_echo_adaptive: 1", "lcp_echo_adaptive"),
        ("default_route: nil", "default_route"),
        ("route_metric: -1", "route_metric"),
        ("use_peer_dns: '/run/pppoe-dns.conf'", "use_peer_dns"),
        ("use_peer_dns: 'yes'", "use_peer_dns"),
        ("use_peer_dns: :auto", "use_peer_dns"),
        ("use_peer_dns: nil", "use_peer_dns"),
        ("use_peer_dns: []", "use_peer_dns"),
        ("use_peer_dns: 1", "use_peer_dns"),
        ("clamp_mss: true", "clamp_mss"),
        ("clamp_mss: false", "clamp_mss"),
        (
            "prefix_delegation: { interface: 'br-lan' }",
            "prefix_delegation",
        ),
        ("prefix_delegation: nil", "prefix_delegation"),
        ("padi_timeout: 0", "padi_timeout"),
        ("padi_attempts: 0", "padi_attempts"),
        ("padi_attempts: 6", "padi_attempts"),
        (r#"service_name: "site\nwan""#, "service_name"),
        ("ac_name: []", "ac_name"),
        ("ipv6: false, extra_config: 'ipv6cp-restart 3'", "ipv6"),
        ("extra_config: :noccp", "extra_config"),
        ("extra_config: ['mtu 1480']", "extra_config"),
        ("extra_config: 'require-pap'", "extra_config"),
        ("extra_config: 'password literal'", "extra_config"),
        ("extra_config: 'plugin other.so'", "extra_config"),
        ("extra_config: 'file /etc/ppp/other'", "extra_config"),
        ("extra_config: 'ip-up-script /tmp/other'", "extra_config"),
        ("extra_config: 'debug'", "extra_config"),
        (
            "extra_config: 'lcp-restart 3 plugin other.so'",
            "extra_config",
        ),
        (
            "extra_config: ['lcp-restart 3', 'lcp-restart 4']",
            "extra_config",
        ),
        ("extra_config: 'ipcp-restart 0'", "extra_config"),
        (r#"extra_config: ["lcp-restart 3\\"]"#, "extra_config"),
    ] {
        host(root, &format!("{REQUIRED}, {options}"));
        reject(root, options, expected);
    }
}

fn reject(root: &Path, options: &str, expected: &str) {
    let error = evaluate(root, "lab").expect_err(options).to_string();
    assert!(
        error
            .to_ascii_lowercase()
            .replace('-', "_")
            .contains(expected),
        "{options} should report {expected:?}, got {error}"
    );
}

#[test]
fn packages_only_encrypted_credentials_and_registers_the_new_capability() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let login = b"ppp-private-login";
    let password = b"ppp-private-password";
    age_fixture::workspace_identity(root, &root.join("host.key"));
    age_fixture::seal(root, "ppp.login", login);
    age_fixture::seal(root, "ppp.pass", password);
    age_fixture::seal(root, "unrelated", b"unused");
    host(
        root,
        "interface: 'enp1s0', username_secret: '@/secrets/ppp.login.age', password_secret: '@/secrets/ppp.pass.age'",
    );
    let cache = Cache::at(root.join("cache"));
    let info = cache.build(root, "lab").unwrap().info;
    let again = cache.build(root, "lab").unwrap().info;
    assert_eq!(info.sha256, again.sha256);
    let packed = fs::read(info.path).unwrap();
    let bundle = read_verified(&packed, &info.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    for name in [
        "workspace_age_key",
        "file_validate",
        "secret_format_ppp_word",
    ] {
        assert!(
            bundle
                .manifest
                .required_capabilities
                .iter()
                .any(|cap| cap == name),
            "missing {name}"
        );
    }
    bundle_assertions::assert_capability_is_required(&bundle, "secret_format_ppp_word");
    let manifest = serde_json::to_string(&bundle.manifest).unwrap();
    assert!(
        manifest.contains("ppp.login") && manifest.contains("ppp.pass"),
        "{manifest}"
    );
    assert!(!manifest.contains("unrelated"));
    for plaintext in [login.as_slice(), password] {
        assert!(
            !manifest
                .as_bytes()
                .windows(plaintext.len())
                .any(|part| part == plaintext)
        );
        assert!(
            bundle
                .blobs
                .values()
                .all(|blob| !blob.windows(plaintext.len()).any(|part| part == plaintext))
        );
    }
}

#[test]
fn explicitly_disabled_dhcpv6_pd_keeps_native_ppp_and_dns_resources() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    host(
        root,
        &format!("{REQUIRED}, ifname: 'ppp-test', use_peer_dns: :file"),
    );
    let omitted = lab(root);
    host(
        root,
        &format!("{REQUIRED}, ifname: 'ppp-test', use_peer_dns: :file, dhcpv6_pd: nil"),
    );
    let disabled = lab(root);
    assert_eq!(
        serde_json::to_value(&disabled.declarations).unwrap(),
        serde_json::to_value(&omitted.declarations).unwrap(),
    );
}

#[test]
fn rejects_invalid_dhcpv6_pd_parameters() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (options, expected) in [
        ("dhcpv6_pd: true", "dhcpv6_pd"),
        ("dhcpv6_pd: {}", "downstream"),
        ("dhcpv6_pd: {downstream: {}}", "downstream"),
        ("dhcpv6_pd: {downstream: ['lan0']}", "downstream"),
        ("dhcpv6_pd: {downstream: {'lan*' => 0}}", "downstream"),
        ("dhcpv6_pd: {downstream: {:lan0 => 0}}", "downstream"),
        ("dhcpv6_pd: {downstream: {'ppp0' => 0}}", "downstream"),
        ("dhcpv6_pd: {downstream: {'enp1s0' => 0}}", "downstream"),
        ("dhcpv6_pd: {downstream: {'lan0' => -1}}", "downstream"),
        ("dhcpv6_pd: {downstream: {'lan0' => '0'}}", "downstream"),
        (
            "dhcpv6_pd: {downstream: {'lan0' => 4294967296}}",
            "downstream",
        ),
        (
            "dhcpv6_pd: {downstream: {'lan0' => 0, 'lan1' => 0}}",
            "downstream",
        ),
        (
            "dhcpv6_pd: {downstream: {'lan0' => 0}, package: 'dhclient'}",
            "package",
        ),
        (
            "dhcpv6_pd: {downstream: {'lan0' => 0}, upstream: 'eth9'}",
            "upstream",
        ),
        (
            "ipv6: false, dhcpv6_pd: {downstream: {'lan0' => 0}}",
            "ipv6",
        ),
    ] {
        host(root, &format!("{REQUIRED}, {options}"));
        reject(root, options, expected);
    }
}

#[test]
fn dhcpv6_pd_is_ia_pd_only_and_uses_the_selected_ppp_link_and_downstreams() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let config = "/etc/ppp/dotm-branch-pd.conf";
    let service = "dotm-pppoe-branch-pd.service";
    let options = format!("{REQUIRED}, name: 'branch', ifname: 'ppp-test', use_peer_dns: :file");
    host(
        root,
        &format!("{options}, dhcpv6_pd: {{downstream: {{'lan1' => 3, 'lan0' => 0}}}}"),
    );
    let standard = lab(root);
    assert!(packages(&standard.declarations).contains("dhcpcd"));
    let native = plain(declaration(&standard.declarations, "file", config));
    assert_lines(
        native,
        &["interface ppp-test", "ia_pd 1 lan0/0/64/1 lan1/3/64/1"],
    );
    for directive in ["ia_na", "ia_ta"] {
        assert!(
            !native
                .lines()
                .any(|line| line.trim_start().starts_with(directive)),
            "{native}"
        );
    }
    declaration(&standard.declarations, "systemd_service", service);
    for event in ["up", "down"] {
        declaration(
            &standard.declarations,
            "file",
            &format!("/etc/ppp/ipv6-{event}.d/50-dotm-branch-pd.sh"),
        );
    }
    let (configured, _) = peer_at(&standard.declarations, "/etc/ppp/peers/branch");
    assert_lines(
        &configured,
        &[
            "+ipv6",
            "ipparam branch",
            "ifname ppp-test",
            "usepeerdns",
            "noresolvconf",
        ],
    );

    host(
        root,
        &format!(
            "{options}, dhcpv6_pd: {{package: nil, downstream: {{'lan0' => 0, 'lan1' => 3}}}}"
        ),
    );
    let preinstalled = lab(root);
    assert!(!packages(&preinstalled.declarations).contains("dhcpcd"));
    assert!(packages(&preinstalled.declarations).contains("ppp"));
    assert_eq!(
        plain(declaration(&preinstalled.declarations, "file", config)),
        native
    );
    declaration(&preinstalled.declarations, "systemd_service", service);
}
