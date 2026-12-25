#[path = "support/workspace.rs"]
mod workspace;

use workspace::put;

use std::fs;

use dotm::build::{Declaration, FileData, FileFragment, evaluate};
use serde_json::{Value, json};
use tempfile::TempDir;

const CONFIG: &str = "/etc/ddns-go/config.yml";
const HOME: &str =
    "{token_secret: '@/secrets/cloudflare.home.age', ipv4: {domains: 'Home.Example.Net'}}";

fn workspace(options: &str) -> TempDir {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "hosts/lab.rb",
        format!("use_module 'network/ddns-go', {options}"),
    );
    root
}

fn declaration<'a>(declarations: &'a [Declaration], name: &str) -> &'a Declaration {
    declarations
        .iter()
        .find(|declaration| declaration.arguments.first().and_then(Value::as_str) == Some(name))
        .unwrap_or_else(|| panic!("missing declaration for {name}"))
}

fn rendered(declarations: &[Declaration]) -> String {
    let file = declaration(declarations, CONFIG);
    let FileData::Sensitive { fragments } = &file.content.as_ref().unwrap().data else {
        panic!("expected sensitive configuration");
    };
    let mut bytes = Vec::new();
    for fragment in fragments {
        match fragment {
            FileFragment::Literal { bytes: literal } => bytes.extend_from_slice(literal),
            FileFragment::Secret { format, item, .. } => {
                assert_eq!(serde_json::to_value(format).unwrap(), "json_string");
                bytes.extend_from_slice(&serde_json::to_vec(&item.name).unwrap());
            }
        }
    }
    String::from_utf8(bytes).unwrap()
}

#[test]
fn declares_cloudflare_defaults_and_uses_packaged_service() {
    let root = workspace(&format!("updates: {{home: {HOME}}}"));
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    let declarations = result.declarations;
    assert_eq!(declaration(&declarations, "ddns-go").kind, "aur_packages");
    assert_eq!(declaration(&declarations, "jq").kind, "packages");
    let file = declaration(&declarations, CONFIG);
    assert_eq!(
        file.attributes["package_config"],
        serde_json::json!({"package": "ddns-go", "service": "ddns-go.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!file.attributes.contains_key(attribute), "{attribute}");
    }
    assert_eq!(file.attributes["validate"][0], "/usr/bin/jq");
    assert_eq!(
        file.attributes["validate"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "%s"
    );

    let config: Value = serde_json::from_str(&rendered(&declarations)).unwrap();
    assert_eq!(config["notallowwanaccess"], true);
    let update = &config["dnsconf"][0];
    assert_eq!(
        update["dns"],
        json!({"name": "cloudflare", "secret": "secrets/cloudflare.home.age"})
    );
    assert_eq!(
        update["ipv4"],
        json!({"enable": true, "gettype": "url",
        "url": "https://ip.3322.net/,https://myip.ipip.net/", "domains": ["home.example.net"]})
    );
    assert!(update.get("ipv6").is_none());
    assert_eq!(update["ttl"], "1");

    assert!(
        !declarations
            .iter()
            .any(|entry| entry.kind == "systemd_service")
    );
    assert!(
        !declarations
            .iter()
            .any(|entry| entry.kind == "systemd_sysuser")
    );
    assert!(declarations.iter().any(|entry| {
        entry.kind == "systemd_unit"
            && entry.arguments == ["ddns-go.service"]
            && entry.attributes["enabled"] == true
            && entry.attributes["try_restart_on"] == json!([CONFIG])
    }));
    assert!(!declarations.iter().any(|entry| entry.kind == "action"));
}

#[test]
fn networks_ddns_resolves_forward_references_and_matches_direct_module() {
    let root = workspace::new();
    put(
        root.path(),
        "features/publish/feature.rb",
        r#"
networks do
  ddns :home, token_secret: "token.age", ttl: 120,
    ipv4: {domains: "home.example.net"},
    ipv6: {domains: "home.example.net", interface: :internet}
end
"#,
    );
    let topology = r#"
networks do
  wan :internet, interface: "enp1s0" do
    pppoe do
      ifname "ppp9"
      username "alice"
      password_secret "@/secrets/isp.age"
    end
  end
end
"#;
    workspace::host(root.path(), format!("use_feature 'publish'\n{topology}"));
    put(
        root.path(),
        "hosts/direct.rb",
        format!(
            r#"{topology}
use_module "network/ddns-go", updates: {{
  home: {{token_secret: "@/features/publish/token.age", ttl: 120,
    ipv4: {{domains: "home.example.net"}},
    ipv6: {{domains: "home.example.net", interface: "ppp9"}}}}
}}
"#
        ),
    );

    let generated = evaluate(root.path(), "lab").unwrap();
    let direct = evaluate(root.path(), "direct").unwrap();
    assert!(generated.inputs.reusable);
    assert_eq!(
        rendered(&generated.declarations),
        rendered(&direct.declarations)
    );
    for resource in [CONFIG, "ddns-go", "jq", "ddns-go.service"] {
        let generated = declaration(&generated.declarations, resource);
        let direct = declaration(&direct.declarations, resource);
        assert_eq!(generated.kind, direct.kind);
        assert_eq!(generated.arguments, direct.arguments);
    }
    let update = &generated.networks.unwrap()["ddns"][0];
    assert_eq!(update["site"], "features/publish/feature.rb:3");
    assert_eq!(update["ipv4"], json!({"source": "url"}));
    assert_eq!(
        update["ipv6"],
        json!({"source": "interface", "network": "internet", "interface": "ppp9"})
    );
}

#[test]
fn networks_ddns_merges_with_explicit_module_overrides() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        r#"
networks do
  ddns :direct, token_secret: "@/secrets/direct.age",
    ipv4: {domains: "direct.example.net", interface: :wan}
  ddns :replaced, token_secret: "@/secrets/old.age",
    ipv4: {domains: "old.example.net"}
  ddns :removed, token_secret: "@/secrets/removed.age",
    ipv6: {domains: "removed.example.net"}
  wan :wan, interface: "wan0"
end

use_module "network/ddns-go", package: nil, updates: {
  replaced: {token_secret: "@/secrets/new.age",
    ipv6: {domains: "new.example.net", interface: "lan0"}},
  removed: nil
}
"#,
    );
    let result = evaluate(root.path(), "lab").unwrap();
    let config: Value = serde_json::from_str(&rendered(&result.declarations)).unwrap();
    let updates = config["dnsconf"].as_array().unwrap();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0]["name"], "direct");
    assert_eq!(updates[0]["ipv4"]["netinterface"], "wan0");
    assert_eq!(updates[1]["name"], "replaced");
    assert_eq!(updates[1]["ipv6"]["domains"], json!(["new.example.net"]));
    assert!(updates[1].get("ipv4").is_none());
    assert!(
        result
            .declarations
            .iter()
            .all(|declaration| declaration.kind != "aur_packages")
    );
}

