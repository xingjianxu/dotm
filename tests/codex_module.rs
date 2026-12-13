use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, SecretFormat, evaluate};
use dotm::bundle::{BundleInfo, read_verified};
use serde_json::json;
use tempfile::TempDir;
use toml_edit::DocumentMut;

const CONFIG: &str = "~/.codex/config.toml";
const API_PROFILE: &str = "~/.codex/dotm-api.config.toml";
const CHATGPT_PROFILE: &str = "~/.codex/dotm-chatgpt.config.toml";
const API_KEY: &str = "~/.codex/dotm/api-key";
const CHATGPT_SEED: &str = "~/.codex/dotm/chatgpt-auth.seed";
const AUTH: &str = "~/.codex/auth.json";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn host(root: &TempDir, code: &str) {
    fs::write(root.path().join("hosts/lab.rb"), code).unwrap();
}

fn file<'a>(build: &'a Evaluation, user: &str, path: &str) -> Option<&'a Declaration> {
    build.declarations.iter().find(|decl| {
        decl.kind == "file"
            && decl.target_user.as_deref() == Some(user)
            && decl.arguments == [json!(path)]
    })
}

fn assert_private_file(file: &Declaration, user: &str) {
    // User-scoped paths inherit their target user's ownership.
    if let Some(owner) = file.attributes.get("owner") {
        assert_eq!(owner, user);
    }
    assert_eq!(file.attributes["mode"], 0o600);
}

fn config(build: &Evaluation, user: &str, path: &str) -> DocumentMut {
    let file = file(build, user, path).unwrap_or_else(|| panic!("missing {path} for {user}"));
    assert_private_file(file, user);
    assert!(
        file.attributes["validate"]
            .as_array()
            .is_some_and(|args| args.contains(&json!("%s")))
    );
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected a plain TOML configuration");
    };
    let text = std::str::from_utf8(bytes).unwrap();
    assert!(text.starts_with("# Managed by dotm (builtin/ai/codex)\n"));
    text.parse().unwrap()
}

#[test]
fn defaults_to_full_access_and_the_official_package() {
    let root = workspace();
    host(&root, "default_user 'alice'\nuse_module 'ai/codex'");
    let build = evaluate(root.path(), "lab").unwrap();
    for package in ["openai-codex", "python"] {
        assert!(
            build.declarations.iter().any(|decl| {
                decl.kind == "packages" && decl.arguments.contains(&json!(package))
            }),
            "missing official package {package}"
        );
    }
    let main = config(&build, "alice", CONFIG);
    assert_eq!(main["sandbox_mode"].as_str(), Some("danger-full-access"));
    assert_eq!(main["approval_policy"].as_str(), Some("never"));
    assert!(build.inputs.reusable);
}

fn module(root: &TempDir, args: &str) -> Evaluation {
    host(
        root,
        &format!("default_user 'alice'\nuse_module 'ai/codex', {args}"),
    );
    evaluate(root.path(), "lab").unwrap()
}

#[test]
fn access_presets_and_skipping_the_package() {
    let root = workspace();
    for (access, sandbox, approval) in [
        ("full", "danger-full-access", "never"),
        ("workspace", "workspace-write", "on-request"),
        ("read_only", "read-only", "on-request"),
    ] {
        let build = module(&root, &format!("package: nil, access: :{access}"));
        assert!(
            !build
                .declarations
                .iter()
                .any(|decl| matches!(decl.kind.as_str(), "packages" | "aur_packages"))
        );
        let main = config(&build, "alice", CONFIG);
        assert_eq!(main["sandbox_mode"].as_str(), Some(sandbox), "{access}");
        assert_eq!(main["approval_policy"].as_str(), Some(approval), "{access}");
    }
}

fn assert_secret(build: &Evaluation, user: &str, path: &str, name: Option<&str>) {
    let declaration = file(build, user, path);
    let Some(name) = name else {
        assert!(declaration.is_none(), "unexpected {path} for {user}");
        return;
    };
    let declaration = declaration.unwrap_or_else(|| panic!("missing {path} for {user}"));
    assert_private_file(declaration, user);
    let FileData::Sensitive { fragments } = &declaration.content.as_ref().unwrap().data else {
        panic!("{path} must reference a user age item");
    };
    let [FileFragment::Secret { item, format, .. }] = fragments.as_slice() else {
        panic!("expected just the credential at {path}");
    };
    assert_eq!(item.name, name);
    assert_eq!(item.user.as_deref(), Some(user));
    assert_eq!(format, &SecretFormat::Raw);
}

