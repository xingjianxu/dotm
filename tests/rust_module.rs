#[path = "support/build_report.rs"]
mod build_report;

use std::fs;
use std::process::Command;

use dotm::build::{Declaration, Evaluation, FileData, evaluate};
use dotm::bundle::BundleInfo;
use serde_json::{Value, json};
use tempfile::TempDir;
use toml_edit::DocumentMut;

const MANIFEST: &str = "~/.config/dotm/rust-toolchains.json";
const CARGO: &str = "~/.cargo/config.toml";
const ACTION: &str = "install-rust-toolchains";

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn host(root: &TempDir, body: &str) {
    fs::write(root.path().join("hosts/lab.rb"), body).unwrap();
}

fn build(root: &TempDir, body: &str) -> Evaluation {
    host(
        root,
        &format!("default_user 'alice', nopasswd: false\n{body}"),
    );
    let build = evaluate(root.path(), "lab").unwrap();
    assert!(build.inputs.reusable);
    build
}

fn resource<'a>(build: &'a Evaluation, user: &str, kind: &str, name: &str) -> &'a Declaration {
    let mut found = build.declarations.iter().filter(|item| {
        item.kind == kind && item.target_user.as_deref() == Some(user) && item.arguments == [name]
    });
    let item = found
        .next()
        .unwrap_or_else(|| panic!("missing {kind} {name} for {user}"));
    assert!(found.next().is_none(), "duplicate {kind} {name} for {user}");
    item
}

fn text<'a>(build: &'a Evaluation, user: &str, path: &str) -> &'a str {
    let file = resource(build, user, "file", path);
    assert_eq!(file.attributes["mode"], 0o600);
    let validate = file.attributes["validate"].as_array().unwrap();
    assert_eq!(validate[0], "/usr/bin/python");
    assert!(validate.contains(&json!("%s")));
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain configuration");
    };
    std::str::from_utf8(bytes).unwrap()
}

fn manifest(build: &Evaluation, user: &str) -> Value {
    serde_json::from_str(text(build, user, MANIFEST)).unwrap()
}

fn packages(build: &Evaluation) -> Vec<&str> {
    let mut packages: Vec<_> = build
        .declarations
        .iter()
        .filter(|item| item.kind == "packages")
        .flat_map(|item| &item.arguments)
        .map(|name| name.as_str().unwrap())
        .collect();
    packages.sort_unstable();
    packages
}

#[test]
fn defaults_install_stable_with_both_tuna_mirrors_and_a_user_action() {
    let root = workspace();
    let build = build(&root, "use_module 'dev/rust'");
    assert_eq!(packages(&build), ["base-devel", "python", "rustup"]);
    assert_eq!(
        manifest(&build, "alice"),
        json!({
            "default_toolchain": "stable",
            "mirror": "tuna",
            "toolchains": {"stable": {
                "profile": "default", "components": ["rust-analyzer", "rust-src"], "targets": []
            }}
        })
    );
    for name in ["~/.config/dotm", "~/.cargo"] {
        assert_eq!(
            resource(&build, "alice", "directory", name).attributes["mode"],
            0o700
        );
    }
    let path = resource(&build, "alice", "env", "PATH");
    assert!(
        path.attributes["append"]
            .to_string()
            .contains("/usr/lib/rustup/bin")
    );
    let action = resource(&build, "alice", "action", ACTION);
    assert_eq!(action.attributes["timeout"], 1800);
    assert_eq!(action.attributes["watch"], json!([MANIFEST]));
    for (key, value) in [
        (
            "RUSTUP_DIST_SERVER",
            "https://mirrors.tuna.tsinghua.edu.cn/rustup",
        ),
        (
            "RUSTUP_UPDATE_ROOT",
            "https://mirrors.tuna.tsinghua.edu.cn/rustup/rustup",
        ),
    ] {
        let env = resource(&build, "alice", "env", key);
        assert_eq!(env.attributes["scope"], "user");
        assert_eq!(env.attributes["value"], value);
    }
    let content = text(&build, "alice", CARGO);
    assert!(content.starts_with("# Managed by dotm (builtin/dev/rust)\n"));
    let config: DocumentMut = content.parse().unwrap();
    let index = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/";
    assert_eq!(
        config["source"]["crates-io"]["replace-with"].as_str(),
        Some("tuna")
    );
    assert_eq!(config["source"]["tuna"]["registry"].as_str(), Some(index));
    assert_eq!(config["registries"]["tuna"]["index"].as_str(), Some(index));
}

