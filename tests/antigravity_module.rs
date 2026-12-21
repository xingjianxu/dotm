use std::fs;

use dotm::build::evaluate;
use serde_json::json;

#[test]
fn declares_only_the_aur_package_once_per_host() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::write(
        root.path().join("hosts/lab.rb"),
        "default_user 'alice'\n\
         use_module 'ai/antigravity'\n\
         for_user('bob') { use_module 'ai/antigravity' }\n",
    )
    .unwrap();

    let evaluated = evaluate(root.path(), "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    let packages: Vec<_> = evaluated
        .declarations
        .iter()
        .filter(|declaration| declaration.kind == "aur_packages")
        .collect();
    let [declaration] = packages.as_slice() else {
        panic!("expected exactly one host package declaration");
    };
    assert_eq!(declaration.arguments, [json!("antigravity-cli")]);
    assert_eq!(declaration.target_user, None);
    assert!(declaration.source.builtin);
}

#[test]
fn host_can_skip_the_package_requested_by_features() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::create_dir(root.path().join("features")).unwrap();
    for feature in ["development", "review"] {
        fs::write(
            root.path().join(format!("features/{feature}.rb")),
            "use_module 'ai/antigravity', package: 'antigravity-cli'\n",
        )
        .unwrap();
    }
    fs::write(
        root.path().join("hosts/lab.rb"),
        "use_feature 'development'\n\
         use_feature 'review'\n\
         use_module 'ai/antigravity', package: nil\n",
    )
    .unwrap();

    let evaluated = evaluate(root.path(), "lab").unwrap();
    assert!(evaluated.declarations.is_empty());
    assert!(evaluated.inputs.reusable);
}

#[test]
fn rejects_package_names_outside_the_allowlist() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::write(
        root.path().join("hosts/lab.rb"),
        "use_module 'ai/antigravity', package: 'antigravity'\n",
    )
    .unwrap();

    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains("package") && error.contains("antigravity-cli"),
        "{error}"
    );
}

#[test]
fn rejects_old_module_name() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::write(
        root.path().join("hosts/lab.rb"),
        "use_module 'dev/antigravity'",
    )
    .unwrap();
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains("no built-in module \"dev/antigravity\""),
        "{error}"
    );
}
