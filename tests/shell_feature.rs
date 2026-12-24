#[path = "support/fish.rs"]
mod fish;

use fish::{DROPIN, HEADER, config};

#[path = "support/workspace.rs"]
mod workspace;

use workspace::{host, new};

use std::fs;

use dotm::build::evaluate;
use serde_json::json;

#[test]
fn builtin_shell_uses_fish_module_for_the_login_shell_and_interactive_setup() {
    let root = new();
    host(
        root.path(),
        "default_user 'alice'\nuse_feature 'builtin/shell'",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let setup = config(&evaluation, "alice", DROPIN);
    assert!(setup.starts_with(&format!(
        "{HEADER}fish_add_path --path --move --prepend -- ~/'.local/bin'\nif status is-interactive\n"
    )));
    assert!(setup.contains("command fzf --fish | source"));
    assert!(setup.contains("command zoxide init fish --no-cmd | source"));
    assert!(setup.contains("not builtin abbr --query z"));
    assert!(setup.contains("function zi --wraps __zoxide_zi"));
    assert!(evaluation.inputs.reusable);
    let packages: std::collections::BTreeSet<_> = evaluation
        .declarations
        .iter()
        .filter(|item| item.kind == "packages" && item.source.path != "hosts/lab.rb")
        .flat_map(|item| item.arguments.iter().map(|arg| arg.as_str().unwrap()))
        .collect();
    assert_eq!(
        packages,
        [
            "bat",
            "bind",
            "btop",
            "eza",
            "fd",
            "fish",
            "fzf",
            "inetutils",
            "iperf3",
            "nmap",
            "ripgrep",
            "usbutils",
            "wget",
            "zoxide",
        ]
        .into()
    );
    for item in evaluation.declarations.iter().filter(|item| {
        matches!(item.kind.as_str(), "login_shell" | "file") || item.arguments == [json!("fish")]
    }) {
        assert_eq!(item.source.path, "builtin/modules/shell/fish/module.rb");
    }
    let shell = evaluation
        .declarations
        .iter()
        .find(|item| item.kind == "login_shell")
        .unwrap();
    let setting = &shell.attributes["shell"];
    assert_eq!(setting["value"]["path"], "/usr/bin/fish");
    assert_eq!(setting["value"]["on_withdrawal"], "/usr/bin/bash");
}

#[test]
fn builtin_shell_merges_per_user_and_honors_host_fish_overrides() {
    let root = new();
    let features = root.path().join("features");
    fs::create_dir(&features).unwrap();
    fs::write(
        features.join("shared.rb"),
        "use_module 'shell/fish', env: {SHARED: 'yes'}",
    )
    .unwrap();
    host(
        root.path(),
        r##"
default_user "alice"
use_feature "builtin/shell", package: ["ripgrep", "fzf"], fish: { env: { EDITOR: "vim" } }
use_feature "shared"
use_module "shell/fish", package: nil, as_login_shell: false, integrations: { fzf: false }, env: { EDITOR: "hx" }
for_user "bob" do
  use_feature "builtin/shell", login_shell: nil, package: nil,
    fish: { package: nil, integrations: { "zoxide" => true }, extra_config: "# bob-extra" }
end
"##,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let alice = config(&evaluation, "alice", DROPIN);
    assert!(alice.contains("set -gx EDITOR 'hx'"));
    assert!(alice.contains("set -gx SHARED 'yes'"));
    assert!(!alice.contains("command fzf"));
    assert!(!alice.contains("command zoxide"));
    let bob = config(&evaluation, "bob", DROPIN);
    assert!(bob.contains("command zoxide init fish --no-cmd | source"));
    assert!(!bob.contains("command fzf"));
    assert!(bob.ends_with("end\n# bob-extra\n"));
    let packages: Vec<_> = evaluation
        .declarations
        .iter()
        .filter(|item| item.kind == "packages" && item.source.path != "hosts/lab.rb")
        .collect();
    assert_eq!(packages.len(), 1);
    assert_eq!(packages[0].arguments, [json!("fzf"), json!("ripgrep")]);
    let shells: Vec<_> = evaluation
        .declarations
        .iter()
        .filter(|item| item.kind == "login_shell")
        .collect();
    assert_eq!(shells.len(), 2);
    for shell in shells {
        assert_eq!(
            shell.attributes["shell"],
            json!({"$dotm": "default", "value": null})
        );
    }
    assert!(evaluation.inputs.reusable);
}

#[test]
fn builtin_shell_replaces_or_disables_the_default_path_per_user() {
    let root = new();
    host(
        root.path(),
        r#"
default_user "alice"
use_feature "builtin/shell", fish: { "path_prepend" => ["~/tools", "/opt/bin"] }
for_user "bob" do
  use_feature "builtin/shell", fish: { path_prepend: nil }
end
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let alice = config(&evaluation, "alice", DROPIN);
    assert!(alice.contains("fish_add_path --path --move --prepend -- ~/'tools' '/opt/bin'\n"));
    assert!(!alice.contains(".local/bin"));
    assert!(!config(&evaluation, "bob", DROPIN).contains("fish_add_path"));
    assert!(evaluation.inputs.reusable);
}

#[test]
fn explicit_feature_paths_can_replace_the_module_default() {
    let root = new();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/shared.rb"),
        "use_module 'shell/fish', path_prepend: '~/shared'",
    )
    .unwrap();
    let shared = "default_user 'alice'\nuse_feature 'shared'\nuse_feature 'builtin/shell'";
    host(root.path(), shared);
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let setup = config(&evaluation, "alice", DROPIN);
    assert!(setup.contains("fish_add_path --path --move --prepend -- ~/'shared'\n"));
    assert!(!setup.contains(".local/bin"));

    host(
        root.path(),
        format!("{shared}\nuse_module 'shell/fish', path_prepend: '~/bin'"),
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let setup = config(&evaluation, "alice", DROPIN);
    assert!(setup.contains("fish_add_path --path --move --prepend -- ~/'bin'\n"));
    assert!(!setup.contains(".local/bin"));
    assert!(!setup.contains("shared"));
}

#[test]
fn builtin_shell_rejects_invalid_options() {
    let root = new();
    for (args, diagnostic) in [
        (", package: 'not-a-tool'", "package"),
        (", package: []", "must not be empty"),
        (", login_shell: false", "login_shell"),
        (", fish: {login_shell: nil}", "fish[:login_shell]"),
        (", fish: {as_login_shell: false}", "fish[:as_login_shell]"),
        (", fish: {integrations: {other: true}}", "unknown keys"),
        (
            ", fish: {integrations: {fzf: 'true'}}",
            "must be true or false",
        ),
    ] {
        host(
            root.path(),
            format!("default_user 'alice'\nuse_feature 'builtin/shell'{args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error:?}");
    }
    host(root.path(), "use_feature 'builtin/shell'");
    let error = evaluate(root.path(), "lab").unwrap_err();
    assert!(error.to_string().contains("target user"), "{error:?}");
}