#[test]
fn pinned_default_and_optional_packages_do_not_pull_in_stable_or_system_rust() {
    let root = workspace();
    let pinned = build(
        &root,
        r#"use_module "dev/rust", default_toolchain: "1.90.0",
      base_devel: false, profile: :minimal, components: nil,
      tools: [:nextest, :expand, :audit, :deny, :llvm_cov, :machete, :bacon,
              :sccache, :mold, :lldb, :gdb, :clang, :cmake, :nextest]"#,
    );
    assert_eq!(
        packages(&pinned),
        [
            "bacon",
            "cargo-audit",
            "cargo-deny",
            "cargo-expand",
            "cargo-llvm-cov",
            "cargo-machete",
            "cargo-nextest",
            "clang",
            "cmake",
            "gdb",
            "lldb",
            "mold",
            "python",
            "rustup",
            "sccache"
        ]
    );
    assert!(
        !pinned
            .declarations
            .iter()
            .any(|d| d.kind == "env" && d.arguments == ["PATH"])
    );
    let spec = manifest(&pinned, "alice");
    assert_eq!(spec["default_toolchain"], "1.90.0");
    assert_eq!(
        spec["toolchains"],
        json!({
            "1.90.0": {"profile": "minimal", "components": [], "targets": []}
        })
    );

    let skip = build(
        &root,
        "use_module 'dev/rust', package: nil, tools: :nextest",
    );
    assert!(
        skip.declarations
            .iter()
            .all(|d| !matches!(d.kind.as_str(), "packages" | "aur_packages"))
    );
    resource(&skip, "alice", "action", ACTION);
    text(&skip, "alice", CARGO);
}

#[test]
fn host_resolves_feature_conflicts_and_merges_toolchains_per_user() {
    let root = workspace();
    let features = root.path().join("features");
    fs::create_dir(&features).unwrap();
    fs::write(
        features.join("web.rb"),
        r#"use_module "dev/rust", toolchains: {
      "stable" => {targets: "wasm32-unknown-unknown"}, "beta" => {}, "1.90.0" => {}
    }"#,
    )
    .unwrap();
    fs::write(
        features.join("native.rb"),
        r#"use_module "dev/rust", toolchains: {
      "stable" => {components: "clippy"},
      "nightly-2026-12-01" => {profile: :minimal, components: nil, targets: nil}
    }"#,
    )
    .unwrap();
    host(
        &root,
        "default_user 'alice'\nuse_feature 'web'\nuse_feature 'native'",
    );
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    for field in ["toolchains", "features/web.rb", "features/native.rb"] {
        assert!(error.contains(field), "{error}");
    }

    let mut previous = None;
    for order in [["web", "native"], ["native", "web"]] {
        let build = build(
            &root,
            &format!(
                r#"
use_feature "{}"
use_feature "{}"
use_module "dev/rust", targets: "aarch64-unknown-linux-gnu", components: "rustfmt",
  toolchains: {{
    "stable" => {{components: ["rust-src", "clippy", "rust-src"],
                 targets: ["wasm32-unknown-unknown", "wasm32-unknown-unknown"]}},
    "beta" => nil
  }}
for_user "bob" do
  use_feature "web"
  use_module "dev/rust", mirror: :official
end"#,
                order[0], order[1]
            ),
        );
        let alice = manifest(&build, "alice");
        assert_eq!(
            alice["toolchains"],
            json!({
                "stable": {"profile": "default", "components": ["clippy", "rust-src"], "targets": ["wasm32-unknown-unknown"]},
                "1.90.0": {"profile": "default", "components": ["rustfmt"], "targets": ["aarch64-unknown-linux-gnu"]},
                "nightly-2026-12-01": {"profile": "minimal", "components": [], "targets": []}
            })
        );
        let content = text(&build, "alice", MANIFEST);
        if let Some(prior) = previous.replace(content.to_owned()) {
            assert_eq!(prior, content);
        }
        let bob = manifest(&build, "bob");
        assert_eq!(bob["mirror"], "official");
        assert!(bob["toolchains"].get("beta").is_some());
        assert_eq!(
            bob["toolchains"]["stable"]["components"],
            json!(["rust-analyzer", "rust-src"])
        );
        assert!(
            !build
                .declarations
                .iter()
                .any(|d| d.target_user.as_deref() == Some("bob")
                    && ((d.kind == "env" && d.arguments != ["PATH"]) || d.arguments == [CARGO]))
        );
        for user in ["alice", "bob"] {
            resource(&build, user, "action", ACTION);
        }
    }
}

