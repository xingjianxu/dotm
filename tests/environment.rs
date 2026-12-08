use std::fs;

use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use dotm::target;
use serde_json::json;
use tempfile::TempDir;

fn build(cache: &Cache, root: &std::path::Path) -> VerifiedBundle {
    let built = cache.build(root, "lab").unwrap();
    read_verified(&fs::read(&built.info.path).unwrap(), &built.info.sha256).unwrap()
}

#[test]
fn evaluates_environment_and_resolves_path_order_in_target_plan() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::create_dir(root.join("features")).unwrap();
    fs::write(
        root.join("features/child.rb"),
        "env 'EDITOR', mkdefault('fallback')\n\
         env 'EMPTY', ''\n\
         env 'PATH', prepend: ['/same', mklast('/tail'), '/ordinary']\n",
    )
    .unwrap();
    fs::write(
        root.join("features/parent.rb"),
        "feature 'child'\n\
         env 'EDITOR', 'nested'\n\
         env 'PATH', prepend: [mkfirst('/first'), '/same'], append: ['/ordinary', '/post']\n",
    )
    .unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "feature 'parent'\nenv 'EDITOR', '$HOME \"literal\" # \\ path 中文'\n",
    )
    .unwrap();
    let cache = Cache::at(root.join("cache"));
    let verified = build(&cache, root);
    assert_eq!(verified.manifest.format_version, 2);
    assert_eq!(verified.manifest.required_capabilities, ["env"]);
    let plan = target::plan(&verified, None);
    assert!(plan.errors.is_empty(), "{:?}", plan.errors);
    let file = &plan.resources[0];
    let target::DesiredKind::File {
        content: Some(bytes),
    } = &file.desired.kind
    else {
        panic!("expected published environment file");
    };
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        snapshot,
        json!({
            "version": 1,
            "vars": {"EDITOR": "$HOME \"literal\" # \\ path 中文", "EMPTY": ""},
            "path": {"prepend": ["/first", "/same", "/ordinary", "/tail"], "append": ["/post"]},
        })
    );
    assert_eq!(file.desired.uid, Some(0));
    assert_eq!(file.desired.mode, Some(0o644));
    assert_eq!(file.desired.sources["content"][0].path, "hosts/lab.rb");
}

#[test]
fn rejects_invalid_literals_in_ruby_and_conflicting_forced_values_in_target() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    let host = root.join("hosts/lab.rb");
    let cache = Cache::at(root.join("cache"));
    for (declaration, name) in [
        ("env 'bad-name', 'literal'", "bad-name"),
        (r#"env 'BAD_TEXT', "bad\rvalue""#, "BAD_TEXT"),
        (r#"env 'BAD_TEXT', "bad\nvalue""#, "BAD_TEXT"),
        (r#"env 'BAD_TEXT', "bad\0value""#, "BAD_TEXT"),
        ("env 'PATH', prepend: ['relative/bin']", "PATH"),
        ("env 'PATH', ['/a:/b']", "PATH"),
        ("env 'TOKEN', secret('test.only')", "TOKEN"),
    ] {
        fs::write(&host, declaration).unwrap();
        let error = cache.build(root, "lab").unwrap_err().to_string();
        assert!(
            error.contains(name) && error.contains("hosts/lab.rb:1"),
            "{error}"
        );
    }
    fs::write(
        &host,
        "env 'EDITOR', mkforce('one')\nenv 'EDITOR', mkforce('two')\n",
    )
    .unwrap();
    let plan = target::plan(&build(&cache, root), None);
    assert!(plan.resources.is_empty());
    assert_eq!(plan.errors.len(), 1);
    assert!(plan.errors[0].message.contains("EDITOR"));
    assert_eq!(plan.errors[0].sources.len(), 2);
}

#[test]
fn selects_path_mode_and_rejects_malformed_target_candidates() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "env 'PATH', prepend: ['/fragment']\nenv 'PATH', mkforce(['/replacement'])\n",
    )
    .unwrap();
    let cache = Cache::at(root.join("cache"));
    let mut package = build(&cache, root);
    let plan = target::plan(&package, None);
    assert_eq!(
        plan.environment[0].variables[0].after,
        Some(json!({"replace": ["/replacement"]}))
    );

    // Independently validate manifest data even when it did not come from Ruby.
    package.manifest.declarations[0]
        .attributes
        .insert("prepend".to_owned(), json!(["/unsafe:directory"]));
    let plan = target::plan(&package, None);
    assert_eq!(plan.errors.len(), 1);
    assert!(plan.errors[0].message.contains("PATH"));
    assert_eq!(plan.errors[0].sources[0].path, "hosts/lab.rb");
}
