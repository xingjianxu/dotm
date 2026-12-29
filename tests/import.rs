#[path = "support/workspace.rs"]
mod test_workspace;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

use dotm::build::{self, ContentOrigin};
use serde_json::{Value, json};

#[path = "support/age_fixture.rs"]
mod age_fixture;

use test_workspace::put;

// Tests which compare generated Ruby exactly require the recursive defaults.
// Change only new files and directories inside the temporary source tree.
fn put_standard(root: &Path, path: &str, contents: impl AsRef<[u8]>) {
    let file = root.join(path);
    let dirs: Vec<_> = file
        .parent()
        .unwrap()
        .ancestors()
        .take_while(|p| p.starts_with(root) && !p.exists())
        .collect();
    put(root, path, contents);
    for dir in dirs {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
}

fn import(repo: &Path, source: &Path, options: &[&str]) -> Output {
    test_workspace::dotm(repo)
        .env("XDG_CONFIG_HOME", repo.join(".test-config"))
        .arg("import")
        .arg(source)
        .args(options)
        .output()
        .unwrap()
}

fn local_host() -> String {
    let machine =
        dotm::config::load_machine(Path::new(dotm::config::ConfigPaths::MACHINE)).unwrap();
    dotm::config::effective_host(&machine, &dotm::state::StatePaths::default())
        .unwrap()
        .name
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn clone_committed(repo: &Path, checkout: &Path) {
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "tree",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(repo)
                .status()
                .unwrap()
                .success()
        );
    }
    assert!(
        Command::new("git")
            .args(["clone", "-q"])
            .arg(repo)
            .arg(checkout)
            .status()
            .unwrap()
            .success()
    );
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
    put(repo, "hosts/lab.rb", "use_feature 'demo'\n");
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
    assert!(
        declarations
            .iter()
            .any(
                |declaration| declaration.arguments[0] == root.join("tree/run").to_str().unwrap()
                    && declaration.attributes["mode"] == 0o751
            )
    );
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
    put(repo, "keys/dotm.pub", format!("{key}\n"));
    put(repo, "hosts/lab.rb", "use_feature 'demo'\n");
    put(
        repo,
        "features/demo.rb",
        format!(
            "file {:?}, content: secret('@/secrets/fixture.age')\n",
            origin
        ),
    );
    let output = import(repo, &origin, &["hosts/lab.rb"]);
    let stdout = success(output);
    assert!(stdout.contains("已跳过 ") && stdout.contains("features/demo.rb:1"));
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
    put(repo, "features/parent.rb", "use_feature 'child'\n");
    put(
        repo,
        "features/child.rb",
        format!(
            "file {:?}, content: secret('@/secrets/token.age')\n",
            origin
        ),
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
        "use_feature 'child'\n"
    );
}

