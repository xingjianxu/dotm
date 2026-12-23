#[path = "support/build_report.rs"]
mod build_report;

#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, SecretFormat, evaluate};
use dotm::bundle::{BundleInfo, read_verified};
use serde_json::json;
use tempfile::TempDir;
use toml_edit::DocumentMut;

const CONFIG: &str = "~/.codex/config.toml";
const AGENTS_DIR: &str = "~/.codex/agents";
const AGENTS_MD: &str = "~/.codex/AGENTS.md";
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

fn managed_text<'a>(file: &'a Declaration, user: &str) -> &'a str {
    assert_private_file(file, user);
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain text");
    };
    let text = std::str::from_utf8(bytes).unwrap();
    assert!(text.starts_with("# Managed by dotm (builtin/ai/codex)\n"));
    text
}

fn config(build: &Evaluation, user: &str, path: &str) -> DocumentMut {
    let file = file(build, user, path).unwrap_or_else(|| panic!("missing {path} for {user}"));
    assert!(
        file.attributes["validate"]
            .as_array()
            .is_some_and(|args| args.contains(&json!("%s")))
    );
    managed_text(file, user).parse().unwrap()
}

fn assert_agent_config(
    build: &Evaluation,
    user: &str,
    main: &DocumentMut,
    main_model: &str,
    worker_model: &str,
    explorer_model: &str,
) {
    assert_eq!(main["model"].as_str(), Some(main_model));
    assert_eq!(main["review_model"].as_str(), Some(main_model));
    assert_eq!(main["plan_mode_reasoning_effort"].as_str(), Some("xhigh"));
    let agents = &main["agents"];
    assert_eq!(agents["enabled"].as_bool(), Some(true));
    assert_eq!(
        agents["max_concurrent_threads_per_session"].as_integer(),
        Some(6)
    );
    assert_eq!(
        agents["default_subagent_model"].as_str(),
        Some(worker_model)
    );
    assert_eq!(
        agents["default_subagent_reasoning_effort"].as_str(),
        Some("xhigh")
    );

    let directory = build
        .declarations
        .iter()
        .find(|decl| {
            decl.kind == "directory"
                && decl.target_user.as_deref() == Some(user)
                && decl.arguments == [json!(AGENTS_DIR)]
        })
        .unwrap_or_else(|| panic!("missing {AGENTS_DIR} for {user}"));
    assert_eq!(directory.attributes["mode"], 0o700);

    let instructions =
        file(build, user, AGENTS_MD).unwrap_or_else(|| panic!("missing {AGENTS_MD} for {user}"));
    let instructions = managed_text(instructions, user);
    let main_file = file(build, user, CONFIG).unwrap();
    let main_validator = main_file.attributes["validate"].as_array().unwrap();
    let check = &main_validator[..main_validator.len() - 2];
    for (role, model) in [
        ("worker", worker_model),
        ("tester", worker_model),
        ("explorer", explorer_model),
        ("reviewer", main_model),
    ] {
        assert!(instructions.contains(role), "missing {role} in {AGENTS_MD}");
        let path = format!("{AGENTS_DIR}/{role}.toml");
        let role_file =
            file(build, user, &path).unwrap_or_else(|| panic!("missing {path} for {user}"));
        let agent: DocumentMut = managed_text(role_file, user).parse().unwrap();
        assert_eq!(agent["name"].as_str(), Some(role));
        assert_eq!(agent["model"].as_str(), Some(model), "{role}");
        assert_eq!(
            agent["model_reasoning_effort"].as_str(),
            Some("xhigh"),
            "{role}"
        );
        for field in ["description", "developer_instructions"] {
            assert!(
                agent[field]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty()),
                "missing {field} for {role}"
            );
        }
        let mut expected_validator = check.to_vec();
        expected_validator.extend([json!("agent"), json!("%s"), json!(role)]);
        assert_eq!(role_file.attributes["validate"], json!(expected_validator));
    }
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