#[test]
fn credential_selection_projects_only_the_requested_identities() {
    let root = workspace();
    for (api, chatgpt, selection, provider) in [
        (false, false, None, None),
        (true, false, None, Some("dotm-api")),
        (false, true, None, Some("openai")),
        (true, true, None, Some("dotm-api")),
        (true, true, Some("chatgpt"), Some("openai")),
        (true, true, Some("api_key"), Some("dotm-api")),
    ] {
        let mut args = vec!["package: nil".to_owned()];
        if api {
            args.push("api_key_secret: 'codex.api'".into());
        }
        if chatgpt {
            args.push("chatgpt_auth_secret: 'codex.chatgpt'".into());
        }
        if let Some(selection) = selection {
            args.push(format!("default_auth: :{selection}"));
        }
        let build = module(&root, &args.join(", "));
        let main = config(&build, "alice", CONFIG);
        let selected_provider = main.get("model_provider").and_then(|p| p.as_str());
        assert_eq!(selected_provider, provider, "{args:?}");
        let api_provider = main
            .get("model_providers")
            .and_then(|providers| providers.get("dotm-api"));
        assert_eq!(
            api_provider.is_some_and(|entry| entry.is_table()),
            api,
            "{args:?}"
        );
        for (enabled, profile_path, provider) in [
            (api, API_PROFILE, "dotm-api"),
            (chatgpt, CHATGPT_PROFILE, "openai"),
        ] {
            assert_eq!(
                file(&build, "alice", profile_path).is_some(),
                enabled,
                "{args:?}"
            );
            if enabled {
                let profile = config(&build, "alice", profile_path);
                assert_eq!(profile["model_provider"].as_str(), Some(provider));
                if provider == "dotm-api" {
                    assert!(profile["model_providers"]["dotm-api"].is_table());
                }
            }
        }
        assert_secret(&build, "alice", API_KEY, api.then_some("codex.api"));
        assert_secret(
            &build,
            "alice",
            CHATGPT_SEED,
            chatgpt.then_some("codex.chatgpt"),
        );
        assert!(file(&build, "alice", AUTH).is_none());
    }
}