#[test]
fn cargo_can_be_unmanaged_or_extended_independently_of_rustup() {
    let root = workspace();
    let unmanaged = build(&root, "use_module 'dev/rust', manage_cargo: false");
    assert!(
        !unmanaged
            .declarations
            .iter()
            .any(|d| d.arguments == [CARGO] || d.arguments == ["~/.cargo"])
    );
    resource(&unmanaged, "alice", "env", "RUSTUP_DIST_SERVER");
    let official = build(
        &root,
        r#"use_module "dev/rust", mirror: :official,
        extra_config: ["[build]", "jobs = 2", "[net]", "retry = 0",
                       "[http]", "timeout = 30", "[term]", "verbose = true"]"#,
    );
    let config: DocumentMut = text(&official, "alice", CARGO).parse().unwrap();
    assert!(config.get("source").is_none() && config.get("registries").is_none());
    assert_eq!(config["build"]["jobs"].as_integer(), Some(2));
    assert_eq!(config["net"]["retry"].as_integer(), Some(0));
    assert_eq!(config["http"]["timeout"].as_integer(), Some(30));
    assert_eq!(config["term"]["verbose"].as_bool(), Some(true));
    let extra = build(
        &root,
        r#"use_module "dev/rust", extra_config: "[net]\nretry = 5""#,
    );
    let config: DocumentMut = text(&extra, "alice", CARGO).parse().unwrap();
    assert_eq!(config["net"]["retry"].as_integer(), Some(5));
    assert!(config["source"]["tuna"].is_table());
}

