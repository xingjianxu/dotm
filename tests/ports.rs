use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Output};

use dotm::build::{self, BuildErrorKind, PortEntry, PortStatus, PortValue};
use dotm::bundle::{BundleSelector, Cache};
use dotm::config::{self, ConfigPaths};
use dotm::state::StatePaths;
use serde_json::{Value, json};
use tempfile::TempDir;

fn put(root: &Path, path: &str, source: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

fn fixture(host: &str, files: &[(&str, &str)]) -> TempDir {
    let workspace = TempDir::new().unwrap();
    put(workspace.path(), "hosts/lab.rb", host);
    for (path, source) in files {
        put(workspace.path(), path, source);
    }
    workspace
}

fn evaluate(workspace: &TempDir) -> Value {
    let evaluation = build::evaluate(workspace.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    serde_json::to_value(evaluation).unwrap()
}

fn rejects(host: &str, files: &[(&str, &str)], expected: &[&str]) {
    let workspace = fixture(host, files);
    let error = build::evaluate(workspace.path(), "lab").unwrap_err();
    assert_eq!(error.kind, BuildErrorKind::Ruby);
    for part in expected {
        assert!(
            error.to_string().contains(part),
            "{error}\nmissing {part:?}"
        );
    }
}

#[test]
fn normalizes_and_exports_ports_with_sorted_unique_claims() {
    let workspace = fixture(
        r#"port :web, [8081, 8080, 8081]
ports ssh: 2222, unused: 443
ports do
  port :web, [8080, 8081]
  ports unused: [443], inactive: 2222
end
raise unless port(:web, default: 80) == [8080, 8081]
2.times { raise unless port(:ssh, fixed: [2222], shared: true) == [2222] }
raise unless port(:reserved, reserve: 15888...15900) == (15888..15899)
raise unless port(:explicit, claim: 65535) == 65535
raise unless port(:inactive) == 2222
include_file "a.rb"
"#,
        &[("a.rb", "port :web, default: 443\n")],
    );
    let result = evaluate(&workspace);
    assert_eq!(
        result["ports"],
        json!([
            {"name": "explicit", "status": "active", "value": {"kind": "single", "port": 65535},
             "shared": false, "source": {"path": "hosts/lab.rb", "line": 10},
             "claims": [{"path": "hosts/lab.rb", "line": 10}]},
            {"name": "inactive", "status": "defined", "value": {"kind": "single", "port": 2222},
             "shared": false, "source": {"path": "hosts/lab.rb", "line": 5}, "claims": []},
            {"name": "reserved", "status": "reserved", "value": {"kind": "range", "start": 15888, "end": 15899},
             "shared": false, "source": {"path": "hosts/lab.rb", "line": 9},
             "claims": [{"path": "hosts/lab.rb", "line": 9}]},
            {"name": "ssh", "status": "fixed", "value": {"kind": "list", "ports": [2222]},
             "shared": true, "source": {"path": "hosts/lab.rb", "line": 8},
             "claims": [{"path": "hosts/lab.rb", "line": 8}]},
            {"name": "unused", "status": "defined", "value": {"kind": "single", "port": 443},
             "shared": false, "source": {"path": "hosts/lab.rb", "line": 2}, "claims": []},
            {"name": "web", "status": "active", "value": {"kind": "list", "ports": [8080, 8081]},
             "shared": false, "source": {"path": "hosts/lab.rb", "line": 1},
             "claims": [{"path": "a.rb", "line": 1}, {"path": "hosts/lab.rb", "line": 7}]}
        ])
    );
    let entries: Vec<PortEntry> = serde_json::from_value(result["ports"].clone()).unwrap();
    assert_eq!(entries[2].status, PortStatus::Reserved);
    assert_eq!(
        entries[2].value,
        PortValue::Range {
            start: 15888,
            end: 15899,
        }
    );
    assert_eq!(serde_json::to_value(&entries).unwrap(), result["ports"]);
}

#[test]
fn catalog_prefers_host_overrides_and_supports_cross_host_lookup() {
    let workspace = fixture(
        r#"port :ssh, 2203
raise unless port(:ssh, host: "lab") == 2203
raise unless port(:ssh, host: "other") == [2202, 2204]
raise unless port(:ssh, host: "third") == 2200
raise unless port(:web) == 8081 && port(:global) == 80
port :ssh, default: 22
port :web, default: 8080
"#,
        &[(
            "ports.rb",
            r#"port :ssh, 2200
ports do
  port :web, 8080
  ports global: 80
end
for_host "lab" do
  port :ssh, 2201
end
for_host "lab" do
  ports web: 8081
  port :ssh, [2201]
end
for_host "other" do
  ports ssh: [2204, 2202, 2204], private_port: 90
end
"#,
        )],
    );
    let result = evaluate(&workspace);
    assert_eq!(result["ports"].as_array().unwrap().len(), 3);
    assert_eq!(result["ports"][0]["status"], "defined");
    assert_eq!(result["ports"][1]["source"]["path"], "hosts/lab.rb");
    assert_eq!(
        result["ports"][2]["source"],
        json!({"path": "ports.rb", "line": 10})
    );
    assert!(result["inputs"]["read_files"]["ports.rb"].is_string());
}

#[test]
fn catalog_changes_invalidate_a_reusable_bundle_cache() {
    let workspace = fixture(
        "puts 'evaluated'\nfile '/port', content: port(:web, default: 8080).to_s\n",
        &[],
    );
    let root = workspace.path();
    let cache_dir = root.join(".cache");
    let cache = Cache::at(cache_dir.clone());
    let absent = evaluate(&workspace);
    assert!(
        absent["inputs"]["missing_paths"]
            .as_array()
            .unwrap()
            .contains(&json!("ports.rb"))
    );
    let mut legacy_inputs = absent["inputs"].clone();
    legacy_inputs["missing_paths"] = json!(["hosts/lab/host.rb"]);
    let legacy_inputs: build::Inputs = serde_json::from_value(legacy_inputs).unwrap();
    assert!(legacy_inputs.matches_workspace(root));
    let first = cache.build(root, "lab").unwrap();
    assert_eq!(first.logs, b"evaluated\n");
    assert!(cache.build(root, "lab").unwrap().logs.is_empty());

    put(root, "ports.rb", "ports web: 8081\n");
    assert!(!legacy_inputs.matches_workspace(root));
    let added = cache.build(root, "lab").unwrap();
    assert_eq!(added.logs, b"evaluated\n");
    assert_ne!(
        first.info.workspace_fingerprint,
        added.info.workspace_fingerprint
    );
    assert_ne!(first.info.sha256, added.info.sha256);
    assert!(cache.build(root, "lab").unwrap().logs.is_empty());

    put(root, "ports.rb", "port :web, 8082\n");
    let changed = cache.build(root, "lab").unwrap();
    assert_eq!(changed.logs, b"evaluated\n");
    assert_ne!(
        added.info.workspace_fingerprint,
        changed.info.workspace_fingerprint
    );
    assert_ne!(added.info.sha256, changed.info.sha256);
    fs::remove_file(root.join("ports.rb")).unwrap();
    let removed = cache.build(root, "lab").unwrap();
    assert_eq!(
        removed.info.workspace_fingerprint,
        first.info.workspace_fingerprint
    );
    assert_eq!(removed.info.sha256, first.info.sha256);
    assert!(cache.build(root, "lab").unwrap().logs.is_empty());
    let index: Value =
        serde_json::from_slice(&fs::read(cache_dir.join("index.json")).unwrap()).unwrap();
    assert!(
        index["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["inputs"]["reusable"] == true)
    );
}

#[test]
fn version_six_cache_requires_evaluation_before_reusing_a_bundle() {
    let workspace = fixture("puts 'evaluated'\n", &[("hosts/other.rb", "")]);
    let root = workspace.path();
    let cache_dir = TempDir::new().unwrap();
    let cache = Cache::at(cache_dir.path().to_owned());
    let first = cache.build(root, "lab").unwrap();
    let other = cache.build(root, "other").unwrap();
    let index_path = cache_dir.path().join("index.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
    index["version"] = json!(6);
    fs::write(&index_path, serde_json::to_vec(&index).unwrap()).unwrap();

    assert!(
        cache
            .find_current(root, "lab", BundleSelector::Digest(&first.info.sha256))
            .unwrap()
            .is_none()
    );
    let rebuilt = cache.build(root, "lab").unwrap();
    assert_eq!(rebuilt.logs, b"evaluated\n");
    assert_eq!(rebuilt.info.sha256, first.info.sha256);
    assert!(rebuilt.info.path.is_file());
    assert!(!other.info.path.exists());
    assert!(cache.build(root, "lab").unwrap().logs.is_empty());
}

#[test]
fn precollects_host_includes_and_unit_port_literals_without_claiming_them() {
    let workspace = fixture(
        r#"raise unless port(:later) == [6000, 6001]
raise unless port(:ssh) == 2222
raise unless port(:feature_port) == 7070
raise unless port(:module_port) == 5050
raise unless port(:module_fixed) == 5051
include_file "shared/outer.rb"
use_feature "demo"
use_module "@/demo"
port :unclaimed_default, claim: 4
"#,
        &[
            ("shared/outer.rb", "include_file 'shared/inner.rb'\n"),
            (
                "shared/inner.rb",
                "ports do\n  ports later: [6001, 6000]\n  port :ssh, 2222\nend\n",
            ),
            (
                "features/demo.rb",
                "scope :system\nparam :p, default: port(:feature_port, default: 7070)\nport :ssh, default: 22\n",
            ),
            (
                "modules/demo.rb",
                "scope :system\nparam(:p, default: port(:module_port, default: 0x13ba))\nport :module_fixed, fixed: 5051\n",
            ),
        ],
    );
    let result = evaluate(&workspace);
    assert_eq!(result["ports"][1]["status"], "defined");
    assert_eq!(
        result["ports"][1]["source"],
        json!({"path": "shared/inner.rb", "line": 2})
    );
    assert_eq!(result["ports"][2]["status"], "fixed");

    let workspace = fixture(
        "port :other, fixed: 5050\nuse_module '@/demo'\n",
        &[(
            "modules/demo.rb",
            "return\nport :candidate, default: 5050\n",
        )],
    );
    let result = evaluate(&workspace);
    assert_eq!(result["ports"].as_array().unwrap().len(), 1);
    assert_eq!(result["ports"][0]["name"], "other");
}

#[test]
fn forward_reads_must_agree_with_executed_declarations() {
    for declaration in ["default: 8080", "fixed: 8080", "reserve: 8080..8081"] {
        let module = format!("if false\n  port :web, {declaration}\nend");
        rejects(
            "file '/listener', content: port(:web).to_s\nuse_module '@/optional'",
            &[("modules/optional.rb", &module)],
            &[":web", "hosts/lab.rb:1", "modules/optional.rb:2"],
        );
    }
    rejects(
        "file '/listener', content: port(:web).to_s\nreturn\nport :web, 8080",
        &[],
        &[":web", "hosts/lab.rb:1", "hosts/lab.rb:3"],
    );
    rejects(
        "file '/listener', content: port(:web).to_s\nuse_module '@/actual'\nreturn\nport :web, 8080",
        &[("modules/actual.rb", "port :web, default: 8081")],
        &[
            ":web",
            "8080",
            "8081",
            "hosts/lab.rb:1",
            "modules/actual.rb:1",
        ],
    );
}

#[test]
fn skipped_host_overrides_leave_sshd_and_the_live_catalog_unchanged() {
    let workspace = fixture(
        "raise unless port(:web) == 80\nuse_module 'network/sshd'\nreturn\nports sshd: 2222, web: 8080, unused: 9999",
        &[("ports.rb", "port :web, 80")],
    );
    let result = build::evaluate(workspace.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert_eq!(result.ports.len(), 2);
    assert_eq!(result.ports[0].value, PortValue::Single { port: 22 });
    assert_eq!(result.ports[1].value, PortValue::Single { port: 80 });
    assert_eq!(result.ports[1].source.path, "ports.rb");
    let config = result
        .declarations
        .iter()
        .find(|d| d.arguments == ["/etc/ssh/sshd_config"])
        .unwrap();
    let build::FileData::Plain { bytes } = &config.content.as_ref().unwrap().data else {
        panic!("expected sshd config");
    };
    let listener_lines: Vec<_> = std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("Port "))
        .collect();
    assert_eq!(listener_lines, ["Port 22"]);
}

#[test]
fn invalid_ports_and_unavailable_dependencies_only_fail_when_reached() {
    let baseline = evaluate(&fixture("", &[]));
    let files = [
        ("invalid.rb", "if ("),
        ("modules/invalid.rb", "if ("),
        ("features/invalid.rb", "if ("),
        ("bad_encoding.rb", "# encoding: no_such_encoding\n"),
        ("modules/bad_encoding.rb", "# encoding: no_such_encoding\n"),
    ];
    for (call, expected) in [
        ("include_file 'missing.rb'", "cannot read missing.rb"),
        ("use_module '@/missing'", "no workspace module"),
        ("use_feature 'missing'", "no feature"),
        ("include_file 'invalid.rb'", "invalid.rb"),
        ("use_module '@/invalid'", "modules/invalid.rb"),
        ("use_feature 'invalid'", "features/invalid.rb"),
        ("include_file 'bad_encoding.rb'", "no_such_encoding"),
        ("use_module '@/bad_encoding'", "no_such_encoding"),
        ("ports invalid: 65536", "1..65535"),
    ] {
        let skipped = evaluate(&fixture(&format!("return\n{call}"), &files));
        assert_eq!(
            skipped["inputs"]["missing_paths"], baseline["inputs"]["missing_paths"],
            "{call}"
        );
        rejects(call, &files, &[expected]);
    }
}

#[test]
fn keyword_splats_use_rubys_effective_port_values() {
    let workspace = fixture(
        r#"overrides = {web: 8181, admin: 9000}
ports web: 8080, **overrides
raise unless port(:web) == 8181
raise unless port(:admin) == 9000
"#,
        &[],
    );
    let ports = &evaluate(&workspace)["ports"];
    assert_eq!(ports[0]["value"]["port"], 9000);
    assert_eq!(ports[1]["value"]["port"], 8181);
    rejects(
        "file '/listener', content: port(:web).to_s\noverrides = {web: 8181}\nports web: 8080, **overrides",
        &[],
        &[":web", "hosts/lab.rb:1", "not registered"],
    );
}

#[test]
fn catalog_closures_cannot_be_used_after_catalog_evaluation() {
    for catalog in [
        "$late = -> { for_host('other') {} }",
        "$late = -> { port :web, 80 }",
        "$late = -> { ports web: 80 }",
        "$late = -> { ports {} }",
        "for_host('lab') { $late = -> { port :web, 80 } }",
        "ports { $late = -> { ports web: 80 } }",
    ] {
        rejects("$late.call", &[("ports.rb", catalog)], &["ports.rb:1"]);
    }
}

#[test]
fn nftables_can_read_sshd_before_the_module_is_enabled() {
    let firewall = "use_module 'network/nftables', role: :host, allow_input: { ssh: { protocol: :tcp, ports: port(:sshd) } }";
    let workspace = fixture(
        "",
        &[
            ("features/outer.rb", "use_feature 'inner'"),
            ("features/inner.rb", "use_module '@/network'"),
            ("modules/network.rb", "use_module 'network/sshd'"),
        ],
    );
    for (activation, number) in [
        ("use_module 'network/sshd'", 22),
        ("use_module 'network/sshd'\nport :sshd, 2222", 2222),
        ("use_feature 'outer'", 22),
        ("use_module '@/network'", 22),
    ] {
        put(
            workspace.path(),
            "hosts/lab.rb",
            &format!("{firewall}\n{activation}"),
        );
        let result = build::evaluate(workspace.path(), "lab").unwrap();
        assert!(result.inputs.reusable);
        assert_eq!(result.ports.len(), 1);
        assert_eq!(result.ports[0].value, PortValue::Single { port: number });
        let rules = result
            .declarations
            .iter()
            .find(|d| d.arguments == ["/etc/nftables.conf"])
            .unwrap();
        let build::FileData::Plain { bytes } = &rules.content.as_ref().unwrap().data else {
            panic!("expected nftables rules");
        };
        assert!(String::from_utf8_lossy(bytes).contains(&format!("tcp dport {number} accept")));
    }
    rejects(
        &format!("{firewall}\nuse_module 'network/sshd', ports: 2222"),
        &[],
        &[":sshd", "frozen", "hosts/lab.rb:1"],
    );
}

#[test]
fn walking_literal_port_dependencies_preserves_cycle_diagnostics() {
    for (call, path, diagnostic) in [
        ("use_feature 'loop'", "features/loop.rb", "feature cycle"),
        ("use_module '@/loop'", "modules/loop.rb", "module cycle"),
    ] {
        let files = [(path, call)];
        assert_eq!(
            evaluate(&fixture(&format!("return\n{call}"), &files))["ports"],
            json!([])
        );
        rejects(call, &files, &[diagnostic, "hosts/lab.rb:1", path]);
    }
}

#[test]
fn built_in_listeners_conflict_across_module_boundaries() {
    let easytier = "use_module 'network/easytier', network_name: 'mesh', network_key_secret: '@/secrets/key.age', listeners: 'udp://[::]:11010'";
    for (number, module, port_name) in [
        (22, "use_module 'network/sshd'", ":sshd"),
        (445, "use_module 'network/smbd'", ":smb"),
        (
            3702,
            "use_module 'network/smbd', discovery: :wsd",
            ":smb_wsd",
        ),
        (15888, easytier, ":easytier_rpc"),
        (11010, easytier, ":easytier"),
    ] {
        rejects(
            &format!("port :app, claim: {number}\n{module}"),
            &[],
            &[
                &format!("port {number} conflict"),
                ":app",
                port_name,
                "hosts/lab.rb:1",
                "builtin/modules/network/",
            ],
        );
    }
    rejects(
        "caddy.host 'example.test', body: 'respond ok'\nuse_module 'network/xray', role: :server, uuid_secret: '@/secrets/uuid.age', private_key_secret: '@/secrets/key.age'",
        &[],
        &[
            "port 443 conflict",
            ":caddy",
            ":xray_server",
            "caddy/module.rb:",
            "xray/module.rb:",
        ],
    );
}

#[test]
fn reports_late_changes_at_the_first_read_and_write_locations() {
    rejects(
        "port :web, default: 8080\ninclude_file 'read.rb'\nport(:web)\nvalue = 8081\nport :web, value\n",
        &[("read.rb", "port(:web)\n")],
        &["hosts/lab.rb:1", "hosts/lab.rb:5", "frozen", ":web"],
    );
    rejects(
        "port(:web)\nuse_module '@/demo'\n",
        &[(
            "modules/demo.rb",
            "port :web, default: 80\nvalue = 81\nport :web, claim: value\n",
        )],
        &["hosts/lab.rb:1", "modules/demo.rb:3", "frozen", ":web"],
    );
    rejects(
        "port :web, 80\ninclude_file 'read.rb'\nnumber = 81\nports web: number",
        &[("read.rb", "port(:web)")],
        &["read.rb:1", "hosts/lab.rb:4", "frozen", ":web"],
    );
    let workspace = fixture(
        "port :ssh, default: 22\nport(:ssh)\nvalue = [22, 22]\nport :ssh, value\nport :ssh, claim: 22\n",
        &[],
    );
    assert_eq!(evaluate(&workspace)["ports"][0]["value"]["port"], 22);
}

#[test]
fn a_returned_default_cannot_diverge_from_rendered_config() {
    for write in [
        "port :web, claim: 81",
        "port :web, fixed: 81",
        "port :web, number",
    ] {
        rejects(
            &format!(
                "file '/listener', content: port(:web, default: 80).to_s\nnumber = 81\n{write}"
            ),
            &[],
            &[
                ":web",
                "80",
                "81",
                "frozen",
                "hosts/lab.rb:1",
                "hosts/lab.rb:3",
            ],
        );
    }
}

#[test]
fn detects_conflicting_overrides_and_default_declarations() {
    for (host, catalog, locations) in [
        (
            "port :web, 80\nports web: 81\n",
            "",
            ["hosts/lab.rb:1", "hosts/lab.rb:2"],
        ),
        (
            "",
            "ports web: 80\nport :web, 81\n",
            ["ports.rb:1", "ports.rb:2"],
        ),
        (
            "",
            "for_host('lab') { port :web, 80 };\nfor_host('lab') { ports web: 81 }\n",
            ["ports.rb:1", "ports.rb:2"],
        ),
        (
            "port :web, default: 80\nport :web, default: 81\n",
            "",
            ["hosts/lab.rb:1", "hosts/lab.rb:2"],
        ),
    ] {
        rejects(
            host,
            &[("ports.rb", catalog)],
            &[":web", "conflict", locations[0], locations[1]],
        );
    }
    let workspace = fixture("port :web, default: 80\nport :web, default: [80]\n", &[]);
    assert_eq!(
        evaluate(&workspace)["ports"][0]["claims"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn detects_overlaps_across_active_fixed_and_reserved_ports() {
    for (first, second, collision) in [
        ("default: [99, 80]", "default: [81, 80]", "80"),
        ("fixed: 80", "default: 80", "80"),
        ("reserve: 80..82", "claim: [82, 83]", "82"),
        ("reserve: [80, 82]", "reserve: 81...83", "82"),
        ("default: 80, shared: true", "claim: 80", "80"),
        ("reserve: 80", "fixed: 80, shared: true", "80"),
    ] {
        rejects(
            &format!("port :first, {first}\ninclude_file 'second.rb'\n"),
            &[("second.rb", &format!("port :second, {second}\n"))],
            &[
                collision,
                ":first",
                ":second",
                "hosts/lab.rb:1",
                "second.rb:1",
            ],
        );
    }
    let workspace = fixture(
        "port :first, default: 80, shared: true\nport :second, fixed: [80], shared: true\nport :unclaimed, 80\nport(:unclaimed)\n",
        &[],
    );
    let result = evaluate(&workspace);
    assert_eq!(result["ports"][0]["shared"], true);
    assert_eq!(result["ports"][1]["shared"], true);
    assert_eq!(result["ports"][2]["shared"], false);
}

#[test]
fn fixed_reserved_and_claimed_ports_enforce_their_binding_rules() {
    for (host, expected) in [
        ("port :web, 81\nport :web, fixed: 80\n", "fixed"),
        ("port :web, fixed: 80\nport :web, fixed: 81\n", "fixed"),
        ("port :web, 80\nport :web, reserve: 80\n", "reserve"),
        (
            "port :web, reserve: 80..82\nport :web, reserve: [80, 82]\n",
            "reserve",
        ),
        ("port :web, 80\nport :web, claim: 81\n", "claim"),
        (
            "port :web, claim: 80\nvalue = 81\nport :web, value\n",
            "frozen",
        ),
    ] {
        rejects(
            host,
            &[],
            &[":web", expected, "hosts/lab.rb:1", "hosts/lab.rb:"],
        );
    }
    for binding in ["fixed", "claim"] {
        rejects(
            &format!("port :web, {binding}: 80\n"),
            &[("ports.rb", "port :web, 81")],
            &[":web", binding, "hosts/lab.rb:1", "ports.rb:1"],
        );
    }
    let workspace = fixture(
        "port :range, reserve: 80..82\nport :range, reserve: 80...83\nraise unless port(:range) == [80, 81, 82]\nport :web, default: 91\nport :web, claim: 91\nraise unless port(:web) == 91\n",
        &[],
    );
    let result = evaluate(&workspace);
    assert_eq!(result["ports"][0]["claims"].as_array().unwrap().len(), 2);
    assert_eq!(result["ports"][1]["value"]["port"], 91);
}

#[test]
fn templates_and_systemd_blocks_read_ports_but_cannot_write() {
    let host = r#"file "/templated", content: template("port.erb", port: 80)
systemd do
  raise unless port(:sshd) == 8080
  service "web.service" do
    exec_start ["/usr/bin/web", "--port=#{port(:sshd)}"]
  end
end
port :sshd, 8080
"#;
    let workspace = fixture(
        host,
        &[(
            "hosts/lab/port.erb",
            "<%= port %>:<%= self.port %>:<%= port() %>:<%= port(:sshd) %>:<%= port(:sshd, host: 'lab') %>\n",
        )],
    );
    let result = build::evaluate(workspace.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    for (index, expected) in [
        (0, "80:80:80:8080:8080\n"),
        (1, r#"ExecStart=:"/usr/bin/web" "--port=8080""#),
    ] {
        let file = result.declarations[index].content.as_ref().unwrap();
        assert!(
            matches!(&file.data, build::FileData::Plain { bytes } if String::from_utf8_lossy(bytes).contains(expected))
        );
    }
    rejects(
        host,
        &[("hosts/lab/port.erb", "<%= port(:web, default: 80) %>")],
        &["hosts/lab/port.erb", "default"],
    );
    rejects(
        "systemd.service('web.service') { port :web, 80 }\n",
        &[],
        &["hosts/lab.rb:1", "argument"],
    );
    rejects(
        "systemd.service('web.service') { ports web: 80 }\n",
        &[],
        &["hosts/lab.rb:1", "ports"],
    );
}

#[test]
fn features_and_modules_cannot_override_ports() {
    for (host, path) in [
        ("use_feature 'demo'", "features/demo.rb"),
        ("use_module '@/demo'", "modules/demo.rb"),
    ] {
        for source in ["port :web, 80", "ports web: 80", "ports { port :web, 80 }"] {
            rejects(host, &[(path, source)], &[path, "host", "port"]);
        }
    }
}

#[test]
fn rejects_invalid_names_values_shapes_and_catalog_calls() {
    for source in [
        "port 'web', 80",
        "port :Web, 80",
        "port :_web, 80",
        "port :'', 80",
        "port ('a' * 65).to_sym, 80",
        "port :x, 0",
        "port :x, 65_536",
        "port :x, []",
        "port :x, [22, '80']",
        "port :x, default: nil",
        "port :x, fixed: 5.0",
        "port :x, claim: 80..81",
        "port :x, reserve: (..80)",
        "port :x, reserve: (80..)",
        "port :x, reserve: (80...80)",
        "port :x, reserve: (82..81)",
        "port :x, reserve: (1.0..2.0)",
        "port :x, reserve: (0..80)",
        "port :x, reserve: (80..65536)",
        "port :x, shared: false",
        "port :x, 80, shared: true",
        "port :x, reserve: 80, shared: true",
        "port :x, default: 80, shared: nil",
        "port :x, 80, default: 80",
        "port :x, default: 80, fixed: 80",
        "port :x, claim: 80, host: 'lab'",
        "ports",
        "ports(web: 80) { port :other, 81 }",
    ] {
        rejects(source, &[], &["port"]);
    }
    for host in ["nil", "1", "''", "'.'", "'..'", "'a/b'", r#""a\0b""#] {
        rejects(&format!("port :x, host: {host}"), &[], &["host"]);
        rejects(
            "",
            &[("ports.rb", &format!("for_host({host}) {{ ports x: 80 }}"))],
            &["host"],
        );
    }
    rejects("port(:unknown)", &[], &[":unknown"]);
    rejects(
        "port(:unknown, host: 'other')",
        &[],
        &[":unknown", "other", "ports.rb"],
    );
    rejects(
        "",
        &[(
            "ports.rb",
            "for_host('lab') { for_host('other') { ports x: 80 } }",
        )],
        &["for_host", "nest"],
    );
    rejects("", &[("ports.rb", "port :x, default: 80")], &["ports.rb:1"]);
    rejects(
        "",
        &[("ports.rb", "use_module 'network/sshd'")],
        &["ports.rb:1", "use_module"],
    );
}

#[test]
fn import_can_inspect_declarations_with_overlapping_port_claims() {
    let workspace = fixture(
        "port :a, default: 80\nport :b, fixed: 80\nfile '/x', source: 'not-created'\n",
        &[],
    );
    let evaluation = build::evaluate_for_import(workspace.path(), "lab").unwrap();
    assert!(!evaluation.inputs.reusable);
    assert_eq!(evaluation.declarations.len(), 1);
    assert_eq!(evaluation.ports.len(), 2);
}

#[test]
fn explicit_claim_accepts_the_effective_host_override() {
    let workspace = fixture(
        "",
        &[
            ("ports.rb", "port :sshd, 2222\n"),
            ("hosts/legacy.rb", "port :sshd, 22\nport :sshd, claim: 22\n"),
        ],
    );
    let result = build::evaluate(workspace.path(), "legacy").unwrap();
    assert!(result.inputs.reusable);
    assert_eq!(result.ports.len(), 1);
    assert_eq!(result.ports[0].name, "sshd");
    assert_eq!(result.ports[0].value, PortValue::Single { port: 22 });
    assert_eq!(result.ports[0].status, PortStatus::Active);
}

fn ports_command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .arg("ports")
        .current_dir(root)
        .env("XDG_CONFIG_HOME", root.join(".config"))
        .env("XDG_CACHE_HOME", root.join(".cache"));
    command
}

fn ports_cli(root: &Path, options: &[&str]) -> Output {
    ports_command(root).args(options).output().unwrap()
}

fn json_line(bytes: &[u8]) -> Value {
    let line = bytes.strip_suffix(b"\n").unwrap();
    assert!(!line.contains(&b'\n'));
    serde_json::from_slice(line).unwrap()
}

#[test]
fn ports_cli_holds_the_shared_workspace_lock_during_each_host_evaluation() {
    let check_lock = r#"File.open(".") do |workspace|
  raise "writer acquired the workspace" if workspace.flock(File::LOCK_EX | File::LOCK_NB)
  raise "reader blocked" unless workspace.flock(File::LOCK_SH | File::LOCK_NB)
end
"#;
    let workspace = fixture(check_lock, &[("hosts/other.rb", check_lock)]);
    let output = ports_cli(workspace.path(), &["--host", "lab", "--host", "other"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        "主机 lab:\n  (无端口)\n\n主机 other:\n  (无端口)\n".as_bytes()
    );
    let output = ports_cli(workspace.path(), &["get", "missing", "--host", "lab"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        output.stderr,
        "错误: 主机 \"lab\"：端口 \"missing\" 未定义\n".as_bytes()
    );
}

#[test]
fn ports_cli_formats_the_table_and_selects_the_default_local_host() {
    let workspace = fixture(
        r#"puts 'evaluated lab'
port :web, [8081, 8080]
port :web, default: 80, shared: true
port :range, reserve: 15888..15899
port :sshd, fixed: 2222
port :sshd, fixed: 2222
"#,
        &[
            ("hosts/empty/host.rb", ""),
            ("hosts.rb", "raise 'unexpected SSH lookup'\n"),
        ],
    );
    let root = workspace.path();
    let output = ports_cli(root, &["--host", "empty", "--host", "lab"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stderr, b"evaluated lab\n");
    assert!(!root.join(".cache").exists());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let (empty, lab) = stdout.split_once("\n\n").unwrap();
    assert_eq!(empty, "主机 empty:\n  (无端口)");
    let rows: Vec<_> = lab.lines().collect();
    assert_eq!(rows[0], "主机 lab:");
    assert_eq!(
        rows[1].split_whitespace().collect::<Vec<_>>(),
        ["名称", "端口", "状态", "来源"]
    );
    let data_rows: Vec<_> = rows[2..]
        .iter()
        .copied()
        .filter(|row| !row.trim_start().starts_with("占用:"))
        .collect();
    assert_eq!(data_rows.len(), 3, "{rows:?}");
    for (row, expected) in data_rows.iter().zip([
        &["range", "15888..15899", "保留", "hosts/lab.rb:4"][..],
        &["sshd", "2222", "固定", "hosts/lab.rb:5"],
        &["web", "8080,8081", "已占用", "(共享)", "hosts/lab.rb:2"],
    ]) {
        let data = row.split_once("占用:").map_or(*row, |(data, _)| data);
        assert_eq!(data.split_whitespace().collect::<Vec<_>>(), expected);
    }
    assert!(
        lab.contains("占用: hosts/lab.rb:5, hosts/lab.rb:6"),
        "{lab}"
    );
    assert!(lab.contains("占用: hosts/lab.rb:3"), "{lab}");
    assert_eq!(data_rows[0].find("15888"), data_rows[1].find("2222"));
    assert_eq!(data_rows[0].find("15888"), data_rows[2].find("8080"));

    let machine = config::load_machine(Path::new(ConfigPaths::MACHINE)).unwrap();
    let local = config::effective_host(&machine, &StatePaths::default())
        .unwrap()
        .name;
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, &format!("hosts/{local}.rb"), "port :local, 1234\n");
    let output = ports_cli(root, &[]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with(&format!("主机 {local}:\n")), "{stdout}");
    assert!(
        stdout.lines().any(|line| {
            line.split_whitespace()
                .collect::<Vec<_>>()
                .starts_with(&["local", "1234", "已定义"])
        }),
        "{stdout}"
    );
    let output = ports_cli(root, &["get", "local"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1234\n");
}

#[test]
fn ports_cli_json_reports_single_and_multiple_hosts_in_argument_order() {
    let workspace = fixture(
        "warn 'ruby log'\nport :sshd, claim: 2222\n",
        &[("hosts/other.rb", "")],
    );
    let root = workspace.path();
    let lab = json!({
        "host": "lab",
        "status": "ok",
        "exit_code": 0,
        "ports": [{
            "name": "sshd",
            "value": {"kind": "single", "port": 2222},
            "status": "active",
            "shared": false,
            "source": {"path": "hosts/lab.rb", "line": 2},
            "claims": [{"path": "hosts/lab.rb", "line": 2}]
        }],
        "errors": []
    });
    let other = json!({"host": "other", "status": "ok", "exit_code": 0, "ports": [], "errors": []});
    for (options, hosts) in [
        (&["--json", "--host", "lab"][..], vec![lab.clone()]),
        (
            &["--host", "other", "--json", "--host", "lab"][..],
            vec![other, lab],
        ),
    ] {
        let output = ports_cli(root, options);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stderr, b"ruby log\n");
        let report = json_line(&output.stdout);
        assert_eq!(
            report,
            json!({"schema_version": 1, "command": "ports", "exit_code": 0, "hosts": hosts})
        );
    }
}

#[test]
fn ports_cli_keeps_evaluating_hosts_after_a_conflict() {
    let workspace = fixture(
        "warn 'ruby log'\nport :first, default: 80\nport :second, fixed: 80\n",
        &[("hosts/other.rb", "port :other, default: 81\n")],
    );
    let root = workspace.path();
    let diagnostic = build::evaluate(root, "lab").unwrap_err().to_string();
    for part in [
        "80",
        ":first",
        ":second",
        "hosts/lab.rb:2",
        "hosts/lab.rb:3",
    ] {
        assert!(diagnostic.contains(part), "{diagnostic}");
    }

    let text = ports_cli(root, &["--host", "lab", "--host", "other"]);
    assert_eq!(text.status.code(), Some(2));
    assert_eq!(
        text.stderr,
        format!("ruby log\n错误: {diagnostic}\n").as_bytes()
    );
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert!(stdout.starts_with("主机 other:\n"), "{stdout}");

    let json = ports_cli(root, &["--host", "lab", "--host", "other", "--json"]);
    assert_eq!(json.status.code(), Some(2));
    assert_eq!(json.stderr, b"ruby log\n");
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        report["hosts"][0],
        json!({
            "host": "lab", "status": "error", "exit_code": 2, "ports": [], "errors": [diagnostic]
        })
    );
    assert_eq!(report["hosts"][1]["host"], "other");
    assert_eq!(report["hosts"][1]["status"], "ok");
    assert_eq!(report["hosts"][1]["exit_code"], 0);
    assert_eq!(report["hosts"][1]["ports"][0]["value"]["port"], 81);

    let text = ports_cli(root, &["get", "first", "--host", "lab"]);
    assert_eq!(text.status.code(), Some(2));
    assert!(text.stdout.is_empty());
    assert_eq!(
        text.stderr,
        format!("ruby log\n错误: {diagnostic}\n").as_bytes()
    );

    let output = ports_cli(root, &["get", "first", "--host", "lab", "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stderr, b"ruby log\n");
    assert_eq!(
        json_line(&output.stdout),
        json!({"schema_version": 1, "command": "ports_get", "host": "lab", "name": "first",
               "status": "error", "exit_code": 2, "port": null, "errors": [diagnostic]})
    );
}

#[test]
fn ports_cli_accepts_host_names_starting_with_two_dashes() {
    let workspace = fixture("", &[("hosts/--staging.rb", ""), ("hosts/--json.rb", "")]);
    let output = ports_cli(
        workspace.path(),
        &["--host", "--staging", "--host", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        "主机 --staging:\n  (无端口)\n\n主机 --json:\n  (无端口)\n".as_bytes()
    );
}

#[test]
fn ports_cli_rejects_invalid_options_with_its_usage() {
    let workspace = fixture("File.write('evaluated', 'yes')", &[]);
    for options in [
        &["--host"][..],
        &["--host", ""],
        &["--json", "--json"],
        &["--host", "lab", "extra"],
        &["--unknown"],
        &["get"],
        &["get", "--host", "lab"],
        &["get", "sshd", "web", "--host", "lab"],
        &["get", "sshd", "--host", "lab", "--host", "lab"],
        &["get", "--json", "--host", "lab", "sshd", "--json"],
        &["get", "sshd", "--host"],
        &["get", "sshd", "--host", ""],
        &["get", "", "--host", "lab"],
        &["get", "sshd", "--unknown", "--host", "lab"],
    ] {
        let output = ports_cli(workspace.path(), options);
        assert_eq!(output.status.code(), Some(2), "{options:?}");
        if options.contains(&"--json") {
            let report = json_line(&output.stdout);
            let command = if options[0] == "get" {
                "ports_get"
            } else {
                "ports"
            };
            assert_eq!(report["schema_version"], 1);
            assert_eq!(report["command"], command);
            assert_eq!(report["exit_code"], 2);
            assert!(!report["errors"].as_array().unwrap().is_empty());
        } else {
            assert!(output.stdout.is_empty(), "{output:?}");
            assert_eq!(output.stderr, PORTS_USAGE);
        }
    }
    let invalid = OsStr::from_bytes(b"\xff");
    for args in [
        [invalid, "--host".as_ref(), "lab".as_ref()],
        ["sshd".as_ref(), "--host".as_ref(), invalid],
    ] {
        let output = ports_command(workspace.path())
            .arg("get")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, PORTS_USAGE);
    }
    assert!(!workspace.path().join("evaluated").exists());
}

const PORTS_USAGE: &[u8] = "用法: dotm ports [-H <名称> ... | --all] [--json]\n      dotm ports get <名称> [-H <名称>] [--json]\n".as_bytes();

#[test]
fn ports_get_rejects_invalid_names_before_evaluating_ruby() {
    let workspace = fixture("File.write('evaluated', 'yes')", &[]);
    for name in [":sshd", "SSHD", "1abc", "a-b", "aé", &"a".repeat(65)] {
        let output = ports_cli(workspace.path(), &["get", "--json", name, "--host", "lab"]);
        assert_eq!(output.status.code(), Some(2));
        let report = json_line(&output.stdout);
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["command"], "ports_get");
        assert_eq!(report["exit_code"], 2);
        assert_eq!(report["name"], name);
        assert_eq!(report["host"], "lab");
        assert!(report["port"].is_null());
        assert!(report["errors"][0].as_str().unwrap().contains("端口名"));
    }
    assert!(!workspace.path().join("evaluated").exists());
}

#[test]
fn ports_get_prints_effective_values_and_keeps_host_values_literal() {
    let workspace = fixture(
        "puts 'evaluated lab'\nport :sshd, claim: 2222\nport :web, default: [8081, 8080]\nport :range, reserve: 15888..15899\nport :unused, 443",
        &[
            ("hosts/--json.rb", "port :sshd, 2201"),
            ("hosts/get.rb", "port :sshd, 2202"),
        ],
    );
    let root = workspace.path();
    for (name, expected) in [
        ("sshd", "2222\n"),
        ("web", "8080,8081\n"),
        ("range", "15888..15899\n"),
        ("unused", "443\n"),
    ] {
        let output = ports_cli(root, &["get", name, "--host", "lab"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
        assert_eq!(output.stderr, b"evaluated lab\n");
    }
    for (host, expected) in [("lab", "2222\n"), ("--json", "2201\n"), ("get", "2202\n")] {
        let output = ports_cli(root, &["get", "--host", host, "sshd"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
    }
    let list = ports_cli(root, &["--host", "get"]);
    assert!(list.status.success(), "{list:?}");
    let stdout = String::from_utf8(list.stdout).unwrap();
    assert!(stdout.starts_with("主机 get:\n"), "{stdout}");
    assert!(
        stdout.lines().any(|line| {
            line.split_whitespace().collect::<Vec<_>>()
                == ["sshd", "2202", "已定义", "hosts/get.rb:1"]
        }),
        "{stdout}"
    );
    assert!(!root.join(".cache").exists());
}

#[test]
fn ports_get_reports_the_entry_or_an_undefined_name() {
    let workspace = fixture("warn 'ruby log'\nport :sshd, claim: 2222", &[]);
    let root = workspace.path();
    let output = ports_cli(root, &["get", "--json", "--host", "lab", "sshd"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stderr, b"ruby log\n");
    assert_eq!(
        json_line(&output.stdout),
        json!({
            "schema_version": 1, "command": "ports_get", "host": "lab", "name": "sshd",
            "status": "ok", "exit_code": 0, "errors": [],
            "port": {"name": "sshd", "status": "active", "shared": false,
                     "value": {"kind": "single", "port": 2222}, "source": {"path": "hosts/lab.rb", "line": 2},
                     "claims": [{"path": "hosts/lab.rb", "line": 2}]}
        })
    );

    let output = ports_cli(root, &["get", "missing", "--host", "lab"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        "ruby log\n错误: 主机 \"lab\"：端口 \"missing\" 未定义\n".as_bytes()
    );
    for name in ["missing", "a", &format!("a_{}", "9".repeat(62))] {
        let output = ports_cli(root, &["get", name, "--json", "--host", "lab"]);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stderr, b"ruby log\n");
        assert_eq!(
            json_line(&output.stdout),
            json!({
                "schema_version": 1, "command": "ports_get", "host": "lab", "name": name,
                "status": "error", "exit_code": 1, "port": null,
                "errors": [format!("主机 \"lab\"：端口 {name:?} 未定义")]
            })
        );
    }
}

#[test]
fn catalog_reads_explain_freezing_and_dnsmasq_registers_dns() {
    let catalog = [("ports.rb", "port :web, 80")];
    rejects(
        "port(:web)\nport :web, 8080",
        &catalog,
        &["ports.rb:1", "hosts/lab.rb:1", "before the first read"],
    );
    let v = evaluate(&fixture("port :web, 8080\nport(:web)", &catalog));
    assert_eq!(v["ports"][0]["value"]["port"], 8080);
    rejects(
        "use_module 'network/dnsmasq'\nport :other, fixed: 53",
        &[],
        &["port 53 conflict", "dnsmasq", "other"],
    );
    let v = evaluate(&fixture("use_module 'network/dnsmasq'", &[]));
    assert_eq!(v["ports"][0]["status"], "fixed");
}