#[test]
fn import_detects_a_ppp_word_reference_in_an_inactive_feature() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let peer = temp.path().join("peer");
    let other = temp.path().join("other");
    let marker = "local-plaintext-ppp-test";
    fs::write(&other, marker).unwrap();
    let key = age::pq::Identity::generate().to_public();
    put(&repo, "keys/dotm.pub", format!("{key}\n"));
    put(&repo, "hosts/base.rb", "# unrelated host\n");
    let declaration = format!(
        "file {peer:?}, content: concat('password ', secret('@/secrets/ppp.pass.age', format: :ppp_word))\n"
    );
    put(&repo, "features/pppoe.rb", &declaration);

    let output = import(
        &repo,
        &other,
        &["features/pppoe.rb", "--secret", "secrets/ppp.pass.age"],
    );
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let diagnostic = String::from_utf8(output.stderr).unwrap();
    assert!(diagnostic.contains("features/pppoe.rb:1"), "{diagnostic}");
    assert!(
        diagnostic.contains("secret import conflicts with an existing declaration"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains(marker), "{diagnostic}");
    assert!(!repo.join("secrets/ppp.pass.age").exists());
    assert_eq!(
        fs::read_to_string(repo.join("features/pppoe.rb")).unwrap(),
        declaration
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
        "keys/dotm.pub",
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
fn ordinary_import_preserves_ciphertext_outside_the_secrets_directory() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("config");
    let ciphertext = "shared/credentials/token.age";
    put(repo, "hosts/base.rb", "# host\n");
    put(repo, "shared.rb", "# shared\n");
    fs::write(&origin, b"new plain resource").unwrap();
    age_fixture::workspace_identity(repo, &temp.path().join("identity"));
    let encrypted = age_fixture::seal_path(repo, ciphertext, b"original token");

    let result = import(repo, &origin, &["shared.rb", "--as", ciphertext]);
    assert_eq!(result.status.code(), Some(4), "{result:?}");
    assert_eq!(fs::read(repo.join(ciphertext)).unwrap(), encrypted);
    assert_eq!(
        fs::read_to_string(repo.join("shared.rb")).unwrap(),
        "# shared\n"
    );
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

#[test]
fn a_tree_uses_one_editable_declaration_and_survives_a_git_clone() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let origin = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "# hand\n");
    put_standard(&origin, "bin/tool", "run");
    put_standard(&origin, "private", "private");
    fs::create_dir(origin.join("empty")).unwrap();
    fs::set_permissions(origin.join("bin/tool"), fs::Permissions::from_mode(0o751)).unwrap();
    fs::set_permissions(origin.join("private"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(origin.join("empty"), fs::Permissions::from_mode(0o700)).unwrap();
    symlink("bin/tool", origin.join("current")).unwrap();
    success(import(
        &repo,
        &origin,
        &["hosts/lab.rb", "--as", "assets/v1"],
    ));
    let ruby = fs::read_to_string(repo.join("hosts/lab.rb")).unwrap();
    assert!(ruby.contains("directory(") && !ruby.contains("metadata:"));
    assert!(!repo.join("hosts/lab/assets/v1.dotm-tree.json").exists());
    assert_eq!(
        fs::read_link(repo.join("hosts/lab/assets/v1/current")).unwrap(),
        Path::new("bin/tool")
    );
    let checkout = temp.path().join("clone");
    clone_committed(&repo, &checkout);
    assert!(checkout.join("hosts/lab/assets/v1/empty/.keep").is_file());
    let built = build::evaluate(&checkout, "lab").unwrap();
    let mode = |name: &str| {
        built
            .declarations
            .iter()
            .rev()
            .find(|d| d.arguments[0] == origin.join(name).to_str().unwrap())
            .unwrap()
            .attributes["mode"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(
        (mode("bin/tool"), mode("private"), mode("empty")),
        (0o751, 0o600, 0o700)
    );
    fs::set_permissions(origin.join("bin/tool"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(origin.join("bin/tool"), "updated").unwrap();
    fs::remove_file(origin.join("private")).unwrap();
    fs::remove_file(origin.join("current")).unwrap();
    symlink("missing", origin.join("current")).unwrap();
    put_standard(&origin, "added", "v2");
    let stdout = success(import(&checkout, &origin, &["hosts/lab.rb"]));
    assert!(stdout.contains("private"), "{stdout}");
    assert!(
        stdout.contains("0751") && stdout.contains("0755"),
        "{stdout}"
    );
    assert_eq!(
        fs::read(checkout.join("hosts/lab/assets/v1/bin/tool")).unwrap(),
        b"updated"
    );
    assert_eq!(
        ruby,
        fs::read_to_string(checkout.join("hosts/lab.rb")).unwrap()
    );
    assert_eq!(
        fs::read(checkout.join("hosts/lab/assets/v1/private")).unwrap(),
        b"private"
    );
    assert_eq!(
        fs::read_link(checkout.join("hosts/lab/assets/v1/current")).unwrap(),
        Path::new("missing")
    );
    put_standard(&origin, "added", "v3");
    success(import(&checkout, &origin.join("added"), &["hosts/lab.rb"]));
    assert_eq!(
        fs::read(checkout.join("hosts/lab/assets/v1/added")).unwrap(),
        b"v3"
    );
    assert_eq!(
        ruby,
        fs::read_to_string(checkout.join("hosts/lab.rb")).unwrap()
    );
}

#[test]
fn tree_conflicts_leave_existing_resources_and_ruby_intact() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&tree, "a", "fresh");
    let hand = format!("file {:?}, source: 'custom'\n", tree.join("a"));
    put(&repo, "hosts/lab.rb", &hand);
    put(&repo, "hosts/lab/custom", "old");
    for collision in ["tree", "tree.dotm-tree.json"] {
        let other = repo.join("hosts/lab").join(collision);
        fs::create_dir(&other).unwrap();
        let dry_run = import(&repo, &tree, &["hosts/lab.rb", "--dry-run", "--json"]);
        let report = import_report(&dry_run, 4);
        assert_eq!(report["dry_run"], true);
        assert_eq!(report["written_files"], json!([]));
        assert!(report["declaration"].is_null());
        assert_eq!(fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(), hand);
        assert_eq!(fs::read(repo.join("hosts/lab/custom")).unwrap(), b"old");

        let result = import(&repo, &tree, &["hosts/lab.rb"]);
        assert_eq!(
            result.status.code(),
            Some(4),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(), hand);
        assert_eq!(fs::read(repo.join("hosts/lab/custom")).unwrap(), b"old");
        fs::remove_dir(other).unwrap();
    }
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert_eq!(fs::read(repo.join("hosts/lab/custom")).unwrap(), b"fresh");
    assert!(!repo.join("hosts/lab/tree/a").exists());
    let built = build::evaluate(&repo, "lab").unwrap();
    assert_eq!(
        built
            .declarations
            .iter()
            .filter(|d| d.arguments[0] == tree.join("a").to_str().unwrap())
            .count(),
        1
    );
}

#[test]
fn a_legacy_import_keeps_its_handwritten_declarations_and_companions() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    let ruby = format!(
        "directory {:?}, mode: 0o710\nfile {:?}, source: 'tree/old'\n",
        tree,
        tree.join("old")
    );
    put(&repo, "hosts/lab.rb", &ruby);
    put(&repo, "hosts/lab/tree/old", "old");
    put_standard(&tree, "old", "new");
    put_standard(&tree, "extra", "added");
    put(&repo, "hosts/lab/tree/unclaimed", "workspace");
    assert_eq!(
        import(&repo, &tree, &["hosts/lab.rb"]).status.code(),
        Some(4)
    );
    assert_eq!(fs::read(repo.join("hosts/lab/tree/old")).unwrap(), b"old");
    fs::remove_file(repo.join("hosts/lab/tree/unclaimed")).unwrap();
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert_eq!(fs::read(repo.join("hosts/lab/tree/old")).unwrap(), b"new");
    let declarations = fs::read_to_string(repo.join("hosts/lab.rb")).unwrap();
    assert!(declarations.starts_with(&ruby));
    assert_eq!(declarations.lines().count(), 3);
    let built = build::evaluate(&repo, "lab").unwrap();
    assert_eq!(built.declarations.len(), 5);
    assert_eq!(built.declarations[0].attributes["mode"], 0o710);
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(),
        declarations
    );
}

#[test]
fn tree_import_locates_inherited_static_and_sensitive_items() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "use_feature 'other'\n");
    let feature = format!(
        "file {:?}, source: 'owned'\nfile {:?}, content: secret('@/secrets/token.age')\n",
        tree.join("a"),
        tree.join("s")
    );
    put(&repo, "features/other.rb", &feature);
    put(&repo, "features/other/owned", "old");
    put(&tree, "a", "new");
    put(&tree, "s", "private");
    put(&tree, "b", "extra");
    let output = success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert!(output.contains("features/other.rb:2"));
    assert_eq!(fs::read(repo.join("features/other/owned")).unwrap(), b"new");
    assert!(!repo.join("hosts/lab/tree/s").exists());
    assert!(!repo.join("hosts/lab/tree/a").exists());
    assert_eq!(
        fs::read_to_string(repo.join("features/other.rb")).unwrap(),
        feature
    );
}

