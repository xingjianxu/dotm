#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
#[path = "support/bundle_assertions.rs"]
mod bundle_assertions;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, evaluate};
use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use serde_json::Value;
use tempfile::TempDir;

const MODULE: &str = "use_module 'network/pppoe'";
const REQUIRED: &str =
    "interface: 'enp1s0', username: 'example@isp', password_secret: '@/secrets/ppp.pass.age'";
const PEER: &str = "/etc/ppp/peers/dotm_pppoe";
const PPP_UNIT: &str = "ppp@dotm_pppoe.service";
const DNS_HELPER: &str = "/etc/ppp/dotm-dns.sh";
const DNS_INPUT_UNIT: &str = "dotm-pppoe-dns-input.service";
const IPV6_CONFIG: &str = "/etc/ppp/dotm-ipv6.conf";
const IPV6_UNIT: &str = "dotm-pppoe-ipv6.service";
const MSS_CONFIG: &str = "/etc/ppp/dotm-mss.nft";
const MSS_UNIT: &str = "dotm-pppoe-mss.service";

fn put(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn host(root: &Path, options: &str) {
    put(root, "hosts/lab.rb", &format!("{MODULE}, {options}\n"));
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

fn peer(declarations: &[Declaration]) -> (String, Vec<&str>) {
    let file = declaration(declarations, "file", PEER);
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

fn assert_unit(entries: &[Declaration], name: &str, enabled: bool) {
    let unit = declaration(entries, "systemd_unit", name);
    assert_eq!(unit.attributes["scope"], "system");
    assert_eq!(unit.attributes["enabled"], enabled);
    assert_eq!(unit.attributes["running"], enabled);
}

fn has_resource(entries: &[Declaration], kind: &str, name: &str) -> bool {
    entries
        .iter()
        .any(|entry| entry.kind == kind && entry.arguments.first().is_some_and(|arg| arg == name))
}

#[test]
fn defaults_enable_one_line_and_stage_a_sensitive_peer() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        &format!("default_user 'operator'\n{MODULE}, {REQUIRED}\n"),
    );
    let result = lab(root);
    let entries = &result.declarations;
    for dependency in ["ppp", "dhcpcd", "iproute2", "util-linux"] {
        assert!(
            packages(entries).contains(dependency),
            "missing {dependency}"
        );
    }

    assert_unit(entries, PPP_UNIT, true);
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
    assert!(configured.contains("pppoe.so"), "{configured}");
    assert!(configured.contains("nic-enp1s0"), "{configured}");
    assert_lines(
        &configured,
        &[
            "noauth",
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
            "password \"SECRET:secrets/ppp.pass.age\"",
            "+ipv6",
        ],
    );
    assert!(!configured.lines().any(|line| line == "usepeerdns"));
    assert!(!packages(entries).contains("nftables"));
    assert!(!has_resource(entries, "file", MSS_CONFIG));
    assert!(!has_resource(entries, "systemd_service", MSS_UNIT));
    assert!(
        entries
            .iter()
            .filter(|d| d.kind == "action")
            .all(|d| { !d.attributes["command"].to_string().contains("restart") })
    );
    declaration(entries, "file", IPV6_CONFIG);
    declaration(entries, "systemd_service", IPV6_UNIT);
}

#[test]
fn dns_modes_are_reusable_and_keep_boolean_compatibility() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let evaluate_mode = |setting: &str| {
        host(root, &format!("{REQUIRED}, ipv6: false{setting}"));
        peer(&lab(root).declarations).0
    };

    let default = evaluate_mode("");
    for setting in [", use_peer_dns: :none", ", use_peer_dns: false"] {
        assert_eq!(evaluate_mode(setting), default);
    }
    assert!(!default.lines().any(|line| line == "usepeerdns"));
    assert_lines(&default, &["noresolvconf"]);

    let system = evaluate_mode(", use_peer_dns: :system");
    assert_eq!(evaluate_mode(", use_peer_dns: true"), system);
    assert_lines(&system, &["usepeerdns"]);

    let file = evaluate_mode(", use_peer_dns: '/run/pppoe-dns.conf'");
    assert_lines(&file, &["usepeerdns"]);
    assert_ne!(file, system);

    let longest_file =
        evaluate_mode(r#", use_peer_dns: "/" + (["a" * 250] * 3 + ["b" * 249]).join("/")"#);
    assert_lines(&longest_file, &["usepeerdns"]);
}

#[test]
fn dns_modes_keep_native_pppd_start_and_bind_only_the_dns_input() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (mode, uses_dns, writes_file) in [
        (":none", false, false),
        (":system", true, false),
        ("'/run/pppoe-dns.conf'", true, true),
    ] {
        host(
            root,
            &format!("{REQUIRED}, ipv6: false, use_peer_dns: {mode}"),
        );
        let evaluation = lab(root);
        let entries = &evaluation.declarations;
        let dropin = plain(declaration(entries, "systemd_service", PPP_UNIT));
        assert!(dropin.contains("Type=exec\n"), "{dropin}");
        assert!(!dropin.contains("\nExecStart="), "{dropin}");
        for forbidden in [
            "LimitCORE",
            "StandardOutput",
            "StandardError",
            "/dev/log",
            "journal/dev-log",
        ] {
            assert!(!dropin.contains(forbidden), "{dropin}");
        }
        assert_eq!(dropin.contains("InaccessiblePaths="), mode != ":system");
        assert_eq!(
            dropin.contains("BindPaths=/run/dotm-pppoe-dns-private/input:/etc/ppp/resolv.conf\n"),
            uses_dns
        );
        assert_eq!(
            has_resource(entries, "systemd_service", DNS_INPUT_UNIT),
            uses_dns
        );
        assert_eq!(dropin.contains(DNS_INPUT_UNIT), uses_dns);
        assert_eq!(has_resource(entries, "file", DNS_HELPER), uses_dns);
        assert_eq!(dropin.contains("StateDirectory="), writes_file);
        assert_eq!(dropin.contains("ExecStopPost="), writes_file);
    }
}