#[test]
fn host_overrides_feature_settings_without_changing_other_users() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/develop.rb"),
        r#"use_module 'ai/codex', package: nil, access: :workspace,
  api_key_secret: 'inherited', extra_config: 'model = "feature-model"'"#,
    )
    .unwrap();
    host(
        &root,
        r#"
default_user 'alice'
use_feature 'develop'
use_module 'ai/codex', access: :read_only, api_key_secret: nil, extra_config: [
  'model = "host-model"', 'model_reasoning_effort = "high"', 'web_search = "cached"'
]
for_user 'bob' do
  use_feature 'develop'
end
"#,
    );
    let build = evaluate(root.path(), "lab").unwrap();
    let alice = config(&build, "alice", CONFIG);
    let bob = config(&build, "bob", CONFIG);
    assert_eq!(alice["sandbox_mode"].as_str(), Some("read-only"));
    assert_eq!(alice["model"].as_str(), Some("host-model"));
    assert_eq!(alice["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(alice["web_search"].as_str(), Some("cached"));
    assert_secret(&build, "alice", API_KEY, None);
    assert_eq!(bob["sandbox_mode"].as_str(), Some("workspace-write"));
    assert_eq!(bob["model"].as_str(), Some("feature-model"));
    assert!(bob.get("web_search").is_none());
    assert_secret(&build, "bob", API_KEY, Some("inherited"));
}

#[test]
fn rejects_invalid_parameters_and_only_accepts_controlled_extra_toml() {
    let root = workspace();
    for (args, field) in [
        ("package: 'codex-bin'", "package"),
        ("access: 'workspace'", "access"),
        ("access: :automatic", "access"),
        ("default_auth: 'chatgpt'", "default_auth"),
        ("default_auth: :api_key", "default_auth"),
        ("default_auth: :chatgpt", "default_auth"),
        (
            "default_auth: :api_key, chatgpt_auth_secret: 'other'",
            "default_auth",
        ),
        (
            "default_auth: :chatgpt, api_key_secret: 'other'",
            "default_auth",
        ),
        ("api_key_secret: 'bad/name'", "api_key_secret"),
        ("chatgpt_auth_secret: 42", "chatgpt_auth_secret"),
        ("extra_config: { model: 'demo' }", "extra_config"),
        (
            r#"extra_config: ['model = "one"', 'model = "two"']"#,
            "extra_config",
        ),
        (
            r#"extra_config: 'sandbox_mode = "read-only"'"#,
            "extra_config",
        ),
        (
            r#"extra_config: 'approval_policy = "never"'"#,
            "extra_config",
        ),
        (
            r#"extra_config: 'model_provider = "other"'"#,
            "extra_config",
        ),
        (
            r#"extra_config: 'cli_auth_credentials_store = "keyring"'"#,
            "extra_config",
        ),
        (r#"extra_config: '[model_providers.other]'"#, "extra_config"),
        (r#"extra_config: 'model = ["one"]'"#, "extra_config"),
        (
            r#"extra_config: ['model = "one"' + "\n" + 'web_search = "cached"']"#,
            "extra_config",
        ),
        (r#"extra_config: "model = \"one\"\u0000""#, "extra_config"),
    ] {
        host(
            &root,
            &format!("default_user 'alice'\nuse_module 'ai/codex', {args}"),
        );
        let err = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(err.contains(field), "{args}: {err}");
    }
    host(&root, "use_module 'ai/codex'");
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("scope :user")
    );
}

fn dotm(root: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root.path())
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("XDG_CONFIG_HOME", root.path().join("config"));
    command
}

fn set_user_secret(root: &TempDir, name: &str, value: &str) {
    let mut child = dotm(root)
        .args(["secret", "set", "--host", "lab", "--user", "alice", name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(value.as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn build_reuses_a_dual_credential_bundle_and_detects_rotation() {
    let root = workspace();
    let keys = root.path().join("hosts/lab/keys/users");
    fs::create_dir_all(&keys).unwrap();
    let recipient = dotm::secrets::init(&root.path().join("alice.key")).unwrap();
    fs::write(keys.join("alice.pub"), recipient).unwrap();
    host(&root, "age_key user: 'alice'\n");
    let key = "fixture-key-distinctive-for-codex";
    let auth = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"fixture-session-distinctive-for-codex","id_token":"fixture-id","refresh_token":"fixture-refresh"}}"#;
    set_user_secret(&root, "codex.api", key);
    set_user_secret(&root, "codex.auth", auth);
    host(
        &root,
        "age_key user: 'alice'\ndefault_user 'alice'\nuse_module 'ai/codex', api_key_secret: 'codex.api', chatgpt_auth_secret: 'codex.auth'\n",
    );

    let build = |without_ruby| -> BundleInfo {
        let mut cmd = dotm(&root);
        if without_ruby {
            cmd.env("PATH", "");
        }
        let output = cmd.args(["build", "--host", "lab"]).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let first = build(false);
    let cached = build(true);
    assert_eq!(first.sha256, cached.sha256);
    let archive = fs::read(first.path).unwrap();
    let bundle = read_verified(&archive, &first.sha256).unwrap();
    let manifest = serde_json::to_string(&bundle.manifest).unwrap();
    for marker in [key, "fixture-session-distinctive-for-codex"] {
        assert!(!manifest.contains(marker));
        assert!(
            bundle
                .blobs
                .values()
                .all(|b| !b.windows(marker.len()).any(|w| w == marker.as_bytes()))
        );
    }
    set_user_secret(&root, "codex.api", "rotated-synthetic-key");
    assert_ne!(build(false).sha256, first.sha256);
}

#[test]
fn rejects_old_module_name() {
    let root = workspace();
    host(&root, "default_user 'alice'\nuse_module 'dev/codex'");
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains("no built-in module \"dev/codex\""),
        "{error}"
    );
}
