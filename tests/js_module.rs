use std::fs;

use dotm::build::{Declaration, Evaluation, FileData, evaluate};
use serde_json::{Value, json};
use tempfile::TempDir;

const PATH: &str = "~/.config/dotm/js-toolchains.json";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn build(root: &TempDir, body: &str) -> Evaluation {
    fs::write(
        root.path().join("hosts/lab.rb"),
        format!("default_user 'alice'\n{body}"),
    )
    .unwrap();
    let build = evaluate(root.path(), "lab").unwrap();
    assert!(build.inputs.reusable);
    build
}

fn resource<'a>(build: &'a Evaluation, user: &str, kind: &str, name: &str) -> &'a Declaration {
    let mut found = build.declarations.iter().filter(|item| {
        item.kind == kind && item.target_user.as_deref() == Some(user) && item.arguments == [name]
    });
    let first = found.next().unwrap();
    assert!(found.next().is_none());
    first
}

fn contents<'a>(build: &'a Evaluation, user: &str) -> &'a [u8] {
    let file = resource(build, user, "file", PATH);
    assert_eq!(file.attributes["mode"], 0o600);
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected a plain toolchain manifest");
    };
    let validate = file.attributes["validate"].as_array().unwrap();
    assert_eq!(validate[0], "/usr/bin/node");
    assert_eq!(validate.last().unwrap(), "%s");
    assert!(validate.contains(&json!(std::str::from_utf8(bytes).unwrap())));
    bytes
}

fn manifest(build: &Evaluation, user: &str) -> Value {
    serde_json::from_slice(contents(build, user)).unwrap()
}

fn packages(build: &Evaluation) -> Vec<&str> {
    let mut names: Vec<_> = build
        .declarations
        .iter()
        .filter(|item| item.kind == "packages")
        .flat_map(|item| &item.arguments)
        .map(|name| name.as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn installs_only_bootstrap_packages_and_pins_user_tools() {
    let build = build(&workspace(), "use_module 'dev/js'");
    assert_eq!(packages(&build), ["gcc", "make", "nodejs", "npm", "python"]);
    assert_eq!(
        manifest(&build, "alice"),
        json!({
            "tools": {"typescript":"6.0.3","typescript-language-server":"6.1.0",
                "node-gyp":"13.2.0","@biomejs/biome":"2.6.11","pnpm":"12.29.0"},
            "npm": {}
        })
    );
    assert_eq!(
        resource(&build, "alice", "env", "PATH").attributes["prepend"],
        json!(["~/.local/bin"])
    );
    let action = resource(&build, "alice", "action", "install-js-toolchains");
    assert_eq!(action.attributes["watch"], json!([PATH]));
    assert_eq!(action.attributes["timeout"], 1800);
    assert_eq!(
        resource(&build, "alice", "directory", "~/.config/dotm").attributes["mode"],
        0o700
    );
}

#[test]
fn switches_change_only_their_own_tools_and_native_dependencies() {
    let root = workspace();
    let options = [
        ("language_server", "typescript-language-server"),
        ("native_build", "node-gyp"),
        ("pnpm", "pnpm"),
        ("biome", "@biomejs/biome"),
        ("bun", "bun"),
    ];
    for mask in 0..32 {
        let flags = options
            .iter()
            .enumerate()
            .map(|(n, (key, _))| format!("{key}: {}", mask & (1 << n) != 0))
            .collect::<Vec<_>>()
            .join(", ");
        let build = build(
            &root,
            &format!("use_module 'dev/js', package: 'nodejs-lts-krypton', {flags}"),
        );
        let actual = manifest(&build, "alice");
        let tools = actual["tools"].as_object().unwrap();
        assert!(tools.contains_key("typescript"));
        for (n, (_, tool)) in options.iter().enumerate() {
            assert_eq!(tools.contains_key(*tool), mask & (1 << n) != 0, "{flags}");
        }
        let mut expected = vec!["nodejs-lts-krypton", "npm"];
        if mask & 2 != 0 {
            expected = vec!["gcc", "make", "nodejs-lts-krypton", "npm", "python"];
        }
        assert_eq!(packages(&build), expected);
    }
}

#[test]
fn users_are_independent_and_nil_still_installs_global_tools() {
    let root = workspace();
    let build = build(
        &root,
        "use_module 'dev/js', package: nil, bun: true\nfor_user('bob') { use_module 'dev/js', package: 'nodejs-lts-jod', native_build: false }",
    );
    assert_eq!(packages(&build), ["nodejs-lts-jod", "npm"]);
    assert_eq!(manifest(&build, "alice")["tools"]["bun"], "1.4.5");
    assert!(manifest(&build, "bob")["tools"]["bun"].is_null());
    resource(&build, "alice", "action", "install-js-toolchains");
    resource(&build, "bob", "action", "install-js-toolchains");
}

#[test]
fn conflicting_features_need_host_arbitration_and_key_cancellation_is_stable() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/a.rb"),
        "use_module 'dev/js', pnpm: false, extra_config: {'fetch-retries'=>2}",
    )
    .unwrap();
    fs::write(
        root.path().join("features/b.rb"),
        "use_module 'dev/js', pnpm: true, bun: true, extra_config: {'fetch-timeout': 600000}",
    )
    .unwrap();
    let calls = "use_feature 'a'\nuse_feature 'b'";
    fs::write(
        root.path().join("hosts/lab.rb"),
        format!("default_user 'alice'\n{calls}"),
    )
    .unwrap();
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("pnpm")
    );
    let host =
        "use_module 'dev/js', pnpm: false, package: nil, extra_config: {'fetch-retries'=>nil}";
    let a = build(&root, &format!("{calls}\n{host}"));
    let b = build(&root, &format!("{host}\nuse_feature 'b'\nuse_feature 'a'"));
    let value = manifest(&a, "alice");
    assert_eq!(value["npm"], json!({"fetch-timeout":600000}));
    assert_eq!(value["tools"]["bun"], "1.4.5");
    assert!(value["tools"]["pnpm"].is_null());
    assert!(packages(&a).is_empty());
    assert_eq!(contents(&a, "alice"), contents(&b, "alice"));
}

#[test]
fn rejects_unsafe_targets_and_invalid_settings() {
    let root = workspace();
    for arg in [
        "package: 'node'",
        "bun: nil",
        "biome: 1",
        "pnpm: 'true'",
        "native_build: :no",
        "language_server: []",
        "extra_config: []",
        "extra_config: {'prefix'=>'/tmp'}",
        "extra_config: {'fetch-timeout'=>0}",
        "extra_config: {'fetch-timeout'=>600001}",
        "extra_config: {'fetch-retries'=>11}",
        "extra_config: {'fetch-retries'=>-1}",
        "extra_config: {'fetch-timeout'=>'3'}",
        "extra_config: {'fetch-timeout'=>1, 'FETCH-TIMEOUT'=>2}",
        "extra_config: {'fetch-retries'=>0, 'fetch-retries':1}",
    ] {
        fs::write(
            root.path().join("hosts/lab.rb"),
            format!("default_user 'alice'\nuse_module 'dev/js', {arg}"),
        )
        .unwrap();
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            error.contains(arg.split(':').next().unwrap()),
            "{arg}: {error}"
        );
    }
    for scope in ["", "default_user 'root'"] {
        fs::write(
            root.path().join("hosts/lab.rb"),
            format!("{scope}\nuse_module 'dev/js'"),
        )
        .unwrap();
        assert!(evaluate(root.path(), "lab").is_err());
    }
}
