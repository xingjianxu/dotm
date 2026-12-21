use dotm::build::{Declaration, Evaluation, FileData, evaluate};
use std::fs;
use tempfile::TempDir;

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::create_dir(root.path().join("features")).unwrap();
    root
}

fn build(root: &TempDir, body: &str) -> Evaluation {
    fs::write(
        root.path().join("hosts/lab.rb"),
        format!("default_user 'alice', nopasswd: false\n{body}"),
    )
    .unwrap();
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    result
}

fn packages<'a>(result: &'a Evaluation, source: &str) -> Vec<&'a str> {
    let mut names: Vec<_> = result
        .declarations
        .iter()
        .filter(|d| d.kind == "packages" && d.source.path == source)
        .flat_map(|d| &d.arguments)
        .map(|arg| arg.as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}

fn file<'a>(result: &'a Evaluation, user: &str, path: &str) -> &'a Declaration {
    let mut matches = result.declarations.iter().filter(|d| {
        d.kind == "file" && d.target_user.as_deref() == Some(user) && d.arguments == [path]
    });
    let item = matches
        .next()
        .unwrap_or_else(|| panic!("missing {path} for {user}"));
    assert!(matches.next().is_none(), "duplicate {path} for {user}");
    assert_eq!(item.attributes["mode"], 0o600);
    assert!(item.attributes.contains_key("validate"));
    item
}

fn text(item: &Declaration) -> &str {
    let FileData::Plain { bytes } = &item.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    std::str::from_utf8(bytes).unwrap()
}

const DEV: &str = "builtin/features/dev/feature.rb";
const JS: &str = "builtin/modules/dev/js/module.rb";

#[test]
fn defaults_delegate_to_all_four_modules_without_claiming_git_or_gh_config() {
    let result = build(&workspace(), "use_feature 'dev'");
    assert_eq!(
        packages(&result, DEV),
        ["cmake", "jq", "just", "ninja", "shellcheck", "shfmt", "uv"]
    );
    assert_eq!(
        packages(&result, "builtin/modules/dev/git/module.rb"),
        ["git"]
    );
    assert_eq!(
        packages(&result, "builtin/modules/dev/gh/module.rb"),
        ["github-cli"]
    );
    assert_eq!(
        packages(&result, "builtin/modules/dev/rust/module.rb"),
        ["base-devel", "python", "rustup"]
    );
    assert!(packages(&result, JS).contains(&"typescript"));
    assert!(text(file(&result, "alice", "~/.cargo/config.toml")).contains("tuna"));
    assert!(
        result
            .declarations
            .iter()
            .filter(|d| d.kind == "file")
            .all(|d| d.source.path == "builtin/modules/dev/rust/module.rb")
    );
}

#[test]
fn forwards_configuration_and_merges_per_user_with_one_system_js_instance() {
    let root = workspace();
    fs::write(
        root.path().join("features/team.rb"),
        r#"
use_module "dev/git", aliases: { st: "status" }
use_module "dev/gh", extra_config: { pager: "less" }
"#,
    )
    .unwrap();
    let result = build(
        &root,
        r#"
use_feature "team"
use_feature "builtin/dev", package: %w[uv jq uv],
  rust: { mirror: :official, extra_config: "[net]\nretry = 4" },
  js: { pnpm: false, bun: true },
  git: { "name" => "Alice", email: "alice@example.com", aliases: { co: "checkout" } },
  gh: { credentials: { "github.com" => {username: "alice", token_secret: "@/secrets/gh.token.age"} },
        extra_config: {editor: "vim"} }
for_user "bob" do
  use_feature "builtin/dev", package: nil, git: { name: "Bob" }
end
use_module "dev/git", email: "host@example.com"
"#,
    );
    assert_eq!(packages(&result, DEV), ["jq", "uv"]);
    let js = packages(&result, JS);
    assert_eq!(js.iter().filter(|&&name| name == "nodejs").count(), 1);
    assert!(js.contains(&"bun"));
    assert!(!js.contains(&"pnpm"));
    assert!(
        result
            .declarations
            .iter()
            .filter(|d| d.source.path == JS)
            .all(|d| d.target_user.is_none())
    );
    assert!(text(file(&result, "alice", "~/.cargo/config.toml")).contains("retry = 4"));
    assert!(text(file(&result, "bob", "~/.cargo/config.toml")).contains("tuna"));
    let git = text(file(&result, "alice", "~/.gitconfig"));
    for value in ["Alice", "host@example.com", "status", "checkout"] {
        assert!(git.contains(value), "{git}");
    }
    let bob = text(file(&result, "bob", "~/.gitconfig"));
    assert!(bob.contains("Bob") && !bob.contains("email"));
    let gh = text(file(&result, "alice", "~/.config/gh/config.yml"));
    assert!(gh.contains("less") && gh.contains("vim"));
    assert!(matches!(
        file(&result, "alice", "~/.config/gh/hosts.yml")
            .content
            .as_ref()
            .unwrap()
            .data,
        FileData::Sensitive { .. }
    ));
    assert!(
        !result
            .declarations
            .iter()
            .any(|d| d.target_user.as_deref() == Some("bob")
                && d.source.path == "builtin/modules/dev/gh/module.rb"
                && d.kind == "file")
    );
}