#[test]
fn clamp_mss_packages_and_manages_only_its_own_rule_and_unit() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (package, dial) in [("'ppp'", true), ("nil", false)] {
        host(
            root,
            &format!(
                "{REQUIRED}, ifname: 'wanppp', ipv6: false, clamp_mss: true, package: {package}, enabled: {dial}"
            ),
        );
        let entries = &lab(root).declarations;
        if package == "nil" {
            assert!(packages(entries).is_empty());
        } else {
            assert!(packages(entries).contains("nftables"));
        }
        assert_unit(entries, PPP_UNIT, dial);

        let rules = declaration(entries, "file", MSS_CONFIG);
        let command = rules.attributes["validate"].as_array().unwrap();
        for argument in ["/usr/bin/nft", "-c", "-f", "%s"] {
            assert!(command.iter().any(|part| part == argument), "{command:?}");
        }
        let content = plain(rules);
        for expected in [
            "destroy table ip dotm_pppoe_mss",
            "table ip dotm_pppoe_mss {",
            "hook forward priority mangle",
            r#"oifname "wanppp" tcp flags & (syn | ack) == syn tcp option maxseg size set rt mtu"#,
        ] {
            assert!(content.contains(expected), "{content}");
        }
        assert!(!content.contains("flush ruleset"), "{content}");

        let service = plain(declaration(entries, "systemd_service", MSS_UNIT));
        for expected in [
            "Type=oneshot",
            "RemainAfterExit=yes",
            "ExecStart=",
            "ExecReload=",
            "ExecStop=",
            MSS_CONFIG,
            "dotm_pppoe_mss",
        ] {
            assert!(service.contains(expected), "{service}");
        }
        assert!(!has_resource(entries, "systemd_unit", "nftables.service"));
    }

    host(root, &format!("{REQUIRED}, ipv6: false, clamp_mss: false"));
    let entries = &lab(root).declarations;
    assert!(!packages(entries).contains("nftables"));
    assert!(!has_resource(entries, "file", MSS_CONFIG));
    assert!(!has_resource(entries, "systemd_service", MSS_UNIT));
    assert_unit(entries, MSS_UNIT, false);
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
        assert!(
            entries
                .iter()
                .all(|d| d.arguments.first().is_none_or(|arg| arg != IPV6_CONFIG))
        );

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
            "defaultroute" | "refuse-pap" | "lcp-echo-adaptive" | "+ipv6"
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
        &format!("{MODULE}, {REQUIRED}, mtu: 1470, extra_config: ['noccp']\n"),
    );
    put(root, "features/site.rb", &format!("{MODULE}, mtu: 1480\n"));
    let references = "use_feature 'base'\nuse_feature 'site'\n";
    put(root, "hosts/lab.rb", references);
    let error = evaluate(root, "lab").unwrap_err().to_string();
    for piece in ["mtu", "features/base.rb", "features/site.rb"] {
        assert!(error.contains(piece), "{error}");
    }

    let overrides = format!("{MODULE}, mtu: 1492, extra_config: nil, restart_on_change: true\n");
    put(root, "hosts/lab.rb", &format!("{references}{overrides}"));
    let entries = &lab(root).declarations;
    let (configured, _) = peer(entries);
    assert_lines(&configured, &["mtu 1492"]);
    assert!(!configured.contains("noccp"), "{configured}");
    let action = entries
        .iter()
        .find(|d| d.kind == "action" && d.attributes["command"].to_string().contains(PPP_UNIT))
        .expect("reconnect when requested");
    assert!(
        action
            .attributes
            .get("on_install")
            .is_none_or(|value| value == "skip")
    );
    assert!(
        action.attributes["watch"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == PEER)
    );

    put(
        root,
        "hosts/lab.rb",
        &format!("use_feature 'site'\nuse_feature 'base'\n{overrides}"),
    );
    assert_eq!(configured, peer(&lab(root).declarations).0);
}