#[test]
fn refuses_to_write_companions_in_another_recursive_declarations_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&tree, "new", "source");
    put(
        &repo,
        "hosts/lab/other.rb",
        "directory '/another', source: 'assets'\n",
    );
    fs::create_dir_all(repo.join("hosts/lab/assets")).unwrap();
    put(
        &repo,
        "hosts/lab.rb",
        "instance_eval(File.read('hosts/lab/other.rb'), 'hosts/lab/other.rb', 1)\n",
    );
    let result = import(&repo, &tree, &["hosts/lab/new.rb", "--as", "assets/inner"]);
    assert_eq!(
        result.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!repo.join("hosts/lab/assets/inner").exists());
    assert!(!repo.join("hosts/lab/new.rb").exists());
}

#[test]
fn reimport_preserves_changes_in_the_literal_link_text() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("links");
    put(&repo, "hosts/lab.rb", "");
    put(&tree, "file", "data");
    symlink("file", tree.join("current")).unwrap();
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    fs::remove_file(tree.join("current")).unwrap();
    symlink("file/", tree.join("current")).unwrap();
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    let link = fs::read_link(repo.join("hosts/lab/links/current")).unwrap();
    assert_eq!(link.as_os_str(), std::ffi::OsStr::new("file/"));
}

#[test]
fn importing_one_child_refuses_an_unresolved_recursive_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "# host\n");
    put(&tree, "leaf", "data");
    let ruby = format!("directory {:?}, source: choose_directory\n", tree);
    put(&repo, "split/settings.rb", &ruby);
    let result = import(&repo, &tree.join("leaf"), &["split/settings.rb"]);
    assert_eq!(result.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&result.stderr).contains("split/settings.rb:1"));
    assert_eq!(
        fs::read_to_string(repo.join("split/settings.rb")).unwrap(),
        ruby
    );
    assert!(!repo.join("split/leaf").exists());
}

#[test]
fn a_source_hosts_static_declaration_does_not_take_ownership_from_the_destination() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    let source_host = local_host();
    let dest_host = format!("{source_host}-destination");
    let dest = format!("hosts/{dest_host}.rb");
    let source_file = format!("hosts/{source_host}.rb");
    let other = format!("hosts/{source_host}/source-only");
    put(
        &repo,
        &source_file,
        format!(
            "file {:?}, source: 'source-only'\nfile {:?}, content: secret('@/secrets/private.age')\n",
            tree.join("a"),
            tree.join("s")
        ),
    );
    put(&repo, &other, "owned by source host");
    put(&repo, &dest, "# destination\n");
    put(&tree, "a", "from origin");
    put(&tree, "s", "private contents");
    success(import(&repo, &tree, &[&dest]));
    assert_eq!(
        fs::read(repo.join(&other)).unwrap(),
        b"owned by source host"
    );
    assert_eq!(
        fs::read(repo.join(format!("hosts/{dest_host}/tree/a"))).unwrap(),
        b"from origin"
    );
    assert!(!repo.join(format!("hosts/{dest_host}/tree/s")).exists());
}

#[test]
fn partial_import_records_source_modes_of_new_ancestors_after_a_clone() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let checkout = temp.path().join("clone");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "");
    fs::create_dir(&tree).unwrap();
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    fs::create_dir_all(tree.join("one/new/empty")).unwrap();
    put(&tree, "two/new/file", "contents");
    fs::set_permissions(tree.join("one"), fs::Permissions::from_mode(0o710)).unwrap();
    fs::set_permissions(tree.join("two/new"), fs::Permissions::from_mode(0o701)).unwrap();
    for child in ["one/new/empty", "two/new/file"] {
        success(import(&repo, &tree.join(child), &["hosts/lab.rb"]));
    }
    clone_committed(&repo, &checkout);
    let built = build::evaluate(&checkout, "lab").unwrap();
    for (name, mode) in [("one", 0o710), ("two/new", 0o701)] {
        let decl = built
            .declarations
            .iter()
            .find(|d| {
                d.arguments[0] == tree.join(name).to_str().unwrap() && d.attributes["mode"].is_u64()
            })
            .unwrap();
        assert_eq!(decl.attributes["mode"], mode, "{name}");
    }
}

#[test]
fn a_different_destination_file_reports_the_tree_which_already_owns_the_child() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "");
    put(&tree, "a", "before");
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    put(&tree, "a", "changed");
    for source in [&tree.join("a"), &tree] {
        let result = import(&repo, source, &["hosts/lab/incoming.rb", "--as", "other"]);
        assert_eq!(result.status.code(), Some(4));
        assert!(String::from_utf8_lossy(&result.stderr).contains("hosts/lab.rb:1"));
        assert!(!repo.join("hosts/lab/incoming.rb").exists());
        assert_eq!(fs::read(repo.join("hosts/lab/tree/a")).unwrap(), b"before");
    }
}

