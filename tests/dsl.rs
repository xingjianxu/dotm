#[path = "support/workspace.rs"]
mod workspace;

use dotm::build::{self, Evaluation};
use tempfile::TempDir;
use workspace::put;

fn evaluate(host: &str, files: &[(&str, &str)]) -> Result<Evaluation, build::BuildError> {
    let dir = TempDir::new().unwrap();
    put(dir.path(), "hosts/lab.rb", host);
    for (path, source) in files {
        put(dir.path(), path, source);
    }
    build::evaluate(dir.path(), "lab")
}

fn rejects(host: &str, files: &[(&str, &str)], expected: &[&str]) {
    let message = evaluate(host, files).unwrap_err().to_string();
    for part in expected {
        assert!(message.contains(part), "expected {part:?} in {message}");
    }
}

#[test]
fn argument_only_calls_reject_blocks_and_default_user_is_a_host_statement() {
    for call in [
        "default_user 'alice'",
        "use_module 'dev/git'",
        "use_feature 'builtin/shell'",
        "account 'alice'",
        "file '/tmp/test', content: 'test'",
        "packages 'git'",
        "include_file 'extra.rb'",
        "directory '/tmp/example'",
        "symlink '/tmp/link', to: '/tmp/test'",
        "port :ssh, 22",
        "systemd.enable 'sshd.service'",
    ] {
        rejects(
            &format!("{call} do\n raise 'unexpected execution'\nend"),
            &[],
            &["hosts/lab.rb:1", "does not accept a block"],
        );
    }
    for host in [
        "include_file 'extra.rb'",
        "1.times { default_user 'bob' }",
        "default_user 'bob' if true",
        "if true\n default_user 'bob'\nend",
        "default_user 'alice'; 1.times { default_user 'bob' }",
        "for_system { default_user 'bob' }",
    ] {
        rejects(
            host,
            &[("extra.rb", "default_user 'bob'")],
            &["default_user is only available at the top level"],
        );
    }
    let result = evaluate("default_user 'alice'\nself.default_user('bob', nopasswd: false)\nfile '~/example', content: 'ok'", &[]).unwrap();
    assert!(
        result
            .declarations
            .iter()
            .any(|d| d.kind == "ensure_user" && d.arguments[0] == "bob")
    );
    assert_eq!(
        result
            .declarations
            .iter()
            .filter(|d| d.kind == "ensure_user")
            .count(),
        1
    );
    assert!(!result.declarations.iter().any(|d| {
        d.arguments
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("sudo")))
    }));
}

#[test]
fn typed_parameters_and_lazy_defaults_resolve_after_all_calls() {
    let files = [
        (
            "features/one.rb",
            r#"param(:text) { raise "nil must suppress the fallback" }
raise unless param_provided?(:text) && params[:text].nil?
use_module "@/service", enabled: false"#,
        ),
        (
            "features/two.rb",
            r#"use_module "@/service", text: nil, number: 8080"#,
        ),
        (
            "modules/service.rb",
            r#"param :enabled, type: :bool, default: true
param(:number, type: :port) { port(:unused, default: 22) }
param(:text) { resource_text("missing.txt") }
param(:tags, type: :integer, merge: :set) { [3, 1, 3] }
param(:label, type: :string) { resource_text("label") }
param :optional, type: :port
raise unless params == {enabled: false, number: 8080, text: nil, tags: [1, 3], label: "lab", optional: nil}
raise if param_provided?(:label) || param_provided?(:optional)
raise unless param_provided?(:text)"#,
        ),
        ("modules/service/label", "lab"),
    ];
    let result = evaluate("use_feature 'one', text: nil\nuse_feature 'two'", &files).unwrap();
    assert!(result.inputs.reusable);
    assert!(result.ports.is_empty());
    assert!(
        result
            .inputs
            .read_files
            .contains_key("modules/service/label")
    );
    assert!(
        !result
            .inputs
            .read_files
            .contains_key("modules/service/missing.txt")
    );
    for (param, message) in [
        ("param(:x, default: 1) { 2 }", "cannot combine"),
        ("param :x, type: :unknown", "type:"),
        ("param :x, type: :bool, default: 0", "true or false"),
        ("param(:x, type: :port) { 65536 }", "1..65535"),
        ("param :x, type: :string, default: :foo", "must be a string"),
        (
            "param :x, type: :integer, default: 1.0",
            "must be an integer",
        ),
        ("param(:x, values: [:a]) { :b }", "one of"),
    ] {
        for (host, path) in [
            ("use_module '@/bad'", "modules/bad.rb"),
            ("use_feature '@/bad'", "features/bad.rb"),
        ] {
            rejects(host, &[(path, param)], &[path, message]);
        }
    }
    rejects(
        "use_module '@/bad', x: nil",
        &[("modules/bad.rb", "param(:x, type: :port) { 22 }")],
        &["1..65535"],
    );
    rejects(
        "use_module '@/bad', x: [2, :two]",
        &[("modules/bad.rb", "param :x, merge: :set")],
        &["one type"],
    );
}

