#[path = "support/workspace.rs"]
mod workspace;

#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use dotm::bundle::{BlobData, BlobFragment, Cache, read_verified};
use serde_json::json;

const MODULE: &str = "dev/git";
const HEADER: &str = "# Managed by dotm (builtin/dev/git)\n";

fn rendered(file: &Declaration<FileContent>) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected literal Git config");
    };
    std::str::from_utf8(bytes).unwrap()
}

fn module_declarations(evaluation: &dotm::build::Evaluation) -> Vec<&Declaration> {
    evaluation
        .declarations
        .iter()
        .filter(|declaration| {
            declaration
                .module_origin
                .as_ref()
                .is_some_and(|origin| origin.name == "builtin/dev/git")
        })
        .collect()
}

#[test]
fn defaults_to_the_official_package_and_only_manages_requested_configuration() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        format!("default_user 'alice'\nuse_module '{MODULE}'"),
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let declarations = module_declarations(&evaluation);
    let [package] = declarations.as_slice() else {
        panic!("expected only the package");
    };
    assert_eq!(package.kind, "packages");
    assert_eq!(package.arguments, [json!("git")]);

    workspace::host(
        root.path(),
        format!("default_user 'alice'\nuse_module '{MODULE}', package: nil, aliases: {{}}"),
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    assert!(module_declarations(&evaluation).is_empty());
}

