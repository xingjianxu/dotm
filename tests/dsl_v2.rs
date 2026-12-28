#[path = "support/age_fixture.rs"]
mod age_fixture;
#[path = "support/bundle_assertions.rs"]
mod bundle_assertions;
#[path = "support/workspace.rs"]
mod workspace;

use dotm::build::{self, Evaluation, FileData};
use dotm::bundle;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use workspace::{dotm, host, put};

fn evaluate(source: &str) -> Evaluation {
    let dir = workspace::new();
    host(dir.path(), source);
    build::evaluate(dir.path(), "lab").unwrap()
}

fn reject(source: &str, expected: &str) {
    let dir = workspace::new();
    host(dir.path(), source);
    let error = build::evaluate(dir.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains(expected),
        "{source}: expected {expected:?} in {error}"
    );
}

fn manifest(root: &Path) -> (Value, bundle::VerifiedBundle) {
    let output = dotm(root)
        .args(["build", "-H", "lab", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    let report = &data["hosts"][0];
    let bytes = fs::read(report["path"].as_str().unwrap()).unwrap();
    (
        report.clone(),
        bundle::read_verified(&bytes, report["sha256"].as_str().unwrap()).unwrap(),
    )
}

fn file(e: &Evaluation, path: &str) -> String {
    let mut files = e
        .declarations
        .iter()
        .filter(|d| d.kind == "file" && d.arguments[0] == path);
    let entry = files
        .next()
        .unwrap_or_else(|| panic!("no declaration for {path}"));
    assert!(files.next().is_none(), "duplicate declaration for {path}");
    let FileData::Plain { bytes } = &entry.content.as_ref().unwrap().data else {
        panic!("sensitive file")
    };
    String::from_utf8(bytes.clone()).unwrap()
}

#[test]
fn marker_is_static_unique_and_host_local() {
    for bad in [
        "dsl 1",
        "dsl x",
        "dsl 2 if false",
        "if false; dsl 2; end",
        "dsl 2; dsl 2",
        "foo; dsl 2",
        "dsl 2, platform: :debian",
        "dsl 2, platform:",
        "dsl 2, *args",
        "dsl 2, **options",
        "dsl 2, platform: (raise 'executed')",
        "dsl 2 do; end",
    ] {
        reject(bad, "hosts/lab.rb:1");
    }
    let dir = workspace::new();
    let root = dir.path();
    host(
        root,
        "# comment\ndsl 2, platform: :arch\ninclude_file 'extra.rb'",
    );
    put(root, "extra.rb", "dsl 2 if false");
    put(root, "hosts/old/host.rb", "packages 'legacy'");
    put(root, "hosts/new/host.rb", "dsl 2\npackages :http_client");
    let output = dotm(root)
        .args(["build", "--all", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let reports = report["hosts"].as_array().unwrap();
    let result = |name: &str| reports.iter().find(|item| item["host"] == name).unwrap();
    assert!(result("lab")["errors"].to_string().contains("extra.rb:1"));
    assert_eq!(result("old")["status"], "ok");
    assert!(result("old").get("resolution").is_none());
    assert_eq!(result("new")["resolution"]["dsl"], 2);
    put(root, "extra.rb", "for_system { aur_packages 'foo' }");
    let error = build::evaluate(root, "lab").unwrap_err().to_string();
    assert!(
        error.contains("extra.rb:1") && error.contains("module"),
        "{error}"
    );
}

#[test]
fn versioned_bundle_requires_platform_and_retains_explanation_on_cache_hit() {
    let dir = workspace::new();
    let root = dir.path();
    host(
        root,
        "dsl 2\npackages :archive, :http_client, :json_query\nlogin_env :console, :ssh",
    );
    let (first, verified) = manifest(root);
    let (second, _) = manifest(root);
    assert_eq!(first, second);
    assert_eq!(first["resolution"]["platform"], "arch");
    let selections = first["resolution"]["selections"].as_array().unwrap();
    assert_eq!(selections.len(), 5);
    for implementation in ["libarchive", "curl", "jq", "arch/pam"] {
        assert!(
            selections
                .iter()
                .any(|i| i["implementation"] == implementation)
        );
    }
    let metadata = serde_json::to_value(&verified.manifest).unwrap();
    assert_eq!(metadata["target_platform"], "arch");
    assert!(metadata.get("resolution").is_none());
    for capability in ["target_platform", "login_scenarios"] {
        bundle_assertions::assert_capability_is_required(&verified, capability);
    }
    for value in [Value::Null, json!("unknown")] {
        let mut invalid = metadata.clone();
        invalid["target_platform"] = value;
        assert!(bundle_assertions::read_with_manifest(&verified, &invalid).is_err());
    }
    let mut missing = metadata;
    missing.as_object_mut().unwrap().remove("target_platform");
    assert!(bundle_assertions::read_with_manifest(&verified, &missing).is_err());
    host(root, "packages 'libarchive', 'curl', 'jq'");
    let (old, legacy) = manifest(root);
    assert!(old.get("resolution").is_none());
    assert!(
        serde_json::to_value(legacy.manifest)
            .unwrap()
            .get("target_platform")
            .is_none()
    );
    assert_ne!(old["sha256"], first["sha256"]);
}

#[test]
fn resolver_rejects_ambiguity_exclusivity_unsupported_options_and_cycles() {
    let output = Command::new("ruby")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["--disable-gems", "tests/dsl_v2/resolver.rb"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn software_primitives_belong_to_modules() {
    for command in [
        "packages 'curl'",
        "packages :archive, 'curl'",
        "aur_packages 'helper'",
        "systemd.enable 'ssh.service'",
        "caddy.host 'example.org', file_server: '/srv'",
        "action :x, command: ['/bin/true'], watch: ['/etc/x']",
        "login_shell '/bin/bash'",
        "package_config '/etc/abc', package: 'abc', content: 'x'",
    ] {
        reject(&format!("dsl 2\n{command}"), "hosts/lab.rb:2");
    }
    reject("dsl 2\npackages :curl", "unsupported Arch package");
    let dir = workspace::new();
    let root = dir.path();
    host(root, "dsl 2\nuse_feature 'pair'\nuse_module '@/tools'");
    put(
        root,
        "features/pair.rb",
        "packages :archive\nuse_module '@/tools'",
    );
    put(
        root,
        "modules/tools.rb",
        "scope :system\npackages 'one'\naur_packages 'two'",
    );
    let e = build::evaluate(root, "lab").unwrap();
    for (kind, name) in [
        ("packages", "one"),
        ("packages", "libarchive"),
        ("aur_packages", "two"),
    ] {
        assert_eq!(
            e.declarations
                .iter()
                .filter(|d| d.kind == kind && d.arguments[0] == name)
                .count(),
            1
        );
    }
    put(
        root,
        "modules/tools.rb",
        "web { site 'test' do; file_server '/srv'; end }",
    );
    assert!(
        build::evaluate(root, "lab")
            .unwrap_err()
            .to_string()
            .contains("modules/tools.rb:1")
    );
}

#[test]
fn web_compiles_once_and_preserves_by_key_overrides_and_source_locations() {
    let dir = workspace::new();
    let root = dir.path();
    put(
        root,
        "features/a.rb",
        "web { site('a.example.org') { file_server '/srv/a' } }",
    );
    put(
        root,
        "features/b.rb",
        "web { site('b.example.org') { reverse_proxy '127.0.0.1:8080' } }",
    );
    let mut rendered = Vec::new();
    for order in [["a", "b"], ["b", "a"]] {
        host(
            root,
            format!(
                "dsl 2\nuse_feature '{}'\nuse_feature '{}'\nuse_module 'network/caddy', package: nil, hosts: {{'a.example.org' => {{file_server: '/srv/z'}}}}",
                order[0], order[1]
            ),
        );
        let e = build::evaluate(root, "lab").unwrap();
        assert!(e.inputs.reusable);
        let text = file(&e, "/etc/caddy/Caddyfile");
        assert!(
            text.contains("/srv/z") && !text.contains("/srv/a") && text.contains("127.0.0.1:8080")
        );
        assert!(
            !e.declarations
                .iter()
                .any(|d| d.kind == "packages" || d.arguments.contains(&json!("nftables.service")))
        );
        rendered.push(text);
        let (report, _) = manifest(root);
        let web = &report["resolution"]["selections"][0];
        assert_eq!(web["reason"], "explicit");
        assert_eq!(web["sources"][0]["path"], "features/a.rb");
        assert_eq!(report["resolution"]["overrides"][0]["key"], "hosts");
        assert!(!report.to_string().contains("/srv/z"));
    }
    assert_eq!(rendered[0], rendered[1]);
    host(
        root,
        "dsl 2\nuse_feature 'a'\nweb { site('a.example.org') { file_server '/srv/z' } }",
    );
    let message = build::evaluate(root, "lab").unwrap_err().to_string();
    assert!(
        message.contains("features/a.rb:1") && message.contains("hosts/lab.rb:3"),
        "{message}"
    );
    for invalid in [
        "site('example.org') {}",
        "site('example.org/path') { file_server '/srv' }",
        "site('example.org') { file_server 'relative' }",
        "site('example.org') { reverse_proxy 'abc' }",
        "site('example.org') { file_server '/srv'; reverse_proxy 'host:80' }",
        "site('example.org') { use_module 'network/caddy' }",
    ] {
        reject(&format!("dsl 2\nweb {{ {invalid} }}"), "hosts/lab.rb:2");
    }
}

#[test]
fn v2_router_does_not_install_the_base_toolset_or_duplicate_sysctl() {
    let path = "/etc/sysctl.d/60-dotm-system.conf";
    let current = evaluate("dsl 2\nnetworks { router }");
    let contents = file(&current, path);
    assert!(contents.contains("net.ipv4.ip_forward = 1"));
    assert!(!current.declarations.iter().any(|d| d.kind == "packages"));
    assert_eq!(
        current
            .declarations
            .iter()
            .filter(|d| d.kind == "action")
            .count(),
        1
    );
    let legacy = evaluate("networks { router }");
    assert!(
        legacy
            .declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments.len() == 9)
    );
    let merged = evaluate(
        "dsl 2\nnetworks { router }\nuse_module 'system/base', sysctl: {'net/ipv4/conf/all/forwarding' => false}, package: ['btop']",
    );
    let contents = file(&merged, path);
    assert!(!contents.contains("ip_forward = 1"), "{contents}");
    assert!(contents.contains("net.ipv4.ip_forward = 0"), "{contents}");
    assert!(
        merged
            .declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments == [json!("btop")])
    );
}

#[test]
fn documented_gateway_reports_its_implementations_and_shares_dnsmasq() {
    let dir = workspace::new();
    let root = dir.path();
    let source = include_str!("../docs/spec/top-level-dsl.md")
        .split("```ruby\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    host(root, source);
    let (report, bundle) = manifest(root);
    let selections = report["resolution"]["selections"].as_array().unwrap();
    for (intent, implementation) in [
        ("connections", "network/networkmanager"),
        ("dhcp", "network/dnsmasq"),
        ("dns", "network/dnsmasq"),
        ("firewall", "network/nftables"),
        ("sysctl", "system/sysctl"),
        ("web", "network/caddy"),
    ] {
        assert!(
            selections
                .iter()
                .any(|s| s["capability"] == intent && s["implementation"] == implementation),
            "{report}"
        );
    }
    assert_eq!(
        bundle
            .manifest
            .declarations
            .iter()
            .filter(|d| d.kind == "file" && d.arguments[0] == "/etc/dnsmasq.conf")
            .count(),
        1
    );
    for args in [
        &["networks", "-H", "lab", "--explain"][..],
        &["ports", "-H", "lab", "--json"],
        &["check", "--all", "--build", "--json"],
    ] {
        let out = dotm(root).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn mesh_proxy_and_ddns_keep_provider_options_and_ciphertext_out_of_reports() {
    let dir = workspace::new();
    let root = dir.path();
    age_fixture::workspace_identity(root, &root.join("identity"));
    for key in ["office", "subscription", "dns"] {
        age_fixture::seal(root, key, b"synthetic fixture");
    }
    let source = include_str!("../docs/spec/top-level-dsl.md")
        .split("```ruby\n")
        .find(|snippet| snippet.contains("mesh :office do"))
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    host(root, source);
    let (report, _) = manifest(root);
    let selections = report["resolution"]["selections"].as_array().unwrap();
    for (capability, name) in [("mesh", "office"), ("proxy", "outbound"), ("ddns", "home")] {
        assert!(
            selections.iter().any(|s| s["capability"] == capability
                && s["name"] == name
                && s["reason"] == "explicit"),
            "{report}"
        );
    }
    assert!(!report.to_string().contains(".age"));
    assert!(!report.to_string().contains("peer.example.org"));
    let intent = "networks { ddns :home, ipv4: {domains: 'home.example.org'} }";
    host(
        root,
        format!("dsl 2\n{intent}\nuse_feature 'dyn', token: '../secrets/dns.age'"),
    );
    put(
        root,
        "features/dyn.rb",
        "param :token, required: true\nuse_module 'network/ddns-go', credentials: {home: params[:token]}",
    );
    manifest(root);
    reject(&format!("dsl 2\n{intent}"), "requires a credential");
    reject(
        &format!(
            "dsl 2\n{intent}\nuse_module 'network/ddns-go', credentials: {{'home' => '@/secret.age'}}"
        ),
        "no active update",
    );
    for bad in [
        "easytier :mesh",
        "mesh(:demo) { network_name 'private' }",
        "proxy :out, module: '@/private'",
        "proxy(:one) {}; proxy(:two) {}",
    ] {
        reject(&format!("dsl 2\nnetworks {{ {bad} }}"), "hosts/lab.rb:2");
    }
}

#[test]
fn account_privileges_are_opt_in_and_user_services_keep_their_scope() {
    let authorized = |e: &Evaluation| e.declarations.iter().any(|d| d.kind == "account_sudoers");
    assert!(authorized(&evaluate("default_user 'alice'")));
    let e = evaluate("dsl 2\ndefault_user 'alice'");
    assert!(!authorized(&e));
    assert!(!e.declarations.iter().any(|d| d.kind == "packages"));
    assert!(authorized(&evaluate(
        "dsl 2\naccount 'alice', admin: :passwordless"
    )));
    assert!(!authorized(&evaluate(
        "dsl 2\naccount 'alice', admin: :none"
    )));
    for command in [
        "default_user 'alice', nopasswd: false",
        "account 'alice', linger: true",
        "account 'alice', admin: true",
        "login_env 'sshd'",
    ] {
        reject(&format!("dsl 2\n{command}"), "hosts/lab.rb:2");
    }
    let e = evaluate(
        r#"dsl 2
account 'alice', keep_user_services: true
service :collect, command: ["/bin/true"], enabled: true
for_user 'alice' do
  service :collect, command: ["/bin/echo", "a b", "$HOME", "%s"], enabled: false
  schedule :rotate, command: ["/bin/true"], every: :weekly
end
for_user 'bob' do
  service :collect, command: ["/bin/true"], enabled: false
end"#,
    );
    assert!(
        e.declarations
            .iter()
            .any(|d| d.kind == "ensure_user" && d.attributes["linger"] == true)
    );
    let units = e
        .declarations
        .iter()
        .filter(|d| d.kind == "systemd_unit")
        .collect::<Vec<_>>();
    assert_eq!(
        units
            .iter()
            .filter(|d| d.arguments[0] == "dotm-collect.service")
            .count(),
        3
    );
    assert!(units.iter().any(
        |d| d.arguments[0] == "dotm-rotate.timer" && d.target_user.as_deref() == Some("alice")
    ));
    assert!(
        !units
            .iter()
            .any(|d| d.arguments[0] == "dotm-rotate.service")
    );
    for bad in [
        "service :x, command: ['relative'], enabled: true",
        "schedule :x, command: ['/bin/true'], every: :yearly",
        "service :x, command: ['/bin/true'], enabled: 1",
        "service :x, command: ['/bin/true'], enabled: true; schedule :x, command: ['/bin/true'], every: :daily",
    ] {
        reject(&format!("dsl 2\n{bad}"), "hosts/lab.rb:2");
    }
}

#[test]
fn generic_boot_policy_preserves_order_and_reserves_installer_arguments() {
    let e = evaluate(
        "dsl 2\nboot { kernel :lts; kernel :standard; kernel :desktop; kernel :hardened; params 'quiet' }",
    );
    let boot = e.declarations.iter().find(|d| d.kind == "boot").unwrap();
    assert_eq!(
        boot.attributes["kernels"],
        json!(["linux-lts", "linux", "linux-zen", "linux-hardened"])
    );
    assert_eq!(boot.attributes["kernel_params"], json!(["quiet"]));
    assert!(
        !evaluate("dsl 2")
            .declarations
            .iter()
            .any(|d| d.kind == "boot")
    );
    for bad in [
        "kernel :linux",
        "kernel :lts; kernel :lts",
        "params 'root=invalid'",
        "params 'ro'",
    ] {
        reject(&format!("dsl 2\nboot {{ {bad} }}"), "hosts/lab.rb:2");
    }
}

#[test]
fn network_explanation_distinguishes_valid_host_overrides_from_invalid_inputs() {
    let dir = workspace::new();
    let root = dir.path();
    let source = r#"dsl 2
networks do
  firewall do
    allow_input :api, protocol: :tcp, ports: 80
    allow_input :api, protocol: :tcp, ports: 8080
  end
end
use_module 'network/nftables', allow_input: {api: {protocol: :tcp, ports: 443}}
"#;
    host(root, source);
    let output = dotm(root)
        .args(["networks", "-H", "lab", "--explain"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("主机裁决")
            && text.contains("allow_input")
            && text.contains("hosts/lab.rb:8"),
        "{text}"
    );
    let e = build::evaluate(root, "lab").unwrap();
    let rules = file(&e, "/etc/nftables.conf");
    assert!(rules.contains("443") && !rules.contains("8080"));
    reject(&source.replace("8080", "65536"), "hosts/lab.rb:5");
}

#[test]
fn dsl2_cache_hit_needs_no_ruby_and_stale_input_cannot_reuse_a_selected_bundle() {
    let dir = workspace::new();
    let root = dir.path();
    host(root, "dsl 2\npackages :archive");
    let (first, _) = manifest(root);
    let hit = dotm(root)
        .env("PATH", "")
        .args(["build", "-H", "lab", "--json"])
        .output()
        .unwrap();
    assert!(hit.status.success(), "{hit:?}");
    let report: Value = serde_json::from_slice(&hit.stdout).unwrap();
    assert_eq!(report["hosts"][0], first);
    host(root, "dsl 2\npackages :json_query");
    let cache = bundle::Cache::at(root.join(".test-home/.cache/dotm/bundles"));
    assert!(
        cache
            .find_current(
                root,
                "lab",
                bundle::BundleSelector::Digest(first["sha256"].as_str().unwrap())
            )
            .unwrap()
            .is_none()
    );
    let (second, _) = manifest(root);
    assert_ne!(first["sha256"], second["sha256"]);
    assert_eq!(
        second["resolution"]["selections"][0]["implementation"],
        "jq"
    );
}

#[test]
fn package_union_and_tool_outputs_follow_explicit_module_policy() {
    let e = evaluate(
        r#"dsl 2
for_user "alice" do
  packages :archive, :json_query
  use_feature "shell"
end
for_user "bob" do
  packages :archive
  use_feature "shell"
end
use_module "shell/tools", package: nil
"#,
    );
    let pkgs = e
        .declarations
        .iter()
        .filter(|d| d.kind == "packages")
        .flat_map(|d| d.arguments.iter().filter_map(Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(pkgs.iter().filter(|p| **p == "libarchive").count(), 1);
    assert!(!pkgs.contains(&"fzf") && !pkgs.contains(&"zoxide"));
    assert!(
        e.declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments.contains(&json!("fish")))
    );
    let selected = evaluate(
        "dsl 2\ndefault_user 'alice'\nuse_feature 'dev', package: ['jq']\nuse_module 'dev/tools', package: ['ninja']",
    );
    assert!(
        selected
            .declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments == [json!("ninja")])
    );
    assert!(
        !selected
            .declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments.contains(&json!("jq")))
    );
}
