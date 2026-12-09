use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

use dotm::build::{self, ContentOrigin};

fn put(root: &Path, path: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn import(repo: &Path, source: &Path, options: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dotm"))
        .current_dir(repo)
        .env("XDG_CONFIG_HOME", repo.join(".test-config"))
        .arg("import")
        .arg(source)
        .args(options)
        .output()
        .unwrap()
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn directory_import_keeps_modes_and_link_targets_without_copying_generated_files() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let root = &temp.path().join("origin");
    put(root, "tree/run", [0, 0xff, b'\n']);
    put(root, "tree/generated", b"rendered on origin");
    put(root, "tree/sub/child", b"child");
    fs::set_permissions(root.join("tree/run"), fs::Permissions::from_mode(0o751)).unwrap();
    symlink("run", root.join("tree/alias")).unwrap();
    symlink("sub", root.join("tree/link-dir")).unwrap();
    put(repo, "hosts/lab.rb", "feature 'demo'\n");
    put(
        repo,
        "features/demo.rb",
        format!(
            "file {:?}, content: template('test.erb')\n",
            root.join("tree/generated")
        ),
    );
    put(repo, "features/demo/test.erb", "<%= 6 * 7 %>");
    let options = ["features/demo.rb"];
    let output = success(import(repo, &root.join("tree"), &options));
    assert!(output.contains("test.erb"), "{output}");
    let evaluation = build::evaluate(repo, "lab").unwrap();
    let declarations = evaluation.declarations;
    let entry = |name: &str| {
        declarations
            .iter()
            .find(|entry| entry.arguments[0] == root.join("tree").join(name).to_str().unwrap())
            .unwrap()
    };
    assert_eq!(
        serde_json::to_value(entry("run").content.as_ref().unwrap()).unwrap()["bytes"],
        "AP8K"
    );
    assert_eq!(entry("run").attributes["mode"], 0o751);
    assert_eq!(entry("alias").attributes["to"], "run");
    assert_eq!(entry("link-dir").kind, "symlink");
    assert_eq!(entry("link-dir").attributes["to"], "sub");
    assert!(matches!(
        entry("generated").content.as_ref().unwrap().origin,
        ContentOrigin::Template { .. }
    ));
    assert!(!repo.join("features/demo/tree/generated").exists());
    let imports = repo.join("features/demo.rb");
    let before = fs::read(&imports).unwrap();
    put(root, "tree/run", b"next");
    success(import(repo, &root.join("tree"), &options));
    assert_eq!(fs::read(imports).unwrap(), before);
    assert_eq!(
        fs::read(repo.join("features/demo/tree/run")).unwrap(),
        b"next"
    );
}

#[test]
fn rejects_a_name_collision_and_reuses_the_chosen_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    fs::write(&origin, b"fresh").unwrap();
    put(repo, "hosts/lab.rb", "# handwritten\n");
    put(repo, "hosts/lab/input", "other use");
    let options = ["hosts/lab.rb"];
    let refused = import(repo, &origin, &options);
    assert_eq!(refused.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("hosts/lab/input"));
    assert!(!repo.join("hosts/lab/imports.rb").exists());
    assert_eq!(
        fs::read(repo.join("hosts/lab/input")).unwrap(),
        b"other use"
    );
    success(import(repo, &origin, &["hosts/lab.rb", "--as", "renamed"]));
    assert_eq!(fs::read(repo.join("hosts/lab/renamed")).unwrap(), b"fresh");
    let evaluation = build::evaluate(repo, "lab").unwrap();
    let imported = &evaluation.declarations[0];
    assert_eq!(imported.arguments[0], origin.to_str().unwrap());

    let before = fs::read_to_string(repo.join("hosts/lab.rb")).unwrap();
    assert!(before.starts_with("# handwritten\n"));
    assert!(!before.contains("# dotm:"));
    fs::write(&origin, b"new source").unwrap();
    success(import(repo, &origin, &options));
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(),
        before
    );
    assert_eq!(
        fs::read(repo.join("hosts/lab/renamed")).unwrap(),
        b"new source"
    );
}

#[test]
fn imports_into_the_existing_handwritten_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    fs::write(&origin, b"fresh").unwrap();
    let handwritten = format!("file {:?}, source: './chosen'\n", origin);
    put(repo, "hosts/lab/host.rb", &handwritten);
    put(repo, "hosts/lab/chosen", "old");
    success(import(repo, &origin, &["hosts/lab/host.rb"]));
    assert!(!repo.join("hosts/lab/imports.rb").exists());
    assert_eq!(fs::read(repo.join("hosts/lab/chosen")).unwrap(), b"fresh");
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab/host.rb")).unwrap(),
        handwritten
    );
}

#[test]
fn restores_the_existing_source_when_the_companion_file_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    fs::write(&origin, b"restored").unwrap();
    let handwritten = format!("file {:?}, source: 'chosen'\n", origin);
    put(repo, "hosts/lab/host.rb", &handwritten);
    success(import(repo, &origin, &["hosts/lab/host.rb"]));
    assert_eq!(
        fs::read(repo.join("hosts/lab/chosen")).unwrap(),
        b"restored"
    );
    assert!(!repo.join("hosts/lab/imports.rb").exists());
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab/host.rb")).unwrap(),
        handwritten
    );
}