#[test]
fn reimport_combines_manual_ownership_with_the_generated_mode() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    let private = tree.join("private");
    put(&tree, "private", "first");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
    put(
        &repo,
        "hosts/lab.rb",
        format!("file {private:?}, owner: 0\n"),
    );
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    let ruby = fs::read_to_string(repo.join("hosts/lab.rb")).unwrap();
    assert!(ruby.contains("mode: 0o600"));
    fs::write(&private, "second").unwrap();
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert_eq!(fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(), ruby);
    assert_eq!(
        fs::read(repo.join("hosts/lab/tree/private")).unwrap(),
        b"second"
    );
}

#[test]
fn an_imported_keep_can_become_an_empty_marker() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "");
    put(&tree, "sub/.keep", "regular payload");
    fs::set_permissions(tree.join("sub/.keep"), fs::Permissions::from_mode(0o644)).unwrap();
    put(&tree, "sub/ordinary", "sibling");
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    fs::write(tree.join("sub/.keep"), "").unwrap();
    let stdout = success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert!(!stdout.contains("missing from import source"), "{stdout}");
    assert_eq!(
        fs::read(repo.join("hosts/lab/tree/sub/.keep")).unwrap(),
        b""
    );
    let built = build::evaluate(&repo, "lab").unwrap();
    assert!(
        built
            .declarations
            .iter()
            .all(|d| d.arguments[0] != tree.join("sub/.keep").to_str().unwrap())
    );
    fs::remove_file(tree.join("sub/.keep")).unwrap();
    symlink("ordinary", tree.join("sub/.keep")).unwrap();
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert_eq!(
        fs::read_link(repo.join("hosts/lab/tree/sub/.keep")).unwrap(),
        Path::new("ordinary")
    );
}

#[test]
fn reimport_rejects_a_retained_copy_that_conflicts_with_a_new_content_declaration() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "");
    put(&tree, "private", "before");
    put(&tree, "ordinary", "retained on failure");
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    let entry = repo.join("hosts/lab.rb");
    let ruby = format!(
        "{}file {:?}, content: 'from Ruby'\n",
        fs::read_to_string(&entry).unwrap(),
        tree.join("private")
    );
    fs::write(&entry, &ruby).unwrap();
    fs::remove_file(tree.join("private")).unwrap();
    put(&tree, "ordinary", "changed");
    let result = import(&repo, &tree, &["hosts/lab.rb"]);
    assert_eq!(result.status.code(), Some(4));
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(
        message.contains("private") && message.contains("hosts/lab.rb:"),
        "{message}"
    );
    assert_eq!(fs::read_to_string(&entry).unwrap(), ruby);
    assert_eq!(
        fs::read(repo.join("hosts/lab/tree/ordinary")).unwrap(),
        b"retained on failure"
    );
}

#[test]
fn import_reserves_the_migration_path_of_an_active_recursive_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let origin = temp.path().join("origin");
    let ruby = "directory '/target', source: 'tree'\n";
    put(&repo, "hosts/lab.rb", ruby);
    put(&repo, "hosts/lab/tree/data", "working source");
    put(&origin, "tree.dotm-tree.json", "{}");
    let result = import(
        &repo,
        &origin.join("tree.dotm-tree.json"),
        &["hosts/lab.rb"],
    );
    assert_eq!(result.status.code(), Some(4));
    assert!(!repo.join("hosts/lab/tree.dotm-tree.json").exists());
    assert_eq!(fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(), ruby);
    build::evaluate(&repo, "lab").unwrap();
}

#[test]
fn reimport_reports_a_missing_path_with_an_independent_static_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    let private = tree.join("private");
    put(
        &repo,
        "hosts/lab.rb",
        format!("file {private:?}, source: 'outside'\n"),
    );
    put(&repo, "hosts/lab/outside", "before");
    put(&tree, "private", "imported");
    put(&tree, "ordinary", "ordinary");
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    fs::remove_file(&private).unwrap();
    let stdout = success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert!(
        stdout.contains(&format!("已保留 {}: 导入源中缺失", private.display())),
        "{stdout}"
    );
    assert_eq!(
        fs::read(repo.join("hosts/lab/outside")).unwrap(),
        b"imported"
    );
}

#[test]
fn reimport_reports_evaluated_ruby_permissions_only_when_different() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    let private = tree.join("private");
    put(
        &repo,
        "hosts/lab.rb",
        format!("p = 0o640\ndirectory {tree:?}, source: 'tree', file_mode: p\n"),
    );
    put(&tree, "private", "first");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o640)).unwrap();
    let stdout = success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert!(!stdout.contains("权限:"), "{stdout}");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
    let stdout = success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert!(stdout.contains("Ruby 0640, 源文件 0600"), "{stdout}");
}

#[test]
fn module_import_uses_standard_companion_directory() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    put(
        repo,
        "hosts/lab.rb",
        "use_module '@/team/flat'\nuse_module '@/team/nested'",
    );
    put(
        repo,
        "modules/team/flat.rb",
        "param :example, default: true",
    );
    put(
        repo,
        "modules/team/nested/module.rb",
        "param :example, default: true",
    );
    let src = temp.path().join("script.rb");
    fs::write(&src, "new settings").unwrap();
    for (name, entry) in [
        ("team/flat", "modules/team/flat.rb"),
        ("team/nested", "modules/team/nested/module.rb"),
    ] {
        success(import(repo, &src, &[entry]));
        let companion = repo.join(format!("modules/{name}/script.rb"));
        assert_eq!(fs::read_to_string(&companion).unwrap(), "new settings");
        fs::write(&src, "updated settings").unwrap();
        success(import(repo, &src, &[entry]));
        assert_eq!(fs::read_to_string(&companion).unwrap(), "updated settings");
        fs::write(&src, "new settings").unwrap();
    }
    assert_eq!(build::evaluate(repo, "lab").unwrap().declarations.len(), 2);
}

