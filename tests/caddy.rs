use std::fs;
use std::path::Path;

use dotm::build::{Declaration, evaluate};
use dotm::bundle::{BlobContent, BlobData, Cache, VerifiedBundle, read_verified};
use serde_json::json;
use tempfile::TempDir;

const CONFIG: &str = "/etc/caddy/Caddyfile";

fn put(root: &Path, name: &str, contents: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn build(root: &Path) -> VerifiedBundle {
    assert!(evaluate(root, "lab").unwrap().inputs.reusable);
    let built = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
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

fn config(bundle: &VerifiedBundle) -> &str {
    let item = declaration(bundle, "file", CONFIG);
    let BlobData::Plain { blob } = &item.content.as_ref().unwrap().data else {
        panic!("expected a plain Caddyfile")
    };
    std::str::from_utf8(&bundle.blobs[blob]).unwrap()
}

#[test]
fn claims_ports_from_active_structured_site_addresses() {
    use dotm::build::PortValue;
    let dir = TempDir::new().unwrap();
    for (sites, expected) in [
        ("'gone.test' => nil", None),
        (
            "'http://example.test' => { body: 'respond ok' }, 'gone.test:8080' => nil",
            Some(PortValue::Single { port: 80 }),
        ),
        (
            "'https://[::1]:8443' => { body: 'respond ok' }, ':8443' => { body: 'respond ok' }",
            Some(PortValue::Single { port: 8443 }),
        ),
        (
            "'example.test' => {reverse_proxy: '127.0.0.1:3000'}, 'http://local.test:8080' => { body: 'respond ok' }",
            Some(PortValue::List {
                ports: vec![80, 443, 8080],
            }),
        ),
        (
            "'https://[::1]' => { body: 'respond ok' }",
            Some(PortValue::List {
                ports: vec![80, 443],
            }),
        ),
    ] {
        put(
            dir.path(),
            "hosts/lab.rb",
            &format!("use_module 'network/caddy', hosts: {{ {sites} }}"),
        );
        let result = evaluate(dir.path(), "lab").unwrap();
        assert!(result.inputs.reusable);
        assert_eq!(
            result.ports.len(),
            usize::from(expected.is_some()),
            "{sites}"
        );
        if let Some(value) = expected {
            assert_eq!(result.ports[0].name, "caddy");
            assert_eq!(result.ports[0].value, value);
        }
    }
    put(dir.path(), "ports.rb", "port :caddy, 8443");
    put(
        dir.path(),
        "hosts/lab.rb",
        "caddy.host ':8080', body: 'respond ok'",
    );
    let error = evaluate(dir.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains(":caddy claim and override conflict"),
        "{error}"
    );
}

#[test]
fn claims_http_redirects_for_dns_sites_with_explicit_ports_in_generated_config() {
    use dotm::build::PortValue;
    let dir = TempDir::new().unwrap();
    for (address, caddyfile, expected) in [
        ("https://example.test:8443", "nil", vec![80, 8443]),
        ("example.test:8443", "nil", vec![80, 8443]),
        ("*.example.test:8443", "nil", vec![80, 8443]),
        ("example.test:80", "nil", vec![80]),
        (":8443", "nil", vec![8443]),
        ("http://example.test:8080", "nil", vec![8080]),
        ("https://127.0.0.1:8443", "nil", vec![8443]),
        ("[::1]:8443", "nil", vec![8443]),
        (
            "https://example.test:8443",
            r#""{\n auto_https disable_redirects\n}""#,
            vec![8443],
        ),
    ] {
        put(
            dir.path(),
            "hosts/lab.rb",
            &format!(
                "use_module 'network/caddy', caddyfile: {caddyfile}\ncaddy.host '{address}', body: 'respond ok'"
            ),
        );
        let result = evaluate(dir.path(), "lab").unwrap();
        let expected = match expected.as_slice() {
            [port] => PortValue::Single { port: *port },
            _ => PortValue::List { ports: expected },
        };
        assert!(result.inputs.reusable);
        assert_eq!(result.ports.len(), 1);
        assert_eq!(result.ports[0].name, "caddy");
        assert_eq!(result.ports[0].value, expected, "{address} / {caddyfile}");
    }

    put(
        dir.path(),
        "hosts/lab.rb",
        "port :app, fixed: 80\ncaddy.host 'https://example.test:8443', body: 'respond ok'",
    );
    let error = evaluate(dir.path(), "lab").unwrap_err().to_string();
    for detail in [
        "port 80 conflict",
        ":app at hosts/lab.rb:1",
        ":caddy at builtin/",
    ] {
        assert!(error.contains(detail), "{error}");
    }
}

#[test]
fn site_shortcuts_merge_with_native_config_and_use_the_packaged_unit() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    put(
        root,
        "features/proxy.rb",
        "caddy.host 'api.example.test', reverse_proxy: '127.0.0.1:3000'\n",
    );
    put(
        root,
        "features/files.rb",
        "caddy.host 'docs.example.test', file_server: '/srv/site docs'\n",
    );
    put(
        root,
        "hosts/lab/Caddyfile",
        "old.example.test {\n\trespond old\n}\n",
    );
    put(
        root,
        "hosts/lab/app.caddy",
        "respond \"{http.request.host}\"\n",
    );
    let host = "caddy.host 'app.example.test', body: resource_text('app.caddy')\nuse_module 'network/caddy', package: 'caddy-cloudflare', caddyfile: resource_text('Caddyfile'), extra_config: 'import /etc/caddy/conf.d/*.caddy'\n";
    put(
        root,
        "hosts/lab.rb",
        &format!("use_feature 'files'\nuse_feature 'proxy'\n{host}"),
    );
    let built = build(root);
    let raw = config(&built);
    assert!(raw.starts_with("# Managed by dotm (builtin/network/caddy)\nold.example.test {"));
    assert!(raw.contains("api.example.test {\n\treverse_proxy 127.0.0.1:3000\n}"));
    assert!(raw.contains("app.example.test {\nrespond \"{http.request.host}\"\n}"));
    assert!(raw.contains("docs.example.test {\n\troot * \"/srv/site docs\"\n\tfile_server\n}"));
    assert!(raw.ends_with("import /etc/caddy/conf.d/*.caddy\n"));
    assert_eq!(built.manifest.declarations.len(), 4);
    declaration(&built, "aur_packages", "caddy-cloudflare");
    let unit = declaration(&built, "systemd_unit", "caddy.service");
    assert_eq!(
        unit.attributes["refuse_if_active"],
        json!(["caddy-api.service"])
    );
    let file = declaration(&built, "file", CONFIG);
    assert_eq!(
        file.attributes["package_config"],
        serde_json::json!({"package": "caddy-cloudflare", "service": "caddy.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!file.attributes.contains_key(attribute), "{attribute}");
    }
    let validator = &file.attributes["validate"];
    assert_eq!(validator.as_array().unwrap().last().unwrap(), "%s");
    assert!(validator.to_string().contains("/var/lib/caddy/envfile"));
    assert!(validator.to_string().contains("--expand-environment=no"));
    let action = declaration(&built, "action", "apply-caddy-config");
    assert_eq!(action.attributes["watch"], json!([CONFIG]));
    let action_command = action.attributes["command"].as_array().unwrap();
    assert_eq!(action_command.last().unwrap(), "reload");
    assert_eq!(
        action_command.as_slice(),
        &validator.as_array().unwrap()[..action_command.len()]
    );
    put(
        root,
        "hosts/lab.rb",
        &format!("use_feature 'proxy'\nuse_feature 'files'\n{host}"),
    );
    assert_eq!(config(&build(root)), raw);
    put(root, "hosts/lab/app.caddy", "respond updated\n");
    assert!(config(&build(root)).contains("respond updated"));
}

#[test]
fn host_can_override_or_remove_an_inherited_site() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    put(
        root,
        "features/a.rb",
        "caddy.host 'app.example.test', body: 'respond a'",
    );
    put(
        root,
        "features/b.rb",
        "caddy.host 'app.example.test', body: 'respond b'",
    );
    let host = "use_feature 'a'\nuse_feature 'b'\n";
    put(root, "hosts/lab.rb", host);
    let error = evaluate(root, "lab").unwrap_err().to_string();
    for fragment in ["app.example.test", "features/a.rb:1", "features/b.rb:1"] {
        assert!(error.contains(fragment), "{error}");
    }
    put(
        root,
        "hosts/lab.rb",
        &format!("{host}caddy.host 'app.example.test', body: 'respond override'"),
    );
    let overridden = build(root);
    declaration(&overridden, "packages", "caddy");
    assert!(config(&overridden).contains("admin unix//run/caddy/admin.socket"));
    assert!(config(&overridden).contains("respond override"));
    put(
        root,
        "hosts/lab.rb",
        &format!(
            "{host}use_module 'network/caddy', package: nil, on_change: :restart, hosts: {{ 'app.example.test' => nil }}"
        ),
    );
    let removed = build(root);
    assert_eq!(
        config(&removed),
        "# Managed by dotm (builtin/network/caddy)\n{\n\tadmin unix//var/lib/caddy/admin.socket\n}\n"
    );
    assert_eq!(removed.manifest.declarations.len(), 3);
    assert_eq!(
        declaration(&removed, "action", "apply-caddy-config").attributes["command"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "restart"
    );
}

#[test]
fn rejects_invalid_structured_inputs_at_build_time() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for (code, expected) in [
        (
            "caddy.host 'foo.test, bar.test', body: 'respond hi'",
            "site address",
        ),
        (
            "caddy.host 'foo.test:65536', body: 'respond hi'",
            "site address",
        ),
        ("caddy.host 'foo.test', reverse_proxy: []", "reverse_proxy"),
        (
            "caddy.host 'foo.test', reverse_proxy: 'upstream {', body: 'respond hi'",
            "one of",
        ),
        (
            "caddy.host 'foo.test', reverse_proxy: 'upstream {'",
            "reverse_proxy",
        ),
        (
            "caddy.host 'foo.test', file_server: 'relative'",
            "file_server",
        ),
        ("caddy.host 'foo.test', body: nil", "body"),
        (
            "use_module 'network/caddy', extra_config: 'import /etc/caddy/conf.d/../secrets'",
            "extra_config",
        ),
        (
            "use_module 'network/caddy', package: 'caddy-custom'",
            "package",
        ),
        (
            "use_module 'network/caddy', on_change: 'reload'",
            "on_change",
        ),
    ] {
        put(root, "hosts/lab.rb", code);
        let error = evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{code}: {error}");
    }
}

#[test]
fn packaged_profiles_validate_with_service_filesystem_limits_and_default_to_local_sockets() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    for (package, socket, writable) in [
        ("caddy", "/run/caddy/admin.socket", "/run/caddy"),
        (
            "caddy-cloudflare",
            "/var/lib/caddy/admin.socket",
            "/var/lib/caddy",
        ),
    ] {
        put(
            root,
            "hosts/lab.rb",
            &format!(
                "use_module 'network/caddy', package: '{package}'\ncaddy.host 'example.test', body: 'respond ready'"
            ),
        );
        let built = build(root);
        assert!(config(&built).contains(&format!("admin unix/{socket}")));
        let validator = declaration(&built, "file", CONFIG).attributes["validate"].to_string();
        for expected in [
            "ProtectHome=true",
            "ProtectSystem=strict",
            "PrivateTmp=true",
            writable,
        ] {
            assert!(validator.contains(expected), "{expected}: {validator}");
        }
    }
}