#[test]
fn skips_an_inherited_sensitive_file_even_when_importing_into_the_host() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("opaque");
    let fixture = b"synthetic target plaintext";
    fs::write(&origin, fixture).unwrap();
    let key = age::pq::Identity::generate().to_public();
    put(
        repo,
        "hosts/lab.rb",
        format!("host_age_key '{key}'\nfeature 'demo'\n"),
    );
    put(
        repo,
        "features/demo.rb",
        format!("file {:?}, content: secret('fixture')\n", origin),
    );
    let output = import(repo, &origin, &["hosts/lab.rb"]);
    let stdout = success(output);
    assert!(stdout.contains("Skipped ") && stdout.contains("features/demo.rb:1"));
    assert!(!stdout.contains(std::str::from_utf8(fixture).unwrap()));
    assert!(!repo.join("hosts/lab/opaque").exists());
    assert!(!repo.join("hosts/lab/imports.rb").exists());
}

#[test]
fn unreferenced_split_updates_ordinary_ruby_and_checks_inactive_branches() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    put(repo, "hosts/lab.rb", "# host\n");
    fs::write(&origin, b"new bytes").unwrap();
    let split = "shared/nested/config.rb";
    success(import(repo, &origin, &[split, "--as", "assets/custom"]));
    assert_eq!(
        fs::read(repo.join("shared/nested/assets/custom")).unwrap(),
        b"new bytes"
    );
    let hand = format!(
        "# note\nfile {:?}, source: 'assets/custom' # keep\n",
        origin
    );
    put(repo, split, &hand);
    fs::write(&origin, b"update").unwrap();
    success(import(repo, &origin, &[split]));
    assert_eq!(fs::read_to_string(repo.join(split)).unwrap(), hand);
    let conditional = format!("{hand}file {:?}, source: 'unused' if false\n", origin);
    put(repo, split, &conditional);
    fs::write(&origin, b"conflicting").unwrap();
    assert_eq!(import(repo, &origin, &[split]).status.code(), Some(4));
    assert_eq!(
        fs::read(repo.join("shared/nested/assets/custom")).unwrap(),
        b"update"
    );
    assert_eq!(fs::read_to_string(repo.join(split)).unwrap(), conditional);
}

#[test]
fn new_standard_entries_use_the_owner_resource_directory() {
    for entry in [
        "hosts/lab.rb",
        "hosts/lab/host.rb",
        "features/lab.rb",
        "features/lab/feature.rb",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let repo = &temp.path().join("repo");
        put(repo, "hosts/base.rb", "# base\n");
        let origin = temp.path().join("input");
        fs::write(&origin, b"new").unwrap();
        success(import(repo, &origin, &[entry]));
        let collection = entry.split('/').next().unwrap();
        assert_eq!(
            fs::read(repo.join(collection).join("lab/input")).unwrap(),
            b"new"
        );
        assert!(
            fs::read_to_string(repo.join(entry))
                .unwrap()
                .contains("source:")
        );
    }
}

#[test]
fn rejects_collisions_with_the_ruby_file_and_symlink_parents() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    put(repo, "hosts/lab.rb", "# host\n");
    let origin = temp.path().join("input");
    fs::write(&origin, b"raw bytes").unwrap();
    symlink(temp.path(), repo.join("linked")).unwrap();
    for options in [
        vec!["shared/input.rb", "--as", "input.rb"],
        vec!["linked/unsafe.rb"],
    ] {
        assert_eq!(import(repo, &origin, &options).status.code(), Some(4));
    }
    assert!(!repo.join("shared/input.rb").exists());
    assert!(!temp.path().join("unsafe.rb").exists());
}

#[test]
fn refuses_local_inputs_overlapping_the_ruby_file_or_its_companions() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    put(repo, "hosts/lab.rb", "# keep\n");
    let dest = "shared/input.rb";
    let source = repo.join(dest);
    put(repo, dest, "# handwritten\n");
    assert_eq!(
        import(repo, &source, &[dest, "--as", "asset"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(fs::read(&source).unwrap(), b"# handwritten\n");
    assert!(!repo.join("shared/asset").exists());

    let source = repo.join("shared/data");
    let handwritten = format!("file {:?}, source: 'data'\n", source);
    put(repo, dest, &handwritten);
    put(repo, "shared/data", "same file");
    assert_eq!(import(repo, &source, &[dest]).status.code(), Some(4));
    assert_eq!(fs::read_to_string(repo.join(dest)).unwrap(), handwritten);
}

#[test]
fn refuses_a_shared_source_before_updating_any_file_in_the_tree() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&tree, "a", "fresh a");
    put(&tree, "b", "fresh b");
    put(repo, "hosts/lab.rb", "# host\n");
    let hand = format!(
        "file {:?}, source: 'a'\nfile {:?}, source: 'b'\nfile '/elsewhere', source: 'old/../b'\n",
        tree.join("a"),
        tree.join("b")
    );
    put(repo, "shared/config.rb", &hand);
    put(repo, "shared/a", "old a");
    put(repo, "shared/b", "old b");
    assert_eq!(
        import(repo, &tree, &["shared/config.rb"]).status.code(),
        Some(4)
    );
    assert_eq!(fs::read(repo.join("shared/a")).unwrap(), b"old a");
    assert_eq!(fs::read(repo.join("shared/b")).unwrap(), b"old b");
    assert_eq!(
        fs::read_to_string(repo.join("shared/config.rb")).unwrap(),
        hand
    );
}