#[test]
fn rejects_import_over_recursive_tree_owned_by_module_dependency() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("source");
    put(&tree, "leaf", "live");
    let host = local_host();
    put(&repo, &format!("hosts/{host}.rb"), "use_feature 'scene'");
    put(&repo, "features/scene.rb", "use_module '@/outer'");
    put(&repo, "modules/outer.rb", "use_module '@/inner'");
    put(&repo, "modules/inner.rb", "use_module '@/leaf'");
    put(
        &repo,
        "modules/leaf.rb",
        format!("directory {tree:?}, source: 'files'"),
    );
    put(&repo, "modules/leaf/files/leaf", "deployed");
    for entry in ["modules/outer.rb", "features/scene.rb"] {
        let result = import(&repo, &tree.join("leaf"), &[entry]);
        assert_eq!(result.status.code(), Some(4), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("modules/leaf.rb:1"));
    }
}

#[test]
fn directory_excludes_are_saved_and_scoped_to_the_imported_subtree() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put_standard(&tree, "lua/nested/local.tmp", "old");
    put_standard(&tree, "lua/plugin.lua", "plugin");
    put_standard(&tree, "other/local.tmp", "other");
    put_standard(&tree, "nested/.git/config", "ignore");
    put_standard(&tree, "empty/ignored.swp", "ignore");
    symlink("other", tree.join("ignore.swp")).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(tree.join("pipe.swp"))
            .status()
            .unwrap()
            .success()
    );
    put(&repo, "hosts/lab.rb", "# preserved\n");
    let args = ["hosts/lab.rb", "--exclude", ".git", "--exclude", "*.swp"];
    success(import(&repo, &tree, &args));
    let companions = repo.join("hosts/lab/tree");
    assert!(!companions.join("nested/.git").exists());
    assert!(companions.join("empty/.keep").is_file());
    assert!(!companions.join("ignore.swp").is_symlink());

    let args = ["hosts/lab.rb", "--exclude", "*.tmp", "--exclude", "*.tmp"];
    put_standard(&tree, "lua/nested/local.tmp", "new");
    success(import(&repo, &tree.join("lua"), &args));
    let ruby = fs::read_to_string(repo.join("hosts/lab.rb")).unwrap();
    assert!(ruby.starts_with("# preserved\n"));
    assert_eq!(ruby.matches("lua/**/*.tmp").count(), 1);
    assert_eq!(
        fs::read_to_string(companions.join("lua/nested/local.tmp")).unwrap(),
        "old"
    );
    assert!(
        success(import(
            &repo,
            &tree.join("lua/nested/local.tmp"),
            &["hosts/lab.rb"]
        ))
        .contains("已跳过")
    );
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    let evaluation = build::evaluate(&repo, "lab").unwrap();
    let includes = |path| {
        evaluation
            .declarations
            .iter()
            .any(|d| d.arguments[0] == tree.join(path).to_str().unwrap())
    };
    assert!(!includes("lua/nested/local.tmp"));
    assert!(includes("other/local.tmp"));
    assert!(includes("lua/plugin.lua"));
}

#[test]
fn import_excludes_preserve_comments_and_refuse_to_rewrite_dynamic_rules() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put_standard(&tree, "cache/new.tmp", "temporary");
    put_standard(&tree, "keep", "configured");
    let definition = format!(
        "directory({tree:?}, source: 'tree', exclude: [\n  'cache/**', # preserve comment\n]) # preserve end\n",
    );
    put(&repo, "hosts/lab.rb", &definition);
    success(import(&repo, &tree, &["hosts/lab.rb", "--exclude", "keep"]));
    let ruby = fs::read_to_string(repo.join("hosts/lab.rb")).unwrap();
    assert!(ruby.contains("'cache/**', \"keep\", # preserve comment"));
    assert!(ruby.ends_with("]) # preserve end\n"));
    assert!(!repo.join("hosts/lab/tree/keep").exists());

    for (source, args) in [
        (
            tree.join("keep"),
            vec!["hosts/lab.rb", "--exclude", "*.tmp"],
        ),
        (tree.clone(), vec!["hosts/lab.rb", "--exclude", "../bad"]),
        (
            tree.join("keep"),
            vec![
                "hosts/lab.rb",
                "--secret",
                "secrets/item.age",
                "--exclude",
                "*.tmp",
            ],
        ),
    ] {
        assert_eq!(import(&repo, &source, &args).status.code(), Some(2));
        assert_eq!(fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(), ruby);
    }

    let dynamic =
        format!("directory {tree:?}, source: 'tree', exclude: ['cache/**'].map(&:to_s)\n");
    put(&repo, "hosts/lab.rb", &dynamic);
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    assert!(!repo.join("hosts/lab/tree/cache/new.tmp").exists());
    success(import(
        &repo,
        &tree,
        &["hosts/lab.rb", "--exclude", "cache/**"],
    ));
    let file = import(
        &repo,
        &tree.join("keep"),
        &["hosts/lab.rb", "--exclude", "keep"],
    );
    assert_eq!(file.status.code(), Some(2));
    let result = import(&repo, &tree, &["hosts/lab.rb", "--exclude", "keep"]);
    assert_eq!(result.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&result.stderr).contains("hosts/lab.rb:1"));
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(),
        dynamic
    );
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab/tree/keep")).unwrap(),
        "configured"
    );
}

#[test]
fn import_leaves_ruby_unchanged_if_exclude_edit_cannot_be_verified() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&tree, "new", "new content");
    let ruby = format!("directory {tree:?}, source: 'tree', exclude: 'skip' 'me'\n");
    put(&repo, "hosts/lab.rb", &ruby);
    let failed = import(&repo, &tree, &["hosts/lab.rb", "--exclude", "extra"]);
    assert_eq!(failed.status.code(), Some(4), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("hosts/lab.rb:1"));
    assert_eq!(fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(), ruby);
    assert!(!repo.join("hosts/lab/tree").exists());
}

