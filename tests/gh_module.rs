use std::fs;

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, SecretFormat, evaluate};
use serde_json::{Value, json};
use tempfile::TempDir;

const HEADER: &str = "# Managed by dotm (builtin/dev/gh)\n";
const HOSTS: &str = "~/.config/gh/hosts.yml";
const CONFIG: &str = "~/.config/gh/config.yml";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn write_host(root: &TempDir, code: &str) {
    fs::write(root.path().join("hosts/lab.rb"), code).unwrap();
}

fn file<'a>(evaluation: &'a Evaluation, user: &str, path: &str) -> &'a Declaration {
    let file = evaluation
        .declarations
        .iter()
        .find(|declaration| {
            declaration.kind == "file"
                && declaration.target_user.as_deref() == Some(user)
                && declaration.arguments == [json!(path)]
        })
        .unwrap_or_else(|| panic!("missing {path} for {user}"));
    assert_eq!(file.attributes["mode"], 0o600);
    assert!(
        file.attributes["validate"]
            .as_array()
            .unwrap()
            .contains(&json!("%s"))
    );
    file
}

fn rendered(file: &Declaration) -> String {
    match &file.content.as_ref().unwrap().data {
        FileData::Plain { bytes } => std::str::from_utf8(bytes).unwrap().to_owned(),
        FileData::Sensitive { fragments } => {
            let mut output = String::new();
            for fragment in fragments {
                match fragment {
                    FileFragment::Literal { bytes } => {
                        output.push_str(std::str::from_utf8(bytes).unwrap());
                    }
                    FileFragment::Secret { item, format, .. } => {
                        assert_eq!(*format, SecretFormat::JsonString);
                        output.push_str(
                            &json!({"secrets/alice.cloud.age": "cloud", "secrets/alice.server.age": "server",
                            "secrets/bob.cloud.age": "bob"})
                            .get(&item.name)
                            .unwrap()
                            .to_string(),
                        );
                    }
                }
            }
            output
        }
    }
}

fn yaml_object(text: &str) -> Value {
    serde_json::from_str(text.strip_prefix(HEADER).unwrap()).unwrap()
}

fn module_declarations(evaluation: &dotm::build::Evaluation) -> Vec<&Declaration> {
    evaluation
        .declarations
        .iter()
        .filter(|declaration| {
            declaration
                .module_origin
                .as_ref()
                .is_some_and(|origin| origin.name == "builtin/dev/gh")
        })
        .collect()
}

#[test]
fn package_only_and_explicit_skip_leave_login_files_unmanaged() {
    let root = workspace();
    write_host(&root, "default_user 'alice'\nuse_module 'dev/gh'");
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let declarations = module_declarations(&evaluation);
    let [package] = declarations.as_slice() else {
        panic!("expected only the GitHub CLI package");
    };
    assert_eq!(package.kind, "packages");
    assert_eq!(package.arguments, [json!("github-cli")]);
    assert!(evaluation.inputs.reusable);

    write_host(
        &root,
        "default_user 'alice'\nuse_module 'dev/gh', package: nil, credentials: {}, extra_config: {}",
    );
    assert!(module_declarations(&evaluate(root.path(), "lab").unwrap()).is_empty());
}

