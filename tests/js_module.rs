use std::fs;

use dotm::build::{Evaluation, evaluate};
use tempfile::TempDir;

fn workspace() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

fn build(root: &TempDir, body: &str) -> Evaluation {
    fs::write(root.path().join("hosts/lab.rb"), body).unwrap();
    let build = evaluate(root.path(), "lab").unwrap();
    assert!(build.inputs.reusable);
    assert!(
        build
            .declarations
            .iter()
            .filter(|item| item.module_origin.is_some())
            .all(|item| { item.kind == "packages" && item.target_user.is_none() })
    );
    build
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
fn defaults_to_one_system_toolchain_without_npm_actions_or_user_environment() {
    let root = workspace();
    let expected = [
        "biome",
        "gcc",
        "make",
        "node-gyp",
        "nodejs",
        "npm",
        "pnpm",
        "python",
        "typescript",
        "typescript-language-server",
    ];
    for body in [
        "use_module 'dev/js'",
        "default_user 'alice', nopasswd: false\nuse_module 'dev/js'\nfor_user('bob') { use_module 'dev/js' }",
    ] {
        assert_eq!(packages(&build(&root, body)), expected);
    }
}

#[test]
fn switches_change_only_their_own_official_packages() {
    let root = workspace();
    let options: [(&str, &[&str]); 5] = [
        ("language_server", &["typescript-language-server"]),
        ("native_build", &["gcc", "make", "node-gyp", "python"]),
        ("pnpm", &["pnpm"]),
        ("biome", &["biome"]),
        ("bun", &["bun"]),
    ];
    for mask in 0..32 {
        let mut expected = vec!["nodejs-lts-krypton", "npm", "typescript"];
        let flags = options
            .iter()
            .enumerate()
            .map(|(n, (key, names))| {
                let enabled = mask & (1 << n) != 0;
                if enabled {
                    expected.extend_from_slice(names);
                }
                format!("{key}: {enabled}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let build = build(
            &root,
            &format!("use_module 'dev/js', package: 'nodejs-lts-krypton', {flags}"),
        );
        expected.sort_unstable();
        assert_eq!(packages(&build), expected, "{flags}");
    }
}

#[test]
fn nil_skips_every_package_even_with_bun() {
    let build = build(&workspace(), "use_module 'dev/js', package: nil, bun: true");
    assert!(build.declarations.is_empty());
}

#[test]
fn conflicting_features_need_host_arbitration_for_the_shared_toolchain() {
    let root = workspace();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/a.rb"),
        "use_module 'dev/js', pnpm: false",
    )
    .unwrap();
    fs::write(
        root.path().join("features/b.rb"),
        "use_module 'dev/js', pnpm: true, bun: true",
    )
    .unwrap();
    let calls = "use_feature 'a'\nuse_feature 'b'";
    fs::write(root.path().join("hosts/lab.rb"), calls).unwrap();
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("pnpm")
    );
    let host = "use_module 'dev/js', pnpm: false, package: 'nodejs-lts-jod'";
    let a = build(&root, &format!("{calls}\n{host}"));
    let b = build(&root, &format!("{host}\nuse_feature 'b'\nuse_feature 'a'"));
    assert_eq!(packages(&a), packages(&b));
    assert!(packages(&a).contains(&"bun"));
    assert!(packages(&a).contains(&"nodejs-lts-jod"));
    assert!(!packages(&a).contains(&"pnpm"));
}

#[test]
fn rejects_invalid_settings_and_obsolete_npm_options() {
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
        "extra_config: {'fetch-timeout'=>60000}",
        "extra_config: {'fetch-retries'=>2}",
    ] {
        fs::write(
            root.path().join("hosts/lab.rb"),
            format!("use_module 'dev/js', {arg}"),
        )
        .unwrap();
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            error.contains(arg.split(':').next().unwrap()),
            "{arg}: {error}"
        );
    }
}