#[test]
fn import_appends_to_excludes_in_a_legacy_ruby_source_encoding() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put_standard(&tree, "café", "ignored");
    put_standard(&tree, "extra", "ignored");
    put_standard(&tree, "keep", "copied");
    let mut ruby =
        format!("# encoding: ISO-8859-1\ndirectory {tree:?}, source: 'tree', exclude: 'caf")
            .into_bytes();
    ruby.extend_from_slice(b"\xe9'\n");
    put(&repo, "hosts/lab.rb", &ruby);
    success(import(
        &repo,
        &tree,
        &["hosts/lab.rb", "--exclude", "extra"],
    ));
    let updated = fs::read(repo.join("hosts/lab.rb")).unwrap();
    assert!(updated.ends_with(b"exclude: ['caf\xe9', \"extra\"]\n"));
    assert!(!repo.join("hosts/lab/tree/café").exists());
    assert!(!repo.join("hosts/lab/tree/extra").exists());
    assert!(repo.join("hosts/lab/tree/keep").is_file());
}

#[test]
fn import_inspects_for_system_and_new_priority_and_secret_syntax() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let source = temp.path().join("etc-app.conf");
    fs::write(&source, "updated\n").unwrap();
    put(
        &repo,
        "hosts/lab.rb",
        format!(
            "default_user 'alice'\nfor_system do\n  file {source:?}, source: 'app.conf', mode: force(0o600)\nend\n"
        ),
    );
    put(&repo, "hosts/lab/app.conf", "original\n");

    success(import(&repo, &source, &["hosts/lab.rb"]));
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab/app.conf")).unwrap(),
        "updated\n"
    );
    // Re-importing updated the existing companion file without duplicating the Ruby declaration.
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb"))
            .unwrap()
            .matches("source: 'app.conf'")
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb"))
            .unwrap()
            .matches("file(")
            .count(),
        0
    );
}

#[test]
fn import_inspects_inactive_features_in_the_local_hosts_dsl() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let source = temp.path().join("real.conf");
    let host = format!("hosts/{}/host.rb", local_host());
    let entry = "features/site.rb";
    let companion = "features/site/app.conf";
    let feature = format!(
        "scope :system\nweb {{ site('app.example.org') {{ reverse_proxy '127.0.0.1:3000' }} }}\nfile {source:?}, source: 'app.conf'\n"
    );
    fs::write(&source, "new\n").unwrap();
    put(&repo, entry, &feature);
    put(&repo, companion, "old\n");
    put(&repo, "hosts/unrelated.rb", "dsl 2\n");
    for marker in [None, Some("# legacy\n")] {
        if let Some(text) = marker {
            put(&repo, &host, text);
        }
        let legacy = import_report(&import(&repo, &source, &[entry, "--json"]), 2);
        assert!(
            legacy["errors"][0]
                .as_str()
                .unwrap()
                .contains("web requires dsl 2"),
            "{legacy}"
        );
        assert_eq!(fs::read(repo.join(companion)).unwrap(), b"old\n");
    }

    put(&repo, &host, "dsl 2, platform: :arch\n");
    let preview = import_report(&import(&repo, &source, &[entry, "--dry-run", "--json"]), 0);
    assert_eq!(preview["written_files"], json!([companion]));
    assert!(preview["declaration"].is_null());
    assert_eq!(fs::read(repo.join(companion)).unwrap(), b"old\n");
    success(import(&repo, &source, &[entry]));
    assert_eq!(fs::read(repo.join(companion)).unwrap(), b"new\n");
    assert_eq!(fs::read_to_string(repo.join(entry)).unwrap(), feature);
    assert_eq!(
        fs::read_to_string(repo.join(&host)).unwrap(),
        "dsl 2, platform: :arch\n"
    );
}

#[test]
fn import_handles_system_scoped_feature_entries() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let source = temp.path().join("nginx.conf");
    fs::write(&source, "worker_processes 2;\n").unwrap();
    put(
        &repo,
        "features/nginx.rb",
        format!(
            "scope :system\nraise 'expected system scope' if target_user\nfile {source:?}, source: 'nginx.conf'\n"
        ),
    );
    put(&repo, "features/nginx/nginx.conf", "worker_processes 1;\n");
    // Unreferenced feature exercises evaluate_feature with a scope :system entry.
    put(&repo, "hosts/lab.rb", "default_user 'alice'\n");

    success(import(&repo, &source, &["features/nginx.rb"]));
    assert_eq!(
        fs::read_to_string(repo.join("features/nginx/nginx.conf")).unwrap(),
        "worker_processes 2;\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("features/nginx.rb"))
            .unwrap()
            .matches("source: 'nginx.conf'")
            .count(),
        1
    );
}

#[test]
fn module_import_preserves_included_fragments_in_namespace_directories() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let host = local_host();
    put(
        &repo,
        &format!("hosts/{host}.rb"),
        "include_file 'modules/team/editor.rb'",
    );
    put(&repo, "modules/team/editor.rb", "");
    let source = temp.path().join("editor.conf");
    fs::write(&source, "workspace").unwrap();
    success(import(&repo, &source, &["modules/team/editor.rb"]));
    assert_eq!(
        fs::read(repo.join("modules/team/editor.conf")).unwrap(),
        b"workspace"
    );
    let evaluation = build::evaluate(&repo, &host).unwrap();
    assert_eq!(evaluation.declarations.len(), 1);
}

