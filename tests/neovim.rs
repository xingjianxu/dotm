use dotm::build::{Evaluation, evaluate};
use serde_json::json;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const VI: &str = "/usr/local/bin/vi";
const VIM: &str = "/usr/local/bin/vim";

fn put(root: &Path, path: &str, body: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn host(root: &Path, body: &str) {
    put(root, "hosts/lab.rb", body);
}

fn assert_resources(build: Evaluation, packages: &[&str], aliases: &[&str]) {
    assert!(build.inputs.reusable);
    let declarations = build.declarations;
    assert!(
        declarations
            .iter()
            .all(|item| item.module_origin.is_some() && item.target_user.is_none())
    );

    let mut actual_packages = Vec::new();
    let mut actual_aliases = Vec::new();
    for item in &declarations {
        match item.kind.as_str() {
            "packages" => {
                actual_packages.extend(item.arguments.iter().map(|name| name.as_str().unwrap()));
            }
            "symlink" => {
                let [path] = item.arguments.as_slice() else {
                    panic!("expected one symlink path, got {:?}", item.arguments);
                };
                actual_aliases.push(path.as_str().unwrap());
                assert_eq!(item.attributes["to"], "/usr/bin/nvim");
                assert_eq!(item.attributes["owner"], "root");
                assert_eq!(item.attributes["group"], "root");
                assert!(
                    item.attributes["validate"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("%s"))
                );
            }
            kind => panic!("unexpected Neovim resource kind {kind}"),
        }
    }
    actual_aliases.sort_unstable();
    assert_eq!(actual_packages, packages);
    assert_eq!(actual_aliases, aliases);
}

#[test]
fn defaults_install_neovim_and_both_system_aliases() {
    let root = TempDir::new().unwrap();
    host(root.path(), "use_module 'editor/neovim'");
    assert_resources(
        evaluate(root.path(), "lab").unwrap(),
        &["neovim"],
        &[VI, VIM],
    );
}

#[test]
fn package_and_alias_switches_are_independent() {
    let root = TempDir::new().unwrap();
    for (options, packages, aliases) in [
        ("vi_alias: false", &["neovim"][..], &[VIM][..]),
        ("vim_alias: false", &["neovim"][..], &[VI][..]),
        (
            "vi_alias: false, vim_alias: false",
            &["neovim"][..],
            &[][..],
        ),
        ("package: nil, extra_config: nil", &[][..], &[VI, VIM][..]),
        (
            "package: nil, vi_alias: false, vim_alias: false",
            &[][..],
            &[][..],
        ),
    ] {
        host(
            root.path(),
            &format!("use_module 'editor/neovim', {options}"),
        );
        assert_resources(evaluate(root.path(), "lab").unwrap(), packages, aliases);
    }
}

#[test]
fn a_host_resolves_feature_conflicts_for_one_system_instance() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/a.rb",
        "for_user('alice') { use_module 'editor/neovim', vi_alias: false }",
    );
    put(
        root.path(),
        "features/b.rb",
        "for_user('bob') { use_module 'editor/neovim', vi_alias: true }",
    );
    let features = "use_feature 'a'\nuse_feature 'b'";
    host(root.path(), features);
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(error.contains("vi_alias"), "{error}");

    host(
        root.path(),
        &format!("{features}\nuse_module 'editor/neovim', vi_alias: false"),
    );
    assert_resources(evaluate(root.path(), "lab").unwrap(), &["neovim"], &[VIM]);
}

#[test]
fn rejects_unsupported_package_names_and_option_values() {
    let root = TempDir::new().unwrap();
    for option in [
        "package: 'vim'",
        "package: :neovim",
        "vi_alias: nil",
        "vi_alias: 'yes'",
        "vim_alias: 1",
        "vim_alias: :true",
        "extra_config: ''",
        "extra_config: []",
        "extra_config: {}",
    ] {
        host(
            root.path(),
            &format!("use_module 'editor/neovim', {option}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            error.contains(option.split_once(':').unwrap().0),
            "{option}: {error}"
        );
    }
}
