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
    let options = ["--to-feature", "demo"];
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
    let imports = repo.join("features/demo/imports.rb");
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
fn rejects_collisions_and_manual_imports_without_changing_any_files() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    fs::write(&origin, b"fresh").unwrap();
    put(repo, "hosts/lab.rb", "# handwritten\n");
    put(repo, "hosts/lab/input", "other use");
    let options = ["--to-host", "lab"];
    let refused = import(repo, &origin, &options);
    assert_eq!(refused.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("hosts/lab/input"));
    assert!(!repo.join("hosts/lab/imports.rb").exists());
    assert_eq!(
        fs::read(repo.join("hosts/lab/input")).unwrap(),
        b"other use"
    );
    success(import(
        repo,
        &origin,
        &["--to-host", "lab", "--as", "renamed"],
    ));
    assert_eq!(fs::read(repo.join("hosts/lab/renamed")).unwrap(), b"fresh");
    let evaluation = build::evaluate(repo, "lab").unwrap();
    let imported = &evaluation.declarations[0];
    assert_eq!(imported.arguments[0], origin.to_str().unwrap());

    assert_eq!(
        fs::read(repo.join("hosts/lab.rb")).unwrap(),
        b"# handwritten\n"
    );
    let imports = repo.join("hosts/lab/imports.rb");
    let mut manual = fs::read(&imports).unwrap();
    manual.extend_from_slice(b"raise 'manual logic was executed'\n");
    fs::write(&imports, &manual).unwrap();
    fs::write(&origin, b"new source").unwrap();
    let refused = import(repo, &origin, &options);
    assert_eq!(refused.status.code(), Some(4));
    assert!(!String::from_utf8_lossy(&refused.stderr).contains("manual logic was executed"));
    assert_eq!(fs::read(imports).unwrap(), manual);
    assert_eq!(fs::read(repo.join("hosts/lab/renamed")).unwrap(), b"fresh");
}

#[test]
fn imports_into_the_existing_handwritten_source() {
    let temp = tempfile::tempdir().unwrap();
    let repo = &temp.path().join("repo");
    let origin = temp.path().join("input");
    fs::write(&origin, b"fresh").unwrap();
    let handwritten = format!("file {:?}, source: 'chosen'\n", origin);
    put(repo, "hosts/lab/host.rb", &handwritten);
    put(repo, "hosts/lab/chosen", "old");
    success(import(repo, &origin, &["--to-host", "lab"]));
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
    success(import(repo, &origin, &["--to-host", "lab"]));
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
    let output = import(repo, &origin, &["--to-host", "lab"]);
    let stdout = success(output);
    assert!(stdout.contains("Skipped ") && stdout.contains("features/demo.rb:1"));
    assert!(!stdout.contains(std::str::from_utf8(fixture).unwrap()));
    assert!(!repo.join("hosts/lab/opaque").exists());
    assert!(!repo.join("hosts/lab/imports.rb").exists());
}