#[test]
fn explicit_feature_source_and_registered_names_drive_resolution() {
    let files = [("features/shell.rb", "packages 'local-shell'")];
    for name in ["shell", "@/shell"] {
        let result = evaluate(&format!("use_feature '{name}'"), &files).unwrap();
        assert!(
            result
                .declarations
                .iter()
                .any(|d| d.arguments.iter().any(|v| v == "local-shell"))
        );
    }
    rejects(
        "use_feature '@/shell'",
        &[],
        &["no workspace feature", "features/shell.rb"],
    );
    rejects("use_feature 'builtin/shell'", &files, &["scope :user"]);
    for (call, path, kind) in [
        ("use_module '@/bad', extr: 1", "modules/bad.rb", "module"),
        ("use_feature '@/bad', extr: 1", "features/bad.rb", "feature"),
    ] {
        rejects(
            call,
            &[(path, "param :extra\nparams[:extr] = 42")],
            &[&format!("unknown {kind} parameter"), "extr"],
        );
        rejects(
            &call.replace("extr:", "extra:"),
            &[(path, "param :extra\nparams.delete(:extra)\nparam :extra")],
            &["duplicate"],
        );
    }
}

#[test]
fn sshd_ports_compare_as_sets_and_early_reads_explain_host_overrides() {
    let host = "use_feature 'one'\nuse_feature 'two'";
    for (left, right) in [("2222", "[2222]"), ("[22,2222]", "[2222,22,22]")] {
        let result = evaluate(
            host,
            &[
                (
                    "features/one.rb",
                    &format!("use_module 'network/sshd', ports: {left}"),
                ),
                (
                    "features/two.rb",
                    &format!("use_module 'network/sshd', ports: {right}"),
                ),
            ],
        )
        .unwrap();
        assert_eq!(result.ports.len(), 1);
    }
    let files = [
        ("features/one.rb", "use_module 'network/sshd', ports: 22"),
        (
            "features/two.rb",
            "use_module 'network/sshd', ports: [2222]",
        ),
    ];
    rejects(
        host,
        &files,
        &[
            "conflicting parameter :ports",
            "features/one.rb",
            "features/two.rb",
        ],
    );
    evaluate(
        &format!("{host}\nuse_module 'network/sshd', ports: 2022"),
        &files,
    )
    .unwrap();
    rejects(
        "use_module 'network/sshd', ports: 2222\nport(:sshd)",
        &[],
        &["frozen", "port :sshd, 2222", "ports.rb"],
    );
}

#[test]
fn network_receivers_share_read_only_queries_and_preserve_port_freezing() {
    let feature = r#"param :iface, type: :string, required: true
networks do
  raise unless host_id == "lab" && params.frozen?
  wan :uplink do
    interface params[:iface] if param_provided?(:iface)
  end
  firewall do
    raise unless params[:iface] == "enp1s0" && host_id == "lab"
    allow_input :ssh, protocol: :tcp, ports: port(:sshd)
  end
end"#;
    let result = evaluate(
        "port :sshd, 2222\nuse_module 'network/sshd'\nuse_feature '@/uplink', iface: 'enp1s0'",
        &[("features/uplink.rb", feature)],
    )
    .unwrap();
    assert!(result.inputs.reusable);
    let net = result.networks.unwrap();
    assert_eq!(net["firewall"]["allow_inputs"][0]["ports"], 2222);
    assert_eq!(net["properties"]["uplink.interface"], "enp1s0");
    rejects(
        "networks { firewall { port :sshd, default: 22 } }",
        &[],
        &["unknown keyword"],
    );
    rejects(
        "networks { firewall { allow_input(:ssh, protocol: :tcp, ports: 22) { raise } } }",
        &[],
        &["does not accept a block"],
    );
    rejects(
        "use_module 'network/sshd'\nnetworks { firewall { port(:sshd) } }\np = 2222\nport :sshd, p",
        &[],
        &["hosts/lab.rb:2", "frozen"],
    );
}
