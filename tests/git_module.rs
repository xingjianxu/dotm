use std::fs;

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use tempfile::TempDir;

const MODULE: &str = "dev/git";
const HEADER: &str = "# Managed by dotm (builtin/dev/git)\n";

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

#[test]
fn renamed_builtin_rejects_the_old_name() {
    let root = workspace();
    host(&root, "default_user 'alice'\nuse_module 'development/git'");
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(error.contains("no built-in module"), "{error}");
    assert!(error.contains("development/git"), "{error}");

    host(&root, "default_user 'alice'\nuse_module 'dev/git'");
    assert_eq!(evaluate(root.path(), "lab").unwrap().declarations.len(), 1);
}

#[test]
fn helper_presets_merge_per_user_and_reset_the_previous_helpers() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/git_credentials.rb"),
        r#"use_module "dev/git", package: nil, credential_helpers: {
            default: :cache, "git.example.org" => :libsecret, "old.example.org" => :store
        }"#,
    )
    .unwrap();
    host(
        &root,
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
    let [file] = evaluation.declarations.as_slice() else {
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
    let root = workspace();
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
            "credentials: { '*.example.org' => { username: 'alice', token_secret: 'git.token' } }",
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
            "credentials: { 'git.example.org' => { username: '', token_secret: 'git.token' } }",
            "username",
        ),
        (
            r#"credentials: { "git.example.org" => { username: "one\ttwo", token_secret: "git.token" } }"#,
            "username",
        ),
        (
            "credentials: { 'git.example.org' => { username: 'alice', token_secret: 'private/git.token' } }",
            "token_secret",
        ),
    ] {
        host(
            &root,
            &format!("default_user 'alice'\nuse_module 'dev/git', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(reason), "{args}: {error}");
    }
}

#[test]
fn declared_credentials_use_only_user_scoped_encrypted_items() {
    let root = workspace();
    fs::create_dir_all(root.path().join("hosts/lab/keys/users")).unwrap();
    fs::write(
        root.path().join("hosts/lab/keys/users/alice.pub"),
        dotm::secrets::init(&root.path().join("alice.key")).unwrap(),
    )
    .unwrap();
    host(&root, "age_key user: 'alice'\n");
    let mut setter = std::process::Command::new(env!("CARGO_BIN_EXE_dotm"))
        .current_dir(root.path())
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .args([
            "secret",
            "set",
            "--host",
            "lab",
            "--user",
            "alice",
            "git.token",
        ])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut setter.stdin.take().unwrap(), b"fixture:p@ss").unwrap();
    assert!(setter.wait().unwrap().success());
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/git_credentials.rb"),
        r#"use_module "dev/git", package: nil, credentials: {
            "old.example.org" => { username: "old", token_secret: "unused" },
            "GIT.example.org" => { username: "wrong", token_secret: "unused" }
        }"#,
    )
    .unwrap();
    host(
        &root,
        r#"age_key user: "alice"
default_user "alice"
use_feature "git_credentials"
use_module "dev/git", credential_helpers: { default: :store }, credentials: {
    "old.example.org" => nil,
    "GIT.example.org" => { username: "aléx@example.org", token_secret: "git.token" }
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
    assert_eq!(item.user.as_deref(), Some("alice"));
    assert_eq!(item.name, "git.token");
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

    host(
        &root,
        r#"age_key user: "alice"
default_user "alice"
use_module "dev/git", package: nil, credentials: {
    "git.example.org" => { username: "alice", token_secret: "git.token" }
}
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let [file] = evaluation.declarations.as_slice() else {
        panic!("expected only the credentials file");
    };
    assert_eq!(file.arguments, [json!("~/.git-credentials")]);
}

#[test]
fn url_userinfo_secret_is_encoded_only_on_target_and_rejects_invalid_bytes() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let root = workspace();
    let identity = root.path().join("host.key");
    let keys = root.path().join("hosts/lab/keys");
    fs::create_dir_all(&keys).unwrap();
    fs::write(
        keys.join("host.pub"),
        dotm::secrets::init(&identity).unwrap(),
    )
    .unwrap();
    let machine = root.path().join("machine.toml");
    fs::write(&machine, format!("host_age_identity = {identity:?}\n")).unwrap();
    let target = root.path().join("candidate");
    host(
        &root,
        &format!(
            "age_key\nfile {target:?}, content: secret('token', format: :url_userinfo), mode: 0o600\n"
        ),
    );

    let dotm = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
        command
            .current_dir(root.path())
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .args(args);
        command
    };
    let build = |value: &[u8]| {
        let mut setter = dotm(&["secret", "set", "--host", "lab", "--system", "token"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        setter.stdin.take().unwrap().write_all(value).unwrap();
        assert!(setter.wait().unwrap().success());
        let output = dotm(&["build", "--host", "lab"]).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let info: dotm::bundle::BundleInfo = serde_json::from_slice(&output.stdout).unwrap();
        let archive = fs::read(info.path).unwrap();
        dotm::bundle::read_verified(&archive, &info.sha256).unwrap()
    };
    let state = dotm::state::StatePaths {
        database: root.path().join("state.db"),
        apply_lock: root.path().join("apply.lock"),
    };
    fs::write(&state.database, []).unwrap();
    fs::write(&state.apply_lock, []).unwrap();

    let bundle = build("fixture-token :@%/é-._~\r\n".as_bytes());
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["secret_format_url_userinfo"]
    );
    assert!(
        bundle
            .blobs
            .values()
            .all(|blob| !blob.windows(13).any(|part| part == b"fixture-token"))
    );
    let prepared = dotm::apply::prepare(&bundle, &state, &machine).unwrap();
    assert!(!format!("{:?}", prepared.plan()).contains("fixture-token"));
    let result = prepared.execute();
    assert_eq!(result.exit_code, 0, "{:?}", result.plan);
    let first = fs::read(&target).unwrap();
    assert_eq!(first, b"fixture-token%20%3A%40%25%2F%C3%A9-._~");

    for invalid in [
        b"\r\n".as_slice(),
        b"fixture-token\0",
        b"fixture-token\nbad",
        b"fixture-token\t",
        b"fixture-token\xff",
    ] {
        let bundle = build(invalid);
        let rejected = dotm::apply::prepare(&bundle, &state, &machine).unwrap();
        assert_eq!(rejected.exit_code(), 3);
        let diagnostic = format!("{:?}", rejected.plan());
        assert!(diagnostic.contains("url_userinfo"), "{diagnostic}");
        assert!(!diagnostic.contains("fixture-token"));
        assert_eq!(fs::read(&target).unwrap(), first);
    }
}