#[test]
fn module_import_rejects_a_parent_that_would_hide_an_active_module() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let host = local_host();
    put(
        &repo,
        &format!("hosts/{host}.rb"),
        "use_module '@/team/editor'",
    );
    put(&repo, "modules/team/editor/module.rb", "");
    let source = temp.path().join("editor.conf");
    fs::write(&source, "workspace").unwrap();
    for entry in ["modules/team.rb", "modules/team/module.rb"] {
        let result = import(&repo, &source, &[entry]);
        assert_eq!(result.status.code(), Some(4), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("modules/team/editor/module.rb"));
        assert!(!repo.join(entry).exists());
    }
    build::evaluate(&repo, &host).unwrap();
}

#[test]
fn module_import_preserves_top_level_companions_for_included_flat_entries() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let host = local_host();
    put(
        &repo,
        &format!("hosts/{host}.rb"),
        "include_file 'modules/editor.rb'",
    );
    put(&repo, "modules/editor.rb", "");
    let source = temp.path().join("editor.conf");
    fs::write(&source, "workspace").unwrap();
    success(import(&repo, &source, &["modules/editor.rb"]));
    assert_eq!(
        fs::read(repo.join("modules/editor/editor.conf")).unwrap(),
        b"workspace"
    );
    assert_eq!(build::evaluate(&repo, &host).unwrap().declarations.len(), 1);
}

#[test]
fn module_import_preserves_namespace_entries_used_by_other_hosts() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    put(&repo, "hosts/another.rb", "use_module '@/team/editor'");
    put(&repo, "modules/team/editor.rb", "");
    let source = temp.path().join("editor.conf");
    fs::write(&source, "workspace").unwrap();
    let result = import(&repo, &source, &["modules/team.rb"]);
    assert_eq!(result.status.code(), Some(4), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("modules/team/editor.rb"));
    assert!(!repo.join("modules/team.rb").exists());
    build::evaluate(&repo, "another").unwrap();
}

#[test]
fn exclusions_report_independent_modes_even_below_skipped_directories() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let tree = temp.path().join("tree");
    put(&repo, "hosts/lab.rb", "");
    put_standard(&tree, "cache/token", "private");
    fs::set_permissions(tree.join("cache/token"), fs::Permissions::from_mode(0o600)).unwrap();
    put_standard(&tree, "normal.tmp", "ordinary");
    success(import(&repo, &tree, &["hosts/lab.rb"]));
    let args = ["hosts/lab.rb", "--exclude", "cache", "--exclude", "*.tmp"];
    let stdout = success(import(&repo, &tree, &args));
    let notes: Vec<_> = stdout
        .lines()
        .filter(|l| l.starts_with("仍存在声明:"))
        .collect();
    assert_eq!(notes.len(), 1, "{stdout}");
    assert!(
        notes[0].contains("cache/token") && notes[0].contains("hosts/lab.rb:2"),
        "{stdout}"
    );
    let direct = success(import(&repo, &tree.join("cache/token"), &["hosts/lab.rb"]));
    assert!(direct.contains("仍存在声明:"), "{direct}");
    assert!(
        fs::read_to_string(repo.join("hosts/lab.rb"))
            .unwrap()
            .contains("0o600")
    );
}

#[test]
fn build_port_prescan_and_import_share_the_same_workspace_semantics() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = root.join("repo");
    let entry = "hosts/lab.rb";
    let input = root.join("prefs");
    let host = "file '/service', content: port(:service).to_s\nuse_module '@/listener'\n";
    put(&repo, entry, host);
    put(
        &repo,
        "modules/listener.rb",
        "port :service, default: 8080\nif false\n  port :disabled, fixed: 8080\nend\n",
    );
    fs::write(&input, "contents").unwrap();
    let check = || {
        let result = build::evaluate(&repo, "lab").unwrap();
        assert!(result.inputs.reusable);
        assert_eq!(result.ports.len(), 1);
        assert_eq!(result.ports[0].source.path, "modules/listener.rb");
        assert_eq!(result.ports[0].source.line, 1);
        let build::FileData::Plain { bytes } =
            &result.declarations[0].content.as_ref().unwrap().data
        else {
            panic!()
        };
        assert_eq!(bytes, b"8080");
    };
    check();
    success(import(&repo, &input, &[entry]));
    check();
    let updated = fs::read_to_string(repo.join(entry)).unwrap();
    assert!(updated.starts_with(host) && updated.contains("prefs"));
    put(
        &repo,
        "modules/listener.rb",
        "use_module '@/listener'\nport :service, default: 8080",
    );
    let err = build::evaluate(&repo, "lab").unwrap_err().to_string();
    assert!(
        err.contains("module cycle") && err.contains("modules/listener.rb:1"),
        "{err}"
    );
    assert!(!import(&repo, &input, &[entry]).status.success());
    assert_eq!(fs::read_to_string(repo.join(entry)).unwrap(), updated);
}

fn import_report(output: &Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stdout.ends_with(b"\n"), "{output:?}");
    assert!(
        !output.stdout[..output.stdout.len() - 1].contains(&b'\n'),
        "{output:?}"
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], "import");
    assert_eq!(report["exit_code"], code);
    report
}