#[test]
fn rustup_bundle_is_reusable_without_ruby() {
    let root = workspace();
    host(
        &root,
        "default_user 'alice'\nuse_module 'dev/rust', default_toolchain: 'nightly'",
    );
    let cli = |cached| -> BundleInfo {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
        command
            .current_dir(root.path())
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("XDG_CONFIG_HOME", root.path().join("config"));
        if cached {
            command.env("PATH", "");
        }
        let output = command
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
    let first = cli(false);
    assert_eq!(first.sha256, cli(true).sha256);
    host(
        &root,
        "default_user 'alice'\nuse_module 'dev/rust', default_toolchain: '1.90'",
    );
    assert_ne!(first.sha256, cli(false).sha256);
}

#[test]
fn rejects_invalid_toolchains_options_and_unsafe_cargo_overrides() {
    let root = workspace();
    host(&root, "use_module 'dev/rust'");
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("scope :user")
    );
    for (args, reason) in [
        ("package: 'rust'", "package"),
        ("base_devel: 'yes'", "base_devel"),
        ("manage_cargo: 1", "manage_cargo"),
        ("mirror: 'tuna'", "mirror"),
        ("mirror: :other", "mirror"),
        ("tools: []", "tools"),
        ("tools: :rust", "tools"),
        ("tools: 'nextest'", "tools"),
        ("profile: :complete", "profile"),
        ("profile: 'minimal'", "profile"),
        ("default_toolchain: :stable", "default_toolchain"),
        ("default_toolchain: '--force'", "default_toolchain"),
        (
            "default_toolchain: 'nightly-2026-13-33'",
            "default_toolchain",
        ),
        ("default_toolchain: '1.90.0;exit'", "default_toolchain"),
        ("components: []", "components"),
        ("components: :clippy", "components"),
        ("components: '--force'", "components"),
        ("targets: []", "targets"),
        ("targets: 'wasm32-unknown-unknown,evil'", "targets"),
        ("toolchains: ['stable']", "toolchains"),
        ("toolchains: {'../custom' => {}}", "toolchain"),
        ("toolchains: {'../custom' => nil}", "toolchain"),
        ("toolchains: {nightly: {}}", "toolchain"),
        ("toolchains: {'stable' => {}, :stable => {}}", "duplicate"),
        ("toolchains: {'stable' => {}, 'STABLE' => {}}", "duplicate"),
        ("toolchains: {'beta' => true}", "toolchain"),
        ("toolchains: {'beta' => {unknown: 1}}", "unknown"),
        ("toolchains: {'beta' => {profile: :complete}}", "profile"),
        (
            "toolchains: {'beta' => {components: ['bad name']}}",
            "components",
        ),
        ("toolchains: {'beta' => {targets: '--force'}}", "targets"),
        (
            "manage_cargo: false, extra_config: ['[net]', 'retry = 3']",
            "extra_config",
        ),
        ("extra_config: {net: {retry: 1}}", "extra_config"),
        ("extra_config: '[source.crates-io]'", "extra_config"),
        ("extra_config: '[registries.tuna]'", "extra_config"),
        ("extra_config: ['[net]', '[net]']", "extra_config"),
        ("extra_config: ['[build]', 'jobs = 0']", "extra_config"),
        ("extra_config: ['[build]', 'rustc = 1']", "extra_config"),
        ("extra_config: ['[net]', 'retry = -1']", "extra_config"),
        ("extra_config: ['[http]', 'timeout = 0']", "extra_config"),
        ("extra_config: ['[term]', 'verbose = 1']", "extra_config"),
        (
            "extra_config: ['[net]', 'retry = 3', 'retry = 5']",
            "extra_config",
        ),
        (r#"extra_config: "[net]\nretry = 3\u0000""#, "extra_config"),
    ] {
        host(
            &root,
            &format!("default_user 'alice'\nuse_module 'dev/rust', {args}"),
        );
        let message = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(message.contains(reason), "{args}: {message}");
    }
}

#[test]
fn staged_validators_reject_invalid_dates_and_cargo_overrides_before_publication() {
    let root = workspace();
    let build = build(
        &root,
        r#"use_module "dev/rust",
      extra_config: "[net]\nretry = 3\n[term]\nverbose = true""#,
    );
    let staged = root.path().join(".dotm-staged");
    let check = |path: &str, content: &str, valid: bool| {
        let validator = resource(&build, "alice", "file", path).attributes["validate"]
            .as_array()
            .unwrap();
        assert_eq!(validator.last().unwrap(), "%s");
        fs::write(&staged, content).unwrap();
        let output = Command::new("python3")
            .args(
                validator[1..validator.len() - 1]
                    .iter()
                    .map(|v| v.as_str().unwrap()),
            )
            .arg(&staged)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            valid,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    let chains = text(&build, "alice", MANIFEST);
    check(MANIFEST, chains, true);
    check(
        MANIFEST,
        &chains.replace("stable", "nightly-2026-02-29"),
        false,
    );
    check(MANIFEST, &chains.replace("rust-src", "--force"), false);

    let cargo = text(&build, "alice", CARGO);
    check(CARGO, cargo, true);
    check(CARGO, &cargo.replace("retry = 3", "retry = true"), false);
    check(CARGO, &cargo.replace("sparse+", ""), false);
    check(CARGO, &format!("{cargo}\n[env]\nKEY = 'value'"), false);
    fs::write(root.path().join("config"), "# legacy").unwrap();
    check(CARGO, cargo, false);
}

#[test]
fn equivalent_component_sets_resolve_before_module_evaluation() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    let calls = "use_feature 'one'\nuse_feature 'two'";
    for (feature, value) in [("one", "'clippy'"), ("two", "['clippy','clippy']")] {
        fs::write(
            root.path().join(format!("features/{feature}.rb")),
            format!("use_module 'dev/rust', components: {value}"),
        )
        .unwrap();
    }
    let result = build(&root, calls);
    assert!(text(&result, "alice", MANIFEST).contains("clippy"));
    fs::write(
        root.path().join("features/two.rb"),
        "use_module 'dev/rust', components: 'rustfmt'",
    )
    .unwrap();
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("conflicting parameter")
    );
    build(
        &root,
        &format!("{calls}\nuse_module 'dev/rust', components: nil"),
    );
}
