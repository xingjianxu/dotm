use std::fs;
use std::process::Command;

use dotm::build::{Declaration, Evaluation, FileData, FileFragment, SecretFormat, evaluate};
use serde_json::{Value, json};
use tempfile::TempDir;

const MODELS: &str = "~/.pi/agent/models.json";
const SETTINGS: &str = "~/.pi/agent/settings.json";

fn workspace(code: &str) -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::write(
        root.path().join("hosts/lab.rb"),
        format!("default_user 'alice', nopasswd: false\n{code}"),
    )
    .unwrap();
    root
}

fn build(code: &str) -> Evaluation {
    let result = evaluate(workspace(code).path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    result
}

fn file<'a>(result: &'a Evaluation, path: &str) -> &'a Declaration {
    let file = result
        .declarations
        .iter()
        .find(|d| d.kind == "file" && d.arguments == [path])
        .unwrap();
    assert_eq!(file.target_user.as_deref(), Some("alice"));
    assert_eq!(file.attributes["mode"], 0o600);
    assert_eq!(file.attributes["validate"][0], "/usr/bin/python");
    assert_eq!(
        file.attributes["validate"]
            .as_array()
            .unwrap()
            .last()
            .unwrap(),
        "%s"
    );
    file
}

// Substitute the entry names to check that each provider got its own user secret.
fn models(result: &Evaluation) -> Vec<u8> {
    let FileData::Sensitive { fragments } = &file(result, MODELS).content.as_ref().unwrap().data
    else {
        panic!("expected encrypted provider credentials");
    };
    let mut bytes = vec![];
    for part in fragments {
        match part {
            FileFragment::Literal { bytes: literal } => bytes.extend(literal),
            FileFragment::Secret { item, format, .. } => {
                assert_eq!(*format, SecretFormat::JsonString);
                serde_json::to_writer(&mut bytes, &item.name).unwrap();
            }
        }
    }
    bytes
}

fn settings(result: &Evaluation) -> Value {
    let FileData::Plain { bytes } = &file(result, SETTINGS).content.as_ref().unwrap().data else {
        panic!("settings must not contain credentials");
    };
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn package_only_and_optional_files() {
    let installed = build("use_module 'ai/pi'");
    let declarations: Vec<_> = installed
        .declarations
        .iter()
        .filter(|item| item.module_origin.is_some())
        .collect();
    let [package] = declarations.as_slice() else {
        panic!("expected only the Pi package")
    };
    assert_eq!(package.kind, "aur_packages");
    assert_eq!(package.arguments, ["pi-coding-agent-bin"]);
    assert!(
        build("use_module 'ai/pi', package: nil")
            .declarations
            .iter()
            .all(|item| item.module_origin.is_none())
    );

    let result = build(
        "use_module 'ai/pi', providers: {openai: {api_key_secret: '@/secrets/openai.key.age'}}",
    );
    assert!(
        result
            .declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments == ["python"])
    );
    let dirs = result
        .declarations
        .iter()
        .filter(|d| d.kind == "directory")
        .collect::<Vec<_>>();
    assert_eq!(dirs.len(), 2);
    assert!(dirs.iter().all(|d| d.attributes["mode"] == 0o700));
    assert_eq!(
        result
            .declarations
            .iter()
            .filter(|d| d.kind == "file")
            .count(),
        1
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&models(&result)).unwrap(),
        json!({"providers":{"openai":{"apiKey":"secrets/openai.key.age"}}})
    );

    let result = build("use_module 'ai/pi', package: nil, extra_config: {theme: 'dark'}");
    assert_eq!(settings(&result), json!({"theme":"dark"}));
    assert_eq!(
        result
            .declarations
            .iter()
            .filter(|d| d.kind == "file")
            .count(),
        1
    );
}

#[test]
fn native_models_and_settings_keep_their_json_shape() {
    let result = build(
        r#"
use_module "ai/pi", package: nil,
  providers: {
    openai: {api_key_secret: "@/secrets/primary.age", modelOverrides: {"gpt-5.4" => {maxTokens: 1024}}},
    company: {api_key_secret: "@/secrets/other.age", api: "openai-completions", baseUrl: "https://example.com/v1",
      compat: {supportsStore: false}, models: [
        {id: "a/b", reasoning: true, input: ["text", "image"], contextWindow: 8192,
         thinkingLevelMap: {high: "high", max: nil}},
        {id: "c", name: "Test", api: "openai-responses", maxTokens: 1024}
      ]}
  },
  extra_config: {defaultProvider: "company", defaultModel: "a/b", enabledModels: ["company/*"],
                 defaultThinkingLevel: "high", quietStartup: "header", hideThinkingBlock: false}
"#,
    );
    assert!(
        !result
            .declarations
            .iter()
            .any(|d| d.kind.ends_with("packages"))
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&models(&result)).unwrap(),
        json!({"providers":{
            "openai":{"apiKey":"secrets/primary.age","modelOverrides":{"gpt-5.4":{"maxTokens":1024}}},
            "company":{"apiKey":"secrets/other.age","api":"openai-completions","baseUrl":"https://example.com/v1",
                "compat":{"supportsStore":false},"models":[
                    {"id":"a/b","reasoning":true,"input":["text","image"],"contextWindow":8192,
                     "thinkingLevelMap":{"high":"high","max":null}},
                    {"id":"c","name":"Test","api":"openai-responses","maxTokens":1024}
                ]}
        }})
    );
    assert_eq!(
        settings(&result),
        json!({"defaultProvider":"company","defaultModel":"a/b",
        "enabledModels":["company/*"],"defaultThinkingLevel":"high","quietStartup":"header","hideThinkingBlock":false})
    );
}