#[test]
fn dry_run_reports_the_same_writes_as_import_without_touching_workspace() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let repo = root.join("repo");
    let source = root.join("input.conf");
    put(root, "input.conf", "fixture payload\n");
    let original = "# keep this hand-written comment\n";
    put(&repo, "hosts/lab.rb", original);

    let entry = repo.join("hosts/lab.rb");
    let import = |options: &[&str]| {
        test_workspace::dotm(root)
            .env("XDG_CONFIG_HOME", root.join("xdg"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .arg("-C")
            .arg(&repo)
            .args(["import", "input.conf"])
            .arg(&entry)
            .args(["--as", "renamed.conf", "--json"])
            .args(options)
            .output()
            .unwrap()
    };
    let workspace_mtime = fs::metadata(&repo).unwrap().modified().unwrap();
    let hosts_mtime = fs::metadata(repo.join("hosts"))
        .unwrap()
        .modified()
        .unwrap();
    let entry_mtime = fs::metadata(&entry).unwrap().modified().unwrap();
    let preview = import_report(&import(&["--dry-run"]), 0);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["destination"], "hosts/lab.rb");
    assert_eq!(preview["errors"], json!([]));
    let files = preview["written_files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{preview}");
    assert!(files.contains(&json!("hosts/lab.rb")));
    assert!(files.contains(&json!("hosts/lab/renamed.conf")));
    let declaration = preview["declaration"].as_str().unwrap();
    assert!(
        declaration.contains("source:") && declaration.contains("renamed.conf"),
        "{preview}"
    );
    assert!(declaration.contains(source.to_str().unwrap()), "{preview}");
    assert_eq!(fs::read_to_string(&entry).unwrap(), original);
    assert_eq!(
        fs::metadata(&entry).unwrap().modified().unwrap(),
        entry_mtime
    );
    assert_eq!(
        fs::metadata(&repo).unwrap().modified().unwrap(),
        workspace_mtime
    );
    assert_eq!(
        fs::metadata(repo.join("hosts"))
            .unwrap()
            .modified()
            .unwrap(),
        hosts_mtime
    );
    assert_eq!(fs::read_dir(&repo).unwrap().count(), 1);
    assert_eq!(fs::read_dir(repo.join("hosts")).unwrap().count(), 1);
    assert!(!root.join("xdg").exists() && !root.join("cache").exists());

    let actual = import_report(&import(&[]), 0);
    assert_eq!(actual["dry_run"], false);
    assert_eq!(actual["written_files"], preview["written_files"]);
    assert_eq!(actual["declaration"], preview["declaration"]);
    assert!(fs::read_to_string(&entry).unwrap().contains(declaration));
    assert_eq!(
        fs::read(repo.join("hosts/lab/renamed.conf")).unwrap(),
        b"fixture payload\n"
    );
}

#[test]
fn secret_import_rejects_overlapping_output_paths_before_writing() {
    for (declaration, ciphertext, ancestor) in [
        ("extra.rb", "extra.rb/item.age", "extra.rb"),
        ("secrets/item.age/extra.rb", "secrets/item.age", "secrets"),
    ] {
        let area = tempfile::tempdir().unwrap();
        let root = area.path();
        let repo = root.join("repo");
        let source = root.join("input");
        let recipient = format!("{}\n", age::pq::Identity::generate().to_public());
        put(root, "input", "synthetic private input");
        put(&repo, "keys/dotm.pub", &recipient);
        put(&repo, "hosts/lab.rb", "# existing declaration\n");
        let original_mtime = fs::metadata(&repo).unwrap().modified().unwrap();

        for dry_run in [true, false] {
            let mut args = vec![declaration, "--secret", ciphertext, "--json"];
            if dry_run {
                args.push("--dry-run");
            }
            let output = import(&repo, &source, &args);
            let report = import_report(&output, 4);
            assert_eq!(report["dry_run"], dry_run);
            assert_eq!(report["written_files"], json!([]));
            assert!(report["declaration"].is_null(), "{report}");
            assert!(!repo.join(ancestor).exists(), "{report}");
            assert_eq!(fs::read_dir(&repo).unwrap().count(), 2);
            assert_eq!(
                fs::metadata(&repo).unwrap().modified().unwrap(),
                original_mtime
            );
            assert_eq!(
                fs::read_to_string(repo.join("keys/dotm.pub")).unwrap(),
                recipient
            );
            assert_eq!(
                fs::read(repo.join("hosts/lab.rb")).unwrap(),
                b"# existing declaration\n"
            );
            assert_eq!(fs::read(&source).unwrap(), b"synthetic private input");
        }
    }
}

#[test]
fn missing_import_option_values_do_not_consume_dry_run() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let repo = root.join("repo");
    put(root, "source/file", "fixture payload");
    put(&repo, "hosts/lab.rb", "# existing");
    let source = root.join("source");
    for option in ["--as", "--exclude"] {
        let output = import(
            &repo,
            &source,
            &["hosts/lab.rb", option, "--dry-run", "--json"],
        );
        let report = import_report(&output, 2);
        assert_eq!(report["dry_run"], true);
        assert_eq!(report["destination"], "hosts/lab.rb");
        assert_eq!(report["written_files"], json!([]));
        assert_eq!(report.get("declaration"), Some(&Value::Null));
        assert!(!report["errors"].as_array().unwrap().is_empty(), "{report}");
        assert_eq!(fs::read_dir(&repo).unwrap().count(), 1);
        assert_eq!(fs::read_dir(repo.join("hosts")).unwrap().count(), 1);
        assert_eq!(fs::read(repo.join("hosts/lab.rb")).unwrap(), b"# existing");
    }
}

#[test]
fn dsl2_import_preserves_the_marker_comments_and_static_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let input = temp.path().join("input");
    fs::write(&input, b"fresh").unwrap();
    let source =
        format!("# owner comment\ndsl 2\nfor_system do\n  file {input:?}, source: 'chosen'\nend\n");
    put(repo, "hosts/lab.rb", &source);
    put(repo, "hosts/lab/chosen", "old");
    success(import(repo, &input, &["hosts/lab.rb", "--dry-run"]));
    assert_eq!(fs::read(repo.join("hosts/lab/chosen")).unwrap(), b"old");
    success(import(repo, &input, &["hosts/lab.rb"]));
    assert_eq!(fs::read(repo.join("hosts/lab/chosen")).unwrap(), b"fresh");
    assert_eq!(
        fs::read_to_string(repo.join("hosts/lab.rb")).unwrap(),
        source
    );
    build::evaluate(repo, "lab").unwrap();
}