#[test]
fn credential_hosts_merge_per_user_and_keep_encrypted_references() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/login.rb"),
        r#"use_module "dev/gh", credentials: {
          "github.com" => { username: "old", token_secret: "@/secrets/unused.age" },
          "old.example.org" => { username: "old", token_secret: "@/secrets/unused.age" },
          "Git.EXAMPLE.org" => { username: "alice_emu", token_secret: "@/secrets/alice.server.age" }
        }, extra_config: { editor: "vim", pager: "less" }"#,
    )
    .unwrap();

    let mut previous = None;
    for entries in [
        r#""old.example.org" => nil, "github.com" => { username: "alice", token_secret: "@/secrets/alice.cloud.age" }"#,
        r#""github.com" => { username: "alice", token_secret: "@/secrets/alice.cloud.age" }, "old.example.org" => nil"#,
    ] {
        write_host(
            &root,
            &format!(
                r#"default_user "alice"
use_feature "login"
use_module "dev/gh", package: nil, credentials: {{ {entries} }},
  extra_config: {{ editor: "nvim -f", pager: nil }}
for_user "bob" do
  use_module "dev/gh", package: nil, credentials: {{
    "github.com" => {{ username: "bob", token_secret: "@/secrets/bob.cloud.age" }}
  }}
end
"#
            ),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        assert!(evaluation.inputs.reusable);
        assert_eq!(
            evaluation
                .declarations
                .iter()
                .filter(|decl| decl.kind == "directory")
                .count(),
            2
        );
        for dir in evaluation
            .declarations
            .iter()
            .filter(|decl| decl.kind == "directory")
        {
            assert_eq!(dir.arguments, [json!("~/.config/gh")]);
            assert_eq!(dir.attributes["mode"], 0o700);
        }
        assert!(
            !module_declarations(&evaluation)
                .iter()
                .any(|decl| decl.kind == "packages")
        );
        let alice = rendered(file(&evaluation, "alice", HOSTS));
        assert_eq!(
            yaml_object(&alice),
            json!({
                "github.com": {"user": "alice", "oauth_token": "cloud",
                    "users": {"alice": {"oauth_token": "cloud"}}},
                "git.example.org": {"user": "alice_emu", "oauth_token": "server",
                    "users": {"alice_emu": {"oauth_token": "server"}}}
            })
        );
        if let Some(prior) = previous.replace(alice.clone()) {
            assert_eq!(alice, prior);
        }
        let bob = rendered(file(&evaluation, "bob", HOSTS));
        assert_eq!(
            yaml_object(&bob),
            json!({"github.com": {"user": "bob", "oauth_token": "bob",
                "users": {"bob": {"oauth_token": "bob"}}}})
        );
        let config = rendered(file(&evaluation, "alice", CONFIG));
        assert_eq!(
            yaml_object(&config),
            json!({"version": "1", "editor": "nvim -f"})
        );
    }
}

#[test]
fn refuses_plaintext_tokens_invalid_keys_and_unsafe_configuration() {
    let root = workspace();
    for (args, reason) in [
        ("package: 'gh'", "package"),
        ("credentials: []", "credentials"),
        ("credentials: {'https://example.org' => nil}", "domain"),
        ("credentials: {'api.github.com' => nil}", "canonical"),
        (
            "credentials: {'GitHub.com' => nil, 'github.com' => nil}",
            "duplicate",
        ),
        (
            "credentials: {'github.com' => nil, :'github.com' => nil}",
            "duplicate",
        ),
        (
            "credentials: {'github.com' => {username: 'alice', token: 'plain'}}",
            "token",
        ),
        (
            "credentials: {'github.com' => {username: 'alice'}}",
            "token_secret",
        ),
        (
            "credentials: {'github.com' => {username: 'not alice', token_secret: '@/secrets/x.age'}}",
            "username",
        ),
        (
            "credentials: {'github.com' => {username: 'alice', token_secret: '../x'}}",
            "token_secret",
        ),
        ("extra_config: {hosts: {}}", "extra_config"),
        ("extra_config: {api_host: 'example.org'}", "extra_config"),
        ("extra_config: {editor: ['vim']}", "editor"),
        (r#"extra_config: {pager: "less\ncat"}"#, "pager"),
    ] {
        write_host(
            &root,
            &format!("default_user 'alice'\nuse_module 'dev/gh', {args}"),
        );
        let err = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(err.contains(reason), "{args}: {err}");
    }
    write_host(&root, "use_module 'dev/gh'");
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("scope :user")
    );
}

#[test]
fn configured_module_installs_and_declares_target_validation() {
    let root = workspace();
    write_host(
        &root,
        r#"default_user "alice"
use_module "dev/gh", credentials: {
  "github.com" => { username: "alice", token_secret: "@/secrets/alice.cloud.age" }
}, extra_config: { pager: "less" }"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    for package in ["github-cli", "python"] {
        assert!(
            evaluation.declarations.iter().any(|decl| {
                decl.kind == "packages" && decl.arguments.contains(&json!(package))
            })
        );
    }

    for (path, kind) in [(HOSTS, "hosts"), (CONFIG, "config")] {
        let declaration = file(&evaluation, "alice", path);
        let validator = declaration.attributes["validate"].as_array().unwrap();
        assert_eq!(validator[0], "/usr/bin/python");
        assert_eq!(validator[validator.len() - 2..], [json!(kind), json!("%s")]);
    }
}
