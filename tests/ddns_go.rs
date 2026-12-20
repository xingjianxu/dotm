use std::fs;
use std::path::Path;

use dotm::build::{Declaration, FileData, FileFragment, evaluate};
use serde_json::{Value, json};
use tempfile::TempDir;

const CONFIG: &str = "/etc/ddns-go/config.yml";
const DROPIN: &str = "/etc/systemd/system/ddns-go.service.d/50-dotm-config.conf";
const HOME: &str =
    "{token_secret: '@/secrets/cloudflare.home.age', ipv4: {domains: 'Home.Example.Net'}}";

fn put(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn workspace(options: &str) -> TempDir {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "hosts/lab.rb",
        &format!("use_module 'network/ddns-go', {options}"),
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
fn declares_cloudflare_defaults_and_non_root_headless_service() {
    let root = workspace(&format!("updates: {{home: {HOME}}}"));
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    let declarations = result.declarations;
    assert_eq!(declaration(&declarations, "ddns-go").kind, "aur_packages");
    assert_eq!(declaration(&declarations, "jq").kind, "packages");
    let file = declaration(&declarations, CONFIG);
    assert_eq!(file.attributes["owner"], "root");
    assert_eq!(file.attributes["group"], "ddns-go");
    assert_eq!(file.attributes["mode"], 0o640);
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

    let dropin = declarations
        .iter()
        .find(|entry| entry.arguments == ["ddns-go.service", "50-dotm-config.conf"])
        .unwrap();
    let FileData::Plain { bytes } = &dropin.content.as_ref().unwrap().data else {
        panic!("expected a plain drop-in");
    };
    let text = std::str::from_utf8(bytes).unwrap();
    assert!(
        !text.contains("LoadCredential="),
        "unexpected LoadCredential in {text}"
    );
    assert!(
        !text.contains("%d/"),
        "unexpected credential path in {text}"
    );
    for setting in [
        "EnvironmentFile=\n",
        "User=ddns-go\n",
        "Group=ddns-go\n",
        "ExecStartPre=",
        "/etc/ddns-go/config.yml",
        "ExecStart=/usr/bin/ddns-go -noweb -f 300 -c /etc/ddns-go/config.yml",
        "StandardOutput=null",
        "StandardError=null",
    ] {
        assert!(text.contains(setting), "missing {setting} in {text}");
    }
    assert!(!text.lines().any(|line| line.starts_with("DynamicUser=")));
    assert!(
        !declarations
            .iter()
            .any(|entry| entry.kind == "systemd_sysuser")
    );
    assert!(declarations.iter().any(|entry| {
        entry.kind == "systemd_unit"
            && entry.arguments == ["ddns-go.service"]
            && entry.attributes["enabled"] == true
            && entry.attributes["try_restart_on"] == json!([CONFIG, DROPIN])
    }));
    assert!(!declarations.iter().any(|entry| entry.kind == "action"));
}

#[test]
fn combines_features_and_applies_host_replacements_and_tombstones() {
    let root = workspace(
        "updates: {six: {token_secret: '@/secrets/second.age', ipv6: {domains: 'EXAMPLE.NET'}, ttl: 120},          first: nil}, extra_config: {lang: nil}, package: nil, interval_seconds: 60",
    );
    put(
        root.path(),
        "features/a/feature.rb",
        &format!(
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
        &format!("use_feature 'a'\nuse_feature 'b'\n{host}"),
    );
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert!(
        result
            .declarations
            .iter()
            .all(|entry| !matches!(entry.kind.as_str(), "packages" | "aur_packages"))
    );
    let dropin = declaration(&result.declarations, "ddns-go.service");
    let FileData::Plain { bytes } = &dropin.content.as_ref().unwrap().data else {
        panic!("expected a plain drop-in");
    };
    let dropin = std::str::from_utf8(bytes).unwrap();
    assert!(dropin.contains("/usr/bin/id -u"));
    assert!(!dropin.lines().any(|line| {
        line.starts_with("User=") || line.starts_with("Group=") || line.starts_with("DynamicUser=")
    }));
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
        ("interval_seconds: 0", "interval_seconds"),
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