#[test]
fn skips_sensitive_content_in_an_inactive_features_dependencies() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("private");
    put(repo, "hosts/base.rb", "# unrelated host\n");
    put(repo, "features/parent.rb", "feature 'child'\n");
    put(
        repo,
        "features/child.rb",
        format!("file {:?}, content: secret('token')\n", origin),
    );
    fs::write(&origin, b"synthetic private").unwrap();
    let output = success(import(repo, &origin, &["features/parent.rb"]));
    assert!(output.contains("features/child.rb:1"), "{output}");
    assert!(!repo.join("features/parent/private").exists());
    let output = success(import(repo, &origin, &["features/parent/unused.rb"]));
    assert!(output.contains("features/child.rb:1"), "{output}");
    assert!(!repo.join("features/parent/unused.rb").exists());
    assert_eq!(
        fs::read_to_string(repo.join("features/parent.rb")).unwrap(),
        "feature 'child'\n"
    );
}

#[test]
fn ignores_unrelated_ruby_receivers_in_a_split() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    put(repo, "hosts/base.rb", "# host\n");
    put(
        repo,
        "shared/config.rb",
        format!("logger.file({:?}, content: 'log')\n", origin),
    );
    fs::write(&origin, b"new").unwrap();
    success(import(repo, &origin, &["shared/config.rb"]));
    assert_eq!(fs::read(repo.join("shared/input")).unwrap(), b"new");
}

#[test]
fn preserves_end_data_and_refuses_reserved_companions_from_workspace_root() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    put(repo, "hosts/base.rb", "# host\n");
    fs::write(&origin, b"fixture").unwrap();
    put(repo, "shared.rb", "# café\n__END__\ncustom data\n");
    for reserved in [
        "hosts/new.rb",
        "hosts/new/host.rb",
        "features/new.rb",
        "features/new/feature.rb",
        "hosts.rb",
        "hosts/new/secrets/private.age",
    ] {
        assert_eq!(
            import(repo, &origin, &["shared.rb", "--as", reserved])
                .status
                .code(),
            Some(4),
            "{reserved}"
        );
        assert!(!repo.join(reserved).exists());
    }
    success(import(repo, &origin, &["shared.rb"]));
    let text = fs::read_to_string(repo.join("shared.rb")).unwrap();
    assert!(
        text.starts_with("# café\nfile(") && text.ends_with("\n__END__\ncustom data\n"),
        "{text}"
    );
    success(import(repo, &origin, &["shared.rb"]));
    assert_eq!(fs::read_to_string(repo.join("shared.rb")).unwrap(), text);
}

#[test]
fn unicode_paths_round_trip_in_a_ruby_file_with_a_legacy_encoding() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    put(repo, "hosts/lab.rb", b"# coding: ISO-8859-1\n# caf\xe9\n");
    let origin = temp.path().join("测试");
    fs::write(&origin, b"one").unwrap();
    success(import(repo, &origin, &["hosts/lab.rb"]));
    let before = fs::read(repo.join("hosts/lab.rb")).unwrap();
    let evaluation = build::evaluate(repo, "lab").unwrap();
    assert_eq!(
        evaluation.declarations[0].arguments[0],
        origin.to_str().unwrap()
    );
    fs::write(&origin, b"two").unwrap();
    success(import(repo, &origin, &["hosts/lab.rb"]));
    assert_eq!(fs::read(repo.join("hosts/lab/测试")).unwrap(), b"two");
    assert_eq!(fs::read(repo.join("hosts/lab.rb")).unwrap(), before);
}

#[test]
fn keeps_a_companion_that_also_supplies_ruby_declarations() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let origin = temp.path().join("settings");
    fs::write(&origin, "new settings").unwrap();
    let entry = format!(
        "path = 'hosts/lab/shared.rb'\ninstance_eval(File.read(path), path, 1)\nfile {:?}, source: 'shared.rb'\n",
        origin
    );
    put(&repo, "hosts/lab.rb", &entry);
    put(&repo, "hosts/lab/shared.rb", "packages 'example'\n");
    let result = import(&repo, &origin, &["hosts/lab.rb"]);
    assert_eq!(result.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&result.stderr).contains("shared.rb"));
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab/shared.rb")).unwrap(),
        "packages 'example'\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(),
        entry
    );
}