#[test]
fn networks_ddns_rejects_invalid_sources_and_duplicate_domains() {
    let root = workspace::new();
    for (topology, expected) in [
        ("", "references undeclared network :source"),
        (
            r#"wan :wan, interface: "wan0"
endpoint :source, "192.0.2.1", via: :wan"#,
            "cannot use remote endpoint :source",
        ),
        (
            r#"easytier :source do
  network_name "mesh"
  network_key_secret "@/secrets/mesh.age"
  peer "tcp://peer.example.net:11010"
end"#,
            "references :source, which has no declared local interface",
        ),
        (
            r#"wan :source, interface: "wan0"
ddns :other, token_secret: "@/secrets/other.age",
  ipv4: {domains: "HOME.EXAMPLE.NET"}"#,
            "already managed by",
        ),
    ] {
        workspace::host(
            root.path(),
            format!(
                r#"networks do
  ddns :home, token_secret: "@/secrets/home.age",
    ipv4: {{domains: "home.example.net", interface: :source}}
  {topology}
end
"#
            ),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert!(error.contains("hosts/lab.rb:2"), "{error}");
    }
}

#[test]
fn combines_features_and_applies_host_replacements_and_tombstones() {
    let root = workspace(
        "updates: {six: {token_secret: '@/secrets/second.age', ipv6: {domains: 'EXAMPLE.NET'}, ttl: 120},          first: nil}, extra_config: {lang: nil}, package: nil",
    );
    put(
        root.path(),
        "features/a/feature.rb",
        format!(
            "use_module 'network/ddns-go', updates: {{first: {HOME}, six: {HOME}}}, extra_config: {{lang: 'zh'}}"
        ),
    );
    put(
        root.path(),
        "features/b/feature.rb",
        "use_module 'network/ddns-go', updates: {wan: {token_secret: '@/secrets/router.age', ipv4: {domains: 'wan.example.net', interface: 'wan0'}}}",
    );
    let host = fs::read_to_string(root.path().join("hosts/lab.rb")).unwrap();
    put(
        root.path(),
        "hosts/lab.rb",
        format!("use_feature 'a'\nuse_feature 'b'\n{host}"),
    );
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert!(
        result
            .declarations
            .iter()
            .all(|entry| !matches!(entry.kind.as_str(), "packages" | "aur_packages"))
    );
    assert!(
        !result
            .declarations
            .iter()
            .any(|entry| entry.kind == "systemd_service")
    );
    assert!(
        !result
            .declarations
            .iter()
            .any(|entry| entry.kind == "systemd_sysuser")
    );
    let config: Value = serde_json::from_str(&rendered(&result.declarations)).unwrap();
    assert!(config.get("lang").is_none());
    assert_eq!(config["dnsconf"].as_array().unwrap().len(), 2);
    let six = &config["dnsconf"][0];
    assert_eq!(six["name"], "six");
    assert!(six.get("ipv4").is_none());
    assert_eq!(six["ipv6"]["url"], "https://api6.ipify.org");
    assert_eq!(six["ttl"], "120");
    let wan = &config["dnsconf"][1];
    assert_eq!(wan["ipv4"]["gettype"], "netInterface");
    assert_eq!(wan["ipv4"]["netinterface"], "wan0");
}

#[test]
fn preserves_url_order_and_renders_independently_of_mapping_order() {
    let a = "{token_secret: '@/secrets/a.age', ipv6: {domains: ['A.example.net', 'a.EXAMPLE.net'], urls: ['https://first.example.net/path?a=b', 'https://[2001:db8::1]:8443/ip', 'https://first.example.net/path?a=b']}}";
    let first = workspace(&format!(
        "updates: {{z: {HOME}, a: {a}}}, extra_config: {{lang: 'zh-CN'}}"
    ));
    let second = workspace(&format!(
        "extra_config: {{lang: 'zh-CN'}}, updates: {{a: {a}, z: {HOME}}}"
    ));
    let first = rendered(&evaluate(first.path(), "lab").unwrap().declarations);
    let second = rendered(&evaluate(second.path(), "lab").unwrap().declarations);
    assert_eq!(first, second);
    let config: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(config["lang"], "zh-CN");
    assert_eq!(
        config["dnsconf"][0]["ipv6"]["domains"],
        json!(["a.example.net"])
    );
    assert_eq!(
        config["dnsconf"][0]["ipv6"]["url"],
        "https://first.example.net/path?a=b,https://[2001:db8::1]:8443/ip"
    );
}

#[test]
fn rejects_invalid_and_conflicting_inputs() {
    for (options, diagnostic) in [
        ("updates: {}", "updates"),
        (
            "updates: {x: {token_secret: '@/secrets/a.age'}}",
            "ipv4 or ipv6",
        ),
        (
            "updates: {x: {token_secret: '../a', ipv4: {domains: 'a.example.net'}}}",
            "token_secret",
        ),
        (
            "updates: {x: {token: 'a', ipv4: {domains: 'a.example.net'}}}",
            "unknown keys",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: []}}}",
            "domains",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'localhost'}}}",
            "domain",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: '*.example.net'}}}",
            "domain",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv6: {domains: 'a.example.net', interface: 'wan0', urls: 'https://ip.example.net'}}}",
            "mutually exclusive",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net', interface: 'bad/interface'}}}",
            "interface",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net', urls: 'http://ip.example.net'}}}",
            "HTTPS",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net', urls: 'https://user@ip.example.net'}}}",
            "HTTPS",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net', urls: 'https://ip.example.net:65536'}}}",
            "port",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net', urls: 'https://ip.example.net,https://other.example.net'}}}",
            "HTTPS",
        ),
        (
            "updates: {x: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net', urls: []}}}",
            "urls",
        ),
    ] {
        let root = workspace(options);
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
    for (options, diagnostic) in [
        ("extra_config: {dnsconf: []}", "extra_config"),
        ("extra_config: {lang: 'x y'}", "lang"),
        ("package: 'ddns-go-bin'", "package"),
        ("interval_seconds: 60", "unknown module parameter"),
    ] {
        let root = workspace(&format!("updates: {{home: {HOME}}}, {options}"));
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{options}: {error}");
    }
    for (updates, diagnostic) in [
        (format!("a: {HOME}, b: {HOME}"), "already managed"),
        (format!("a: {HOME}, A: {HOME}"), "duplicate"),
        (
            "a: {token_secret: '@/secrets/a.age', ipv4: {domains: 'a.example.net'}, ttl: 30}"
                .to_owned(),
            "ttl",
        ),
    ] {
        let root = workspace(&format!("updates: {{{updates}}}"));
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(diagnostic), "{updates}: {error}");
    }
}