#[test]
fn extra_packages_and_module_package_options_are_independent() {
    let result = build(
        &workspace(),
        r#"
use_feature "builtin/dev", package: "uv", rust: { package: nil }, js: { package: nil },
  git: { package: nil, name: "Alice" }, gh: { package: nil, extra_config: { pager: "cat" } }
"#,
    );
    assert_eq!(
        result
            .declarations
            .iter()
            .filter(|d| d.kind == "packages")
            .count(),
        1
    );
    assert_eq!(packages(&result, DEV), ["uv"]);
    assert!(text(file(&result, "alice", "~/.gitconfig")).contains("Alice"));
    assert!(text(file(&result, "alice", "~/.config/gh/config.yml")).contains("cat"));
    file(&result, "alice", "~/.config/dotm/rust-toolchains.json");
    let result = build(&workspace(), "use_feature 'builtin/dev', package: nil");
    assert!(packages(&result, DEV).is_empty());
    assert!(!packages(&result, JS).is_empty());
}

#[test]
fn workspace_dev_can_wrap_builtin_dev_and_host_can_resolve_conflicts() {
    let root = workspace();
    fs::write(
        root.path().join("features/dev.rb"),
        "use_feature 'builtin/dev', package: 'just', git: { editor: 'vim' }",
    )
    .unwrap();
    fs::write(
        root.path().join("features/other.rb"),
        "use_module 'dev/git', editor: 'hx'",
    )
    .unwrap();
    let calls = "default_user 'alice'\nuse_feature 'dev'\nuse_feature 'other'";
    fs::write(root.path().join("hosts/lab.rb"), calls).unwrap();
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("editor")
    );
    let result = build(
        &root,
        "use_feature 'dev'\nuse_feature 'other'\nuse_module 'dev/git', editor: 'nvim'",
    );
    assert!(text(file(&result, "alice", "~/.gitconfig")).contains("nvim"));
    assert_eq!(packages(&result, DEV), ["just"]);
}

#[test]
fn js_conflicts_across_users_are_resolved_once_for_the_host() {
    let root = workspace();
    let calls = r#"
use_feature "builtin/dev", js: { pnpm: false }
for_user("bob") { use_feature "builtin/dev", js: { pnpm: true } }
"#;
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
    let result = build(&root, &format!("{calls}\nuse_module 'dev/js', pnpm: false"));
    assert!(!packages(&result, JS).contains(&"pnpm"));
}

#[test]
fn rejects_missing_user_bad_tool_selection_and_invalid_module_arguments() {
    let root = workspace();
    let path = root.path().join("hosts/lab.rb");
    fs::write(&path, "use_feature 'builtin/dev'").unwrap();
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("target user")
    );
    for (options, message) in [
        ("package: []", "must not be empty"),
        ("package: 'git'", "package"),
        ("package: [:uv]", "package"),
        ("git: nil", "git must be a Hash"),
        ("gh: []", "gh must be a Hash"),
        ("rust: false", "rust must be a Hash"),
        ("js: 'nodejs'", "js must be a Hash"),
        ("git: {name: 'A', 'name' => 'B'}", "duplicate key"),
        ("gh: {unknown: true}", "unknown module parameter"),
        ("js: {bun: 42}", "bun"),
        ("rust: {mirror: :invalid}", "mirror"),
        ("other: {}", "unknown feature parameter"),
    ] {
        fs::write(
            &path,
            format!("default_user 'alice'\nuse_feature 'builtin/dev', {options}"),
        )
        .unwrap();
        let error = evaluate(root.path(), "lab").unwrap_err();
        assert!(error.to_string().contains(message), "{options}: {error:?}");
    }
}