#[test]
fn host_resolves_per_provider_conflicts_and_cancels_inherited_entries() {
    let features = "use_feature 'first'\nuse_feature 'second'";
    let root = workspace(features);
    for (name, other) in [("first", "google"), ("second", "anthropic")] {
        let path = root.path().join("features").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("feature.rb"), format!(
            "use_module 'ai/pi', providers: {{openai: {{api_key_secret: '@/secrets/{name}.age'}}, {other}: {{api_key_secret: '@/secrets/{other}.age'}}}}, extra_config: {{theme: 'light'}}"
        )).unwrap();
    }
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(error.contains("providers"), "{error}");
    fs::write(root.path().join("hosts/lab.rb"),format!(
        "default_user 'alice', nopasswd: false\n{features}\nuse_module 'ai/pi', providers: {{openai: {{api_key_secret: '@/secrets/chosen.age'}}, google: nil}}, extra_config: {{theme: nil}}"
    )).unwrap();
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    assert!(
        !result
            .declarations
            .iter()
            .any(|d| d.arguments == [SETTINGS])
    );
    let direct = build(
        "use_module 'ai/pi', providers: {anthropic: {api_key_secret: '@/secrets/anthropic.age'}, openai: {api_key_secret: '@/secrets/chosen.age'}}",
    );
    assert_eq!(models(&result), models(&direct));
}

#[test]
fn rejects_unmanaged_credentials_and_invalid_native_fields() {
    for (args, diagnostic) in [
        ("package: 'pi'", "parameter :package must be one of"),
        (
            "providers: {openai: 'raw-value'}",
            "providers openai must be a Hash",
        ),
        (
            "providers: {openai: {apiKey: 'raw-value'}}",
            "providers openai has unknown keys [:apiKey]",
        ),
        (
            "providers: {openai: {api_key_secret: '../bad'}}",
            "invalid secret providers openai api_key_secret; expected a relative .age path",
        ),
        (
            "providers: {openai: {}, 'openai' => nil}",
            "providers has duplicate key \"openai\"",
        ),
        (
            "providers: {OpenAI: {api_key_secret: '@/secrets/key.age'}}",
            "invalid Pi provider ID",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', headers: {Authorization: 'raw-value'}}}",
            "providers openai has unknown keys [:headers]",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', modelOverrides: {gpt: {apiKey: 'raw-value'}}}}",
            "providers openai modelOverrides gpt has unknown keys [:apiKey]",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', models: [{id: 'test', headers: {}}]}}",
            "providers openai models entry 1 has unknown keys [:headers]",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', models: [{id: 'a'}, {id: 'a'}]}}",
            "providers openai has duplicate model IDs",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', models: [{id: 'a', maxTokens: 0}]}}",
            "providers openai models entry 1 maxTokens must be a positive integer",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', models: [{name: 'a'}]}}",
            "providers openai models entry 1 id entries must be single lines without control characters",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', baseUrl: 'http://example.com'}}",
            "providers openai baseUrl requires HTTPS outside loopback",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', baseUrl: 'https://raw-value@example.com'}}",
            "providers openai baseUrl requires an API URL without credentials, query or fragment",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', baseUrl: 'https://example.com?key=raw-value'}}",
            "providers openai baseUrl requires an API URL without credentials, query or fragment",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', compat: {supportsStore: 'yes'}}}",
            "providers openai compat supportsStore must be true or false",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', api: 'invalid protocol'}}",
            "providers openai api must be a Pi protocol ID",
        ),
        (
            "providers: {openai: {api_key_secret: '@/secrets/key.age', compat: {thinkingFormat: 'bad'}}}",
            "providers openai compat thinkingFormat must be one of",
        ),
        (
            "extra_config: {theme: 'light', Theme: nil}",
            "extra_config has duplicate key \"theme\"",
        ),
        (
            "extra_config: {apiKey: 'raw-value'}",
            "unsupported extra_config apiKey",
        ),
        (
            "extra_config: {providers: {}}",
            "unsupported extra_config providers",
        ),
        (
            "extra_config: {defaultThinkingLevel: 'invalid'}",
            "extra_config defaultThinkingLevel must be one of",
        ),
        (
            "extra_config: {theme: 'a', 'theme' => 'b'}",
            "extra_config has duplicate key \"theme\"",
        ),
    ] {
        let root = workspace(&format!("use_module 'ai/pi', {args}"));
        let err = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            !err.contains("raw-value"),
            "raw input leaked for {diagnostic}"
        );
        assert!(err.contains(diagnostic), "expected {diagnostic:?}: {err}");
    }
}

#[test]
fn validates_resolved_keys_without_echoing_them() {
    let result =
        build("use_module 'ai/pi', providers: {openai: {api_key_secret: '@/secrets/key.age'}}");
    let validate = file(&result, MODELS).attributes["validate"]
        .as_array()
        .unwrap();
    let staging = tempfile::NamedTempFile::new().unwrap();
    for key in [
        "fixture-key",
        "",
        "bad key",
        "a\nb",
        "!command",
        "${TOKEN}",
        "abc$KEY",
    ] {
        fs::write(
            staging.path(),
            json!({"providers":{"openai":{"apiKey":key}}}).to_string(),
        )
        .unwrap();
        let output = Command::new("python3")
            .args(
                validate[1..validate.len() - 1]
                    .iter()
                    .map(|a| a.as_str().unwrap()),
            )
            .arg(staging.path())
            .output()
            .unwrap();
        assert_eq!(output.status.success(), key == "fixture-key");
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
}