#[test]
fn defaults_to_multi_agent_with_role_specific_models_and_xhigh_reasoning() {
    let root = workspace();
    host(&root, "default_user 'alice'\nuse_module 'ai/codex'");
    let build = evaluate(root.path(), "lab").unwrap();
    let main = config(&build, "alice", CONFIG);
    assert_eq!(
        main.get("model_reasoning_effort")
            .and_then(|value| value.as_str()),
        Some("xhigh"),
        "default main reasoning effort"
    );
    assert_agent_config(
        &build,
        "alice",
        &main,
        "gpt-6.3-astra",
        "gpt-6.2-sol",
        "gpt-6-luna",
    );
    assert!(build.inputs.reusable);
}

fn module(root: &TempDir, args: &str) -> Evaluation {
    host(
        root,
        &format!("default_user 'alice', nopasswd: false\nuse_module 'ai/codex', {args}"),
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
        panic!("{path} must reference an age item");
    };
    let [FileFragment::Secret { item, format, .. }] = fragments.as_slice() else {
        panic!("expected just the credential at {path}");
    };
    assert_eq!(item.name, format!("secrets/{name}.age"));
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
            args.push("api_key_secret: '@/secrets/codex.api.age'".into());
        }
        if chatgpt {
            args.push("chatgpt_auth_secret: '@/secrets/codex.chatgpt.age'".into());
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
    let features = root.path().join("features");
    fs::create_dir(&features).unwrap();
    fs::write(
        features.join("develop.rb"),
        r#"use_module 'ai/codex', package: nil, access: :workspace,
  worker_model: 'feature-worker', explorer_model: 'feature-explorer',
  api_key_secret: '@/secrets/inherited.age', extra_config: 'model = "feature-model"'"#,
    )
    .unwrap();
    fs::write(
        features.join("alternative.rb"),
        "use_module 'ai/codex', multi_agent: true, worker_model: 'alternative-worker'",
    )
    .unwrap();
    host(
        &root,
        "default_user 'alice'\nuse_feature 'develop'\nuse_feature 'alternative'",
    );
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    for field in [
        "conflicting parameter :worker_model",
        "features/develop.rb",
        "features/alternative.rb",
    ] {
        assert!(error.contains(field), "{error}");
    }

    host(
        &root,
        r#"
default_user 'alice'
use_feature 'develop'
use_feature 'alternative'
use_module 'ai/codex', access: :read_only, api_key_secret: nil,
  worker_model: 'provider/host-worker:v2_1.0', explorer_model: 'provider/host-explorer:v2_1.0',
  extra_config: [
    'model = "provider/host-model:v2_1.0"', 'model_reasoning_effort = "high"', 'web_search = "cached"'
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
    assert_agent_config(
        &build,
        "alice",
        &alice,
        "provider/host-model:v2_1.0",
        "provider/host-worker:v2_1.0",
        "provider/host-explorer:v2_1.0",
    );
    assert_eq!(alice["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(alice["web_search"].as_str(), Some("cached"));
    assert_secret(&build, "alice", API_KEY, None);
    assert_eq!(bob["sandbox_mode"].as_str(), Some("workspace-write"));
    assert_agent_config(
        &build,
        "bob",
        &bob,
        "feature-model",
        "feature-worker",
        "feature-explorer",
    );
    assert_eq!(bob["model_reasoning_effort"].as_str(), Some("xhigh"));
    assert!(bob.get("web_search").is_none());
    assert_secret(&build, "bob", API_KEY, Some("inherited"));
    assert!(build.inputs.reusable);

    host(
        &root,
        "default_user 'alice'\nuse_feature 'alternative'\nuse_module 'ai/codex', multi_agent: false",
    );
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(error.contains("worker_model"), "{error}");
}

#[test]
fn disabling_multi_agent_preserves_credential_and_extra_config_behavior() {
    let root = workspace();
    let build = module(&root, "package: nil, multi_agent: false");
    let main = config(&build, "alice", CONFIG);
    assert_eq!(main.as_table().len(), 2);
    assert_eq!(main["sandbox_mode"].as_str(), Some("danger-full-access"));
    assert_eq!(main["approval_policy"].as_str(), Some("never"));

    let build = module(
        &root,
        r#"package: nil, multi_agent: false, api_key_secret: '@/secrets/codex.api.age',
          chatgpt_auth_secret: '@/secrets/codex.chatgpt.age', default_auth: :chatgpt,
          extra_config: ['model = "custom-main"', 'model_reasoning_effort = "high"']"#,
    );
    let main = config(&build, "alice", CONFIG);
    assert_eq!(main["model"].as_str(), Some("custom-main"));
    assert_eq!(main["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(main["model_provider"].as_str(), Some("openai"));
    assert_eq!(main["cli_auth_credentials_store"].as_str(), Some("file"));
    for key in ["review_model", "plan_mode_reasoning_effort", "agents"] {
        assert!(main.get(key).is_none(), "unexpected setting {key}");
    }
    for decl in &build.declarations {
        if let Some(path) = decl.arguments.first().and_then(|value| value.as_str()) {
            assert!(
                path != AGENTS_MD && path != AGENTS_DIR && !path.starts_with("~/.codex/agents/"),
                "unexpected resource {path}"
            );
        }
    }
    assert_eq!(
        config(&build, "alice", API_PROFILE)["model_provider"].as_str(),
        Some("dotm-api")
    );
    assert_eq!(
        config(&build, "alice", CHATGPT_PROFILE)["model_provider"].as_str(),
        Some("openai")
    );
    assert_secret(&build, "alice", API_KEY, Some("codex.api"));
    assert_secret(&build, "alice", CHATGPT_SEED, Some("codex.chatgpt"));
    assert!(build.inputs.reusable);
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
            "default_auth: :api_key, chatgpt_auth_secret: '@/secrets/other.age'",
            "default_auth",
        ),
        (
            "default_auth: :chatgpt, api_key_secret: '@/secrets/other.age'",
            "default_auth",
        ),
        ("multi_agent: nil", "multi_agent"),
        ("multi_agent: 'false'", "multi_agent"),
        ("multi_agent: :true", "multi_agent"),
        ("multi_agent: 0", "multi_agent"),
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
        (r#"extra_config: 'review_model = "other"'"#, "extra_config"),
        (
            r#"extra_config: 'plan_mode_reasoning_effort = "high"'"#,
            "extra_config",
        ),
        (r#"extra_config: '[agents]'"#, "extra_config"),
        (r#"extra_config: 'agents.enabled = false'"#, "extra_config"),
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
            &format!("default_user 'alice', nopasswd: false\nuse_module 'ai/codex', {args}"),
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

#[test]
fn rejects_invalid_and_disabled_agent_model_overrides() {
    let root = workspace();
    for field in ["worker_model", "explorer_model"] {
        for (value, options) in [
            ("nil", ""),
            ("7", ""),
            (":model", ""),
            ("''", ""),
            ("'two words'", ""),
            (r#""quote\"model""#, ""),
            (r#""model\nname""#, ""),
            ("'other-model'", "multi_agent: false, "),
            ("nil", "multi_agent: false, "),
        ] {
            host(
                &root,
                &format!("default_user 'alice'\nuse_module 'ai/codex', {options}{field}: {value}"),
            );
            let error = evaluate(root.path(), "lab").unwrap_err().to_string();
            assert!(error.contains(field), "{options}{field}: {value}: {error}");
        }
    }
}

fn dotm(root: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root.path())
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("XDG_CONFIG_HOME", root.path().join("config"));
    command
}

fn set_secret(root: &TempDir, name: &str, value: &str) {
    let mut child = dotm(root)
        .args(["secret", "encrypt", &format!("secrets/{name}.age")])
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
    age_fixture::workspace_identity(root.path(), &root.path().join("alice.key"));
    let key = "fixture-key-distinctive-for-codex";
    let auth = r#"{"auth_mode":"chatgpt","tokens":{"access_token":"fixture-session-distinctive-for-codex","id_token":"fixture-id","refresh_token":"fixture-refresh"}}"#;
    set_secret(&root, "codex.api", key);
    set_secret(&root, "codex.auth", auth);
    host(
        &root,
        "default_user 'alice'\nuse_module 'ai/codex', api_key_secret: '@/secrets/codex.api.age', chatgpt_auth_secret: '@/secrets/codex.auth.age'\n",
    );

    let build = |without_ruby| -> BundleInfo {
        let mut cmd = dotm(&root);
        if without_ruby {
            cmd.env("PATH", "");
        }
        let output = cmd
            .args(["build", "--json", "--host", "lab"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        build_report::single_bundle(&output)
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
    set_secret(&root, "codex.api", "rotated-synthetic-key");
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