#[test]
fn ipv6_prefix_delegation_limits_the_client_to_the_wan_and_named_lan() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    host(
        root,
        &format!(
            "{REQUIRED}, ifname: 'wanppp', prefix_delegation: {{ interface: 'br-lan', prefix_length: 56, subnet_id: 7 }}"
        ),
    );
    let entries = &lab(root).declarations;
    let config = plain(declaration(entries, "file", IPV6_CONFIG));
    assert_lines(config, &["interface wanppp", "interface br-lan"]);
    assert!(config.contains("ia_na 1"), "{config}");
    assert!(config.contains("ia_pd 2/::/56 br-lan/7/64/1"), "{config}");
    let service = plain(declaration(entries, "systemd_service", IPV6_UNIT));
    assert!(
        service.lines().any(|line| line.starts_with("ExecStart=")
            && line.contains(r#""-6""#)
            && line.ends_with(r#""wanppp" "br-lan""#)),
        "{service}"
    );
    assert_lines(config, &["noipv6rs", "script /usr/bin/true", "nodhcp6"]);
    assert!(
        !entries
            .iter()
            .any(|d| d.kind == "systemd_unit" && d.arguments == ["dhcpcd.service"])
    );
}

#[test]
fn turning_off_ipv6_stops_its_client_independently_of_ppp_restart_policy() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (enabled, restart) in [(true, false), (false, true), (true, true)] {
        host(
            root,
            &format!("{REQUIRED}, ipv6: false, enabled: {enabled}, restart_on_change: {restart}"),
        );
        let entries = &lab(root).declarations;
        assert_unit(entries, PPP_UNIT, enabled);
        assert_unit(entries, IPV6_UNIT, false);
        assert_lines(&peer(entries).0, &["noipv6"]);
        assert!(entries.iter().all(|d| {
            !matches!(
                (d.kind.as_str(), d.arguments.first().and_then(Value::as_str)),
                ("systemd_service", Some(IPV6_UNIT)) | ("file", Some(IPV6_CONFIG))
            )
        }));
        let actions: Vec<_> = entries
            .iter()
            .filter(|d| d.kind == "action" && d.arguments == ["pppoe-restart"])
            .collect();
        if enabled && restart {
            let [reconnect] = actions.as_slice() else {
                panic!("expected one reconnect action");
            };
            assert_eq!(reconnect.arguments, ["pppoe-restart"]);
            assert!(
                reconnect
                    .attributes
                    .get("on_install")
                    .is_none_or(|value| value == "skip")
            );
        } else {
            assert!(actions.is_empty(), "unexpected live action: {actions:?}");
        }
    }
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
        ("use_peer_dns: 'yes'", "use_peer_dns"),
        ("use_peer_dns: :auto", "use_peer_dns"),
        ("use_peer_dns: nil", "use_peer_dns"),
        ("use_peer_dns: []", "use_peer_dns"),
        ("use_peer_dns: 1", "use_peer_dns"),
        ("use_peer_dns: '/'", "use_peer_dns"),
        ("use_peer_dns: '/run/sub/../dns.conf'", "use_peer_dns"),
        ("use_peer_dns: '/etc/resolv.conf'", "use_peer_dns"),
        ("use_peer_dns: '/run//dns.conf'", "use_peer_dns"),
        (
            r#"use_peer_dns: "/" + (["a" * 250] * 4).join("/")"#,
            "use_peer_dns",
        ),
        (r#"use_peer_dns: "/run/dns\n.conf""#, "use_peer_dns"),
        ("clamp_mss: 'true'", "clamp_mss"),
        ("clamp_mss: nil", "clamp_mss"),
        ("padi_timeout: 0", "padi_timeout"),
        ("padi_attempts: 0", "padi_attempts"),
        ("padi_attempts: 6", "padi_attempts"),
        (r#"service_name: "site\nwan""#, "service_name"),
        ("ac_name: []", "ac_name"),
        ("prefix_delegation: []", "prefix_delegation"),
        (
            "ipv6: false, prefix_delegation: { interface: 'br-lan' }",
            "prefix_delegation",
        ),
        (
            "prefix_delegation: { interface: 'enp1s0' }",
            "prefix_delegation",
        ),
        (
            "prefix_delegation: { interface: 'ppp0' }",
            "prefix_delegation",
        ),
        (
            "prefix_delegation: { interface: 'br-lan', prefix_length: 65 }",
            "prefix_delegation",
        ),
        (
            "prefix_delegation: { interface: 'br-lan', prefix_length: 64, subnet_id: 1 }",
            "prefix_delegation",
        ),
        (
            "prefix_delegation: { interface: 'br-lan', bogus: 1 }",
            "prefix_delegation",
        ),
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