#[test]
fn merges_feature_settings_per_user_and_renders_stable_escaped_config() {
    let root = workspace::new();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/git_defaults.rb"),
        r#"use_module "dev/git", email: "old@example.org", default_branch: "topic/main",
  aliases: { st: "status", co: "checkout" },
  extra_config: "[fetch]\n\tprune = false""#,
    )
    .unwrap();
    fs::write(
        root.path().join("features/git_aliases.rb"),
        r#"use_module "dev/git", aliases: { lg: "log --oneline" }"#,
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
        workspace::host(
            root.path(),
            format!(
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
        let mut files = module_declarations(&evaluation);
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
                "# Managed by dotm (builtin/dev/git)\n",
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
    let root = workspace::new();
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
        workspace::host(
            root.path(),
            format!("default_user 'alice'\nuse_module '{MODULE}', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(reason), "{args}: {error}");
    }

    workspace::host(root.path(), format!("use_module '{MODULE}'"));
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(error.contains("scope :user"), "{error}");
}

#[test]
fn helper_presets_merge_per_user_and_reset_the_previous_helpers() {
    let root = workspace::new();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/git_credentials.rb"),
        r#"use_module "dev/git", package: nil, credential_helpers: {
            default: :cache, "git.example.org" => :libsecret, "old.example.org" => :store
        }"#,
    )
    .unwrap();
    workspace::host(
        root.path(),
        r#"default_user "alice"
use_feature "git_credentials"
use_module "dev/git", credential_helpers: {
    "git.example.org" => :store, "old.example.org" => nil,
    "blocked.example.org" => :none, "KEYRING.example.org" => :libsecret
}, extra_config: "[fetch]\n  prune = true"
for_user("bob") { use_module "dev/git", package: nil }
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let declarations = module_declarations(&evaluation);
    let [file] = declarations.as_slice() else {
        panic!("expected only Alice's configuration file");
    };
    assert_eq!(file.target_user.as_deref(), Some("alice"));
    assert_eq!(
        rendered(file),
        concat!(
            "# Managed by dotm (builtin/dev/git)\n",
            "[credential]\n\thelper = \"\"\n\thelper = \"cache\"\n\n",
            "[credential \"https://blocked.example.org\"]\n\thelper = \"\"\n\n",
            "[credential \"https://git.example.org\"]\n\thelper = \"\"\n\thelper = \"store\"\n\n",
            "[credential \"https://keyring.example.org\"]\n\thelper = \"\"\n\thelper = \"libsecret\"\n\n",
            "[fetch]\n  prune = true\n",
        ),
    );
}

#[test]
fn rejects_invalid_credential_declarations_before_loading_secrets() {
    let root = workspace::new();
    for (args, reason) in [
        ("credential_helpers: []", "credential_helpers"),
        (
            "credential_helpers: { 'Keyring.example.org' => :cache }",
            "ASCII domain",
        ),
        (
            "credentials: { 'Keyring.example.org' => nil }",
            "ASCII domain",
        ),
        (
            "credential_helpers: { default: 'store' }",
            "credential_helpers",
        ),
        (
            "credential_helpers: { default: :custom }",
            "credential_helpers",
        ),
        (
            "credential_helpers: { 'https://git.example.org' => :cache }",
            "credential_helpers",
        ),
        (
            "credential_helpers: { 'git.example.org:8443' => :cache }",
            "credential_helpers",
        ),
        (
            "credential_helpers: { 'GIT.example.org' => :cache, 'git.example.org' => :store }",
            "duplicate key",
        ),
        (
            "credential_helpers: { 'default' => :cache, default: :store }",
            "duplicate key",
        ),
        ("credentials: []", "credentials"),
        (
            "credentials: { '*.example.org' => { username: 'alice', token_secret: '@/secrets/git.token.age' } }",
            "credentials",
        ),
        (
            "credentials: { 'git.example.org' => { username: 'alice', token: 'raw' } }",
            "credentials",
        ),
        (
            "credentials: { 'git.example.org' => { username: 'alice' } }",
            "token_secret",
        ),
        (
            "credentials: { 'git.example.org' => { username: '', token_secret: '@/secrets/git.token.age' } }",
            "username",
        ),
        (
            r#"credentials: { "git.example.org" => { username: "one\ttwo", token_secret: "@/secrets/git.token.age" } }"#,
            "username",
        ),
        (
            "credentials: { 'git.example.org' => { username: 'alice', token_secret: 'private/git.token' } }",
            "token_secret",
        ),
    ] {
        workspace::host(
            root.path(),
            format!("default_user 'alice'\nuse_module 'dev/git', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(reason), "{args}: {error}");
    }
}

#[test]
fn declared_credentials_use_global_encrypted_items() {
    let root = workspace::new();
    age_fixture::workspace_identity(root.path(), &root.path().join("workspace.key"));
    let marker = "fixture:p@ss";
    let ciphertext = age_fixture::seal(root.path(), "git.token", marker.as_bytes());
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/git_credentials.rb"),
        r#"use_module "dev/git", package: nil, credentials: {
            "old.example.org" => { username: "old", token_secret: "@/secrets/unused.age" },
            "GIT.example.org" => { username: "wrong", token_secret: "@/secrets/unused.age" }
        }"#,
    )
    .unwrap();
    workspace::host(
        root.path(),
        r#"default_user "alice"
use_feature "git_credentials"
use_module "dev/git", credential_helpers: { default: :store }, credentials: {
    "old.example.org" => nil,
    "GIT.example.org" => { username: "aléx@example.org", token_secret: "@/secrets/git.token.age" }
}
for_user("bob") { use_module "dev/git", package: nil, credential_helpers: { default: :store } }
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let mut declarations = evaluation.declarations.iter();
    let credentials = declarations
        .find(|file| file.arguments == [json!("~/.git-credentials")])
        .unwrap();
    assert_eq!(credentials.attributes["mode"], 0o600);
    assert_eq!(credentials.target_user.as_deref(), Some("alice"));
    let FileData::Sensitive { fragments } = &credentials.content.as_ref().unwrap().data else {
        panic!("credentials must contain encrypted references");
    };
    let [
        dotm::build::FileFragment::Literal { bytes: prefix },
        dotm::build::FileFragment::Secret { item, format, .. },
        dotm::build::FileFragment::Literal { bytes: suffix },
    ] = fragments.as_slice()
    else {
        panic!("expected a single secret reference between URL components");
    };
    assert_eq!(prefix, b"https://al%C3%A9x%40example.org:");
    assert_eq!(item.name, "secrets/git.token.age");
    assert_eq!(serde_json::to_value(format).unwrap(), "url_userinfo");
    assert_eq!(suffix, b"@git.example.org\n");
    for file in &evaluation.declarations {
        if file.arguments == [json!("~/.gitconfig")] {
            let expected = match file.target_user.as_deref() {
                Some("alice") => "helper = \"store --file ~/.git-credentials\"",
                Some("bob") => "helper = \"store\"",
                user => panic!("unexpected Git configuration for {user:?}"),
            };
            assert!(rendered(file).contains(expected));
        }
    }

    let built = Cache::at(root.path().join("cache"))
        .build(root.path(), "lab")
        .unwrap();
    let bytes = fs::read(built.info.path).unwrap();
    let bundle = read_verified(&bytes, &built.info.sha256).unwrap();
    let credentials = bundle
        .manifest
        .declarations
        .iter()
        .find(|file| file.arguments == [json!("~/.git-credentials")])
        .unwrap();
    let BlobData::Sensitive { secret_parts } = &credentials.content.as_ref().unwrap().data else {
        panic!("bundle credentials must contain encrypted references");
    };
    let [
        BlobFragment::Literal { blob: prefix_blob },
        BlobFragment::Secret { blob, item, format },
        BlobFragment::Literal { blob: suffix_blob },
    ] = secret_parts.as_slice()
    else {
        panic!("expected one ciphertext between the URL components");
    };
    assert_eq!(item.name, "secrets/git.token.age");
    assert_eq!(*format, dotm::build::SecretFormat::UrlUserinfo);
    assert_eq!(bundle.blobs[blob], ciphertext);
    assert_eq!(&bundle.blobs[prefix_blob], prefix);
    assert_eq!(&bundle.blobs[suffix_blob], suffix);
    let manifest = serde_json::to_string(&bundle.manifest).unwrap();
    for value in [marker, "fixture%3Ap%40ss"] {
        assert!(!manifest.contains(value));
        assert!(bundle.blobs.values().all(|bytes| {
            !bytes
                .windows(value.len())
                .any(|window| window == value.as_bytes())
        }));
    }

    workspace::host(
        root.path(),
        r#"default_user "alice"
use_module "dev/git", package: nil, credentials: {
    "git.example.org" => { username: "alice", token_secret: "@/secrets/git.token.age" }
}
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let declarations = module_declarations(&evaluation);
    let [file] = declarations.as_slice() else {
        panic!("expected only the credentials file");
    };
    assert_eq!(file.arguments, [json!("~/.git-credentials")]);
}
