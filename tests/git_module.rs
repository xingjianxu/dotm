use std::fs;

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use tempfile::TempDir;

const MODULE: &str = "development/git";
const HEADER: &str = "# Managed by dotm (builtin/development/git)\n";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn host(root: &TempDir, content: &str) {
    fs::write(root.path().join("hosts/lab.rb"), content).unwrap();
}

fn rendered(file: &Declaration<FileContent>) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected literal Git config");
    };
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn defaults_to_the_official_package_and_only_manages_requested_configuration() {
    let root = workspace();
    host(
        &root,
        &format!("default_user 'alice'\nuse_module '{MODULE}'"),
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let [package] = evaluation.declarations.as_slice() else {
        panic!("expected only the package");
    };
    assert_eq!(package.kind, "packages");
    assert_eq!(package.arguments, [json!("git")]);

    host(
        &root,
        &format!("default_user 'alice'\nuse_module '{MODULE}', package: nil, aliases: {{}}"),
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    assert!(evaluation.declarations.is_empty());
}

#[test]
fn merges_feature_settings_per_user_and_renders_stable_escaped_config() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/git_defaults.rb"),
        r#"use_module "development/git", email: "old@example.org", default_branch: "topic/main",
  aliases: { st: "status", co: "checkout" },
  extra_config: "[fetch]\n\tprune = false""#,
    )
    .unwrap();
    fs::write(
        root.path().join("features/git_aliases.rb"),
        r#"use_module "development/git", aliases: { lg: "log --oneline" }"#,
    )
    .unwrap();
    for (aliases, extra) in [
        (
            r#"{ "z-last" => "status", co: nil, st: "status --short", "A-first" => "add ." }"#,
            r#"["[fetch]", "\tprune = true"]"#,
        ),
        (
            r#"{ "a-first" => "add .", st: "status --short", co: nil, "z-last" => "status" }"#,
            r#""[fetch]\n\tprune = true""#,
        ),
    ] {
        host(
            &root,
            &format!(
                r##"default_user "alice"
use_feature "git_defaults"
use_feature "git_aliases"
use_module "{MODULE}", package: nil, aliases: {aliases}, extra_config: {extra},
  name: '李 "Alice" # QA', email: "alice@example.org", editor: "vim \\path\t-n"
for_user "bob" do
  use_module "{MODULE}", package: nil, email: "bob@example.org"
end
"##
            ),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        assert!(evaluation.inputs.reusable);
        let mut files = evaluation.declarations.iter().collect::<Vec<_>>();
        files.sort_by_key(|file| file.target_user.as_deref());
        let [alice, bob] = files.as_slice() else {
            panic!("expected only the two users' configuration files");
        };
        for &file in [alice, bob] {
            assert_eq!(file.kind, "file");
            assert_eq!(file.arguments, [json!("~/.gitconfig")]);
            assert_eq!(file.attributes["mode"], 0o600);
            assert_eq!(
                file.attributes["validate"],
                json!([
                    "/usr/bin/git",
                    "config",
                    "--file",
                    "%s",
                    "--no-includes",
                    "--name-only",
                    "--list"
                ])
            );
        }
        assert_eq!(alice.target_user.as_deref(), Some("alice"));
        assert_eq!(
            rendered(alice),
            concat!(
                "# Managed by dotm (builtin/development/git)\n",
                "[user]\n\tname = \"李 \\\"Alice\\\" # QA\"\n\temail = \"alice@example.org\"\n\n",
                "[core]\n\teditor = \"vim \\\\path\\t-n\"\n\n",
                "[init]\n\tdefaultBranch = \"topic/main\"\n\n",
                "[alias]\n\ta-first = \"add .\"\n\tlg = \"log --oneline\"\n\tst = \"status --short\"\n\tz-last = \"status\"\n\n",
                "[fetch]\n\tprune = true\n"
            )
        );
        assert_eq!(bob.target_user.as_deref(), Some("bob"));
        assert_eq!(
            rendered(bob),
            format!("{HEADER}[user]\n\temail = \"bob@example.org\"\n")
        );
    }
}

#[test]
fn rejects_invalid_arguments_and_requires_a_target_user() {
    let root = workspace();
    for (args, reason) in [
        ("package: 'git-git'", "package"),
        ("name: :alice", "name"),
        ("email: ''", "email"),
        (r#"editor: "vim\n[alias]""#, "editor"),
        ("default_branch: 'refs//head'", "default_branch"),
        ("default_branch: '-topic'", "default_branch"),
        ("default_branch: 'topic.lock/more'", "default_branch"),
        ("default_branch: 'HEAD'", "default_branch"),
        ("aliases: []", "aliases"),
        ("aliases: { 'st' => 'status', st: 'stash' }", "aliases"),
        ("aliases: { 'ST' => 'status', st: 'stash' }", "aliases"),
        ("aliases: { '1status' => 'status' }", "aliases"),
        ("aliases: { 'K' => 'status' }", "aliases"),
        ("aliases: { st: true }", "aliases"),
        ("extra_config: 42", "extra_config"),
        (r#"extra_config: ["[core]\neditor = vim"]"#, "extra_config"),
        (
            r##"extra_config: ["# editor", "editor = vim"]"##,
            "extra_config",
        ),
    ] {
        host(
            &root,
            &format!("default_user 'alice'\nuse_module '{MODULE}', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(reason), "{args}: {error}");
    }

    host(&root, &format!("use_module '{MODULE}'"));
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(error.contains("scope :user"), "{error}");
}
