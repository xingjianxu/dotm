use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
#[allow(dead_code)]
#[path = "support/terminal.rs"]
mod terminal;

use age_fixture::{native_identity, set_secret, workspace_identity};
use terminal::{PASSPHRASE, run};

const SECRET: &[u8] = b"synthetic-private-content\0\xff\n";
const HOST_ENTRY: &str = "hosts/lab.rb";
const META: &str = "secrets/metadata.json";
const KEY: &str = "keys/dotm.pub";
const SEALED: &str = "secrets/token.age";

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let workspace = Self(TempDir::new().unwrap());
        workspace.put(HOST_ENTRY, "# lab test fixture\n");
        workspace
    }

    fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.path().join("repo").join(name)
    }

    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotm"));
        cmd.current_dir(self.path(""))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_DATA_HOME", self.0.path().join("data"))
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn key(&self) {
        workspace_identity(&self.path(""), &self.path("host.id"));
    }

    fn import_key(&self) {
        let result = run(
            self.command(&["key", "import", "host.id"]),
            &[PASSPHRASE, PASSPHRASE],
        );
        assert!(result.status.success(), "{result:?}");
    }

    fn set(&self) -> Output {
        set_secret(&mut self.command(&[]), "token", SECRET)
    }

    fn snapshot(&self) -> [Vec<u8>; 3] {
        [KEY, META, SEALED].map(|path| fs::read(self.path(path)).unwrap())
    }

    fn build(&self) -> Output {
        self.run(&["build", "--host", "lab"])
    }

    fn bundle_for(&self, host: &str) -> dotm::bundle::VerifiedBundle {
        let output = self.ok(&["build", "--host", host]);
        let info: dotm::bundle::BundleInfo = serde_json::from_slice(&output.stdout).unwrap();
        let bytes = fs::read(info.path).unwrap();
        dotm::bundle::read_verified(&bytes, &info.sha256).unwrap()
    }

    fn verified_bundle(&self) -> dotm::bundle::VerifiedBundle {
        self.bundle_for("lab")
    }
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(
        !output
            .stderr
            .windows(SECRET.len())
            .any(|bytes| bytes == SECRET)
    );
}

fn failure(output: Output, exit: i32, diagnostics: &[&str]) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(exit), "{stderr}");
    for part in diagnostics {
        assert!(stderr.contains(part), "missing {part:?}: {stderr}");
    }
    for stream in [&output.stdout, &output.stderr] {
        assert!(!stream.windows(SECRET.len()).any(|bytes| bytes == SECRET));
    }
}

#[test]
fn livecd_k1_contract_shares_only_referenced_ciphertext() {
    let site = Workspace::new();
    let public = age::pq::Identity::generate().to_public();
    site.put("keys/dotm.pub", format!("{public}\n"));
    site.put("fixture-input", SECRET);
    for name in ["wifi-password", "unused"] {
        site.ok(&["secret", "set", name, "--from-file", "fixture-input"]);
    }
    let selected = fs::read(site.path("secrets/wifi-password.age")).unwrap();
    let unused = fs::read(site.path("secrets/unused.age")).unwrap();
    assert_ne!(selected, unused);
    for (host, declaration) in [
        (
            "lab",
            "file '/tmp/site', content: secret('wifi-password')\n",
        ),
        (
            "desk",
            "for_user('alice') { file '~/site', content: secret('wifi-password') }\n",
        ),
    ] {
        site.put(&format!("hosts/{host}.rb"), declaration);
        let bundle = site.bundle_for(host);
        assert_eq!(bundle.blobs.len(), 1);
        assert!(bundle.blobs.values().any(|blob| blob == &selected));
        assert!(bundle.blobs.values().all(|blob| blob != &unused));
        assert!(
            bundle
                .blobs
                .values()
                .all(|blob| !blob.windows(SECRET.len()).any(|window| window == SECRET))
        );
    }
}

#[test]
fn livecd_k1_contract_rejects_replaced_public_key_and_ciphertext_even_on_cache_hit() {
    let site = Workspace::new();
    site.key();
    site.put(HOST_ENTRY, "file '/tmp/site', content: secret('token')\n");
    success(site.set());
    let first = site.verified_bundle();
    assert_eq!(first.sha256(), site.verified_bundle().sha256());
    let [public, metadata, before] = site.snapshot();
    let other = native_identity(&site.path("other.id"));
    site.put(KEY, format!("{other}\n"));
    let invalid = site.snapshot();
    for command in ["build", "plan", "apply"] {
        failure(site.run(&[command, "--host", "lab"]), 4, &[]);
        assert_eq!(site.snapshot(), invalid);
    }
    site.put(KEY, &public);
    let another_site = Workspace::new();
    another_site.put(KEY, &public);
    success(set_secret(
        &mut another_site.command(&[]),
        "second",
        b"other content",
    ));
    let other_ciphertext = fs::read(another_site.path("secrets/second.age")).unwrap();
    site.put(SEALED, &other_ciphertext);
    let invalid = site.snapshot();
    for command in ["build", "plan", "apply"] {
        failure(site.run(&[command, "--host", "lab"]), 4, &[]);
        assert_eq!(site.snapshot(), invalid);
    }
    site.put(SEALED, &before);
    assert_eq!(first.sha256(), site.verified_bundle().sha256());
    fs::remove_file(site.path(META)).unwrap();
    failure(site.build(), 4, &["metadata.json"]);
    site.put(META, metadata);
}

#[test]
fn rejects_a_half_written_secret_pair_until_consistent_bytes_are_restored() {
    let site = Workspace::new();
    site.key();
    site.put(HOST_ENTRY, "file '/tmp/site', content: secret('token')\n");
    success(site.set());
    let previous = fs::read(site.path(META)).unwrap();
    site.verified_bundle();
    success(site.set());
    let current = fs::read(site.path(META)).unwrap();
    site.put(META, previous);
    failure(site.build(), 4, &["token"]);
    let invalid = site.snapshot();
    failure(site.set(), 1, &["token"]);
    assert_eq!(site.snapshot(), invalid);
    site.put(META, current);
    site.verified_bundle();
}

#[test]
fn livecd_k1_contract_rotates_all_items_and_wrong_passphrase_preserves_workspace() {
    let site = Workspace::new();
    site.key();
    site.import_key();
    site.put(HOST_ENTRY, "file '/tmp/site', content: secret('token')\n");
    success(site.set());
    success(set_secret(&mut site.command(&[]), "unused", SECRET));
    let identity_path = site.path("../data/dotm/identity.age");
    let old_identity = fs::read(&identity_path).unwrap();
    let old = site.snapshot();
    let second_path = site.path("secrets/unused.age");
    let old_second = fs::read(&second_path).unwrap();
    let original_bundle = site.verified_bundle();
    let denied = run(site.command(&["key", "rotate"]), &["incorrect-passphrase"]);
    failure(denied, 1, &[]);
    assert_eq!(site.snapshot(), old);
    assert_eq!(fs::read(&second_path).unwrap(), old_second);
    assert_eq!(fs::read(&identity_path).unwrap(), old_identity);

    let output = run(site.command(&["key", "rotate"]), &[PASSPHRASE]);
    assert!(output.status.success(), "{output:?}");
    for (before, after) in old.iter().zip(site.snapshot()) {
        assert_ne!(*before, after);
    }
    assert_ne!(fs::read(&second_path).unwrap(), old_second);
    assert_ne!(fs::read(&identity_path).unwrap(), old_identity);
    assert_ne!(original_bundle.sha256(), site.verified_bundle().sha256());
    for file in [SEALED, "secrets/unused.age"] {
        assert!(
            !site
                .run(&["decrypt", file, "-i", "host.id"])
                .status
                .success()
        );
        let result = run(
            site.command(&["decrypt", file, "-i", "../data/dotm/identity.age"]),
            &[PASSPHRASE],
        );
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, SECRET);
    }
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for marker in ["AGE-SECRET-KEY-", PASSPHRASE, "synthetic-private-content"] {
        assert!(!report.contains(marker));
    }
}

#[test]
fn packages_erb_parts_and_whole_file_with_bytes_left_encrypted() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    site.put(
        HOST_ENTRY,
        r#"
default_user "alice"
file "/tmp/site-erb", content: template("site.erb")
file "/tmp/site-parts", content: concat("user=", secret("token"), "\n")
file "/tmp/site-whole", content: secret("token")
"#,
    );
    site.put(
        "hosts/lab/site.erb",
        b"<% 2.times do |i| %><%= i %>:<%= secret('token') %>\n<% end %>",
    );
    let bundle = site.verified_bundle();
    let manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let files = manifest["declarations"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    let erb = files[0]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(erb.len(), 5);
    let bytes = |part: &Value| &bundle.blobs[part["blob"].as_str().unwrap()];
    assert_eq!(bytes(&erb[0]), b"0:");
    assert_eq!(bytes(&erb[2]), b"\n1:");
    assert_eq!(bytes(&erb[4]), b"\n");
    let host_ciphertext = fs::read(site.path(SEALED)).unwrap();
    assert_eq!(bytes(&erb[1]), &host_ciphertext);
    assert_eq!(bytes(&erb[3]), &host_ciphertext);
    let parts = files[1]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(bytes(&parts[0]), b"user=");
    assert_eq!(bytes(&parts[1]), &host_ciphertext);
    let whole = files[2]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(whole.len(), 1);
    assert_eq!(bytes(&whole[0]), &host_ciphertext);
    assert!(
        bundle
            .blobs
            .values()
            .all(|blob| !blob.windows(SECRET.len()).any(|bytes| bytes == SECRET))
    );

    for expression in [
        "secret('token').strip",
        "secret('token') + 'x'",
        r##""#{secret('token')}""##,
    ] {
        site.put(
            "hosts/lab/site.erb",
            format!("prefix\n<%= {expression} %>\n"),
        );
        failure(site.build(), 2, &["opaque", "hosts/lab/site.erb:2"]);
    }
}

#[test]
fn edits_privately_and_keeps_the_previous_pair_if_the_editor_fails() {
    let site = Workspace::new();
    site.key();
    let editor = site.path("editor");
    site.put(
        "editor",
        r#"#!/bin/sh
test "$1" = "--wait" || exit 1
test "$(stat -c %a "$2")" = 600 || exit 2
test "$(stat -Lc %a "$(dirname "$2")")" = 700 || exit 3
if [ -n "$EDIT_EXISTING" ]; then
  test "$(cat "$2")" = "synthetic edit" || exit 4
fi
printf 'synthetic edit' > "$2"
if [ -n "$FAIL_EDIT" ]; then
  printf 'editor should stay private' >&2
  exit 5
fi
"#,
    );
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
    site.import_key();
    let edit = || {
        let mut cmd = site.command(&["secret", "edit", "token"]);
        cmd.env("EDITOR", "false")
            .env("VISUAL", format!("'{}' --wait", editor.display()))
            .env_remove("EDIT_EXISTING")
            .env_remove("FAIL_EDIT");
        cmd
    };
    success(edit().output().unwrap());
    assert_eq!(
        site.ok(&["decrypt", SEALED, "-i", "host.id"]).stdout,
        b"synthetic edit"
    );
    let saved = fs::read(site.path(META)).unwrap();
    let ciphertext = fs::read(site.path(SEALED)).unwrap();
    let mut command = edit();
    command.env("EDIT_EXISTING", "1").env("FAIL_EDIT", "1");
    let failed = run(command, &[PASSPHRASE]);
    failure(failed.clone(), 1, &["editor did not exit successfully"]);
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("editor should stay private"));
    assert_eq!(fs::read(site.path(META)).unwrap(), saved);
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), ciphertext);
    assert_eq!(
        fs::read_dir(site.path("secrets"))
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "age"))
            .count(),
        1
    );
}

#[test]
fn uses_one_canonical_key_and_builds_ordinary_resources_without_it() {
    let site = Workspace::new();
    let plain = "file '/tmp/site', content: 'ordinary'\n";
    let sensitive = "file '/tmp/site', content: secret('token')\n";
    site.put(HOST_ENTRY, plain);
    assert!(site.verified_bundle().manifest.age_recipient.is_none());
    site.put(HOST_ENTRY, sensitive);
    failure(site.set(), 1, &["keys/dotm.pub"]);
    failure(site.build(), 4, &["keys/dotm.pub"]);

    site.key();
    success(site.set());
    let bundle = site.verified_bundle();
    let before = site.snapshot();
    let alternative = native_identity(&site.path("other.id"));
    site.put(
        KEY,
        format!("{}{}\n", String::from_utf8_lossy(&before[0]), alternative),
    );
    failure(site.set(), 1, &["keys/dotm.pub"]);
    failure(site.build(), 4, &["keys/dotm.pub"]);
    assert_eq!(fs::read(site.path(META)).unwrap(), before[1]);
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before[2]);

    site.put(KEY, "invalid age public key");
    failure(site.build(), 4, &["keys/dotm.pub"]);
    site.put(KEY, &before[0]);
    assert_eq!(site.verified_bundle().sha256(), bundle.sha256());
}

#[test]
fn lists_and_removes_global_secrets_without_touching_other_items() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    success(set_secret(&mut site.command(&[]), "keep", b"kept"));
    let retained = fs::read(site.path("secrets/keep.age")).unwrap();
    let listed = site.ok(&["secret", "list"]);
    assert_eq!(
        String::from_utf8(listed.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["keep", "token"]
    );
    success(site.run(&["secret", "remove", "token"]));
    assert!(!site.path(SEALED).exists());
    assert_eq!(fs::read(site.path("secrets/keep.age")).unwrap(), retained);
    assert_eq!(site.ok(&["secret", "list"]).stdout, b"keep\n");
}

#[test]
fn blocks_apply_if_a_pending_home_path_may_select_sensitive_content() {
    use dotm::state::StatePaths;
    use nix::unistd::User;

    let site = Workspace::new();
    let account = "dotm-pr39-pending-fixture";
    assert!(User::from_name(account).unwrap().is_none());
    site.key();
    success(site.set());
    let absolute = site.path("config");
    let declarations = format!(
        "account {account:?}\nfor_user({account:?}) {{ file '~/config', content: secret('token') }}\nfile {absolute:?}, content: 'ordinary'\n",
    );
    site.put(HOST_ENTRY, &declarations);
    let bundle = site.verified_bundle();
    let state = StatePaths {
        database: site.path("state.db"),
        apply_lock: site.path("apply.lock"),
    };
    let prepared = dotm::apply::prepare(&bundle, &state, &site.path("machine.toml")).unwrap();
    assert!(
        prepared.plan().incomplete_reasons.iter().any(|issue| {
            issue.message.contains("cannot decrypt age item")
                && issue.sources.iter().any(|source| source.path == HOST_ENTRY)
        }),
        "{:?}",
        prepared.plan()
    );
    assert_eq!(prepared.exit_code(), 3);
    assert!(!prepared.will_bind);
    assert_eq!(prepared.execute().exit_code, 3);
    assert!(!state.database.exists());
    assert!(User::from_name(account).unwrap().is_none());
    assert!(!absolute.exists());

    site.put(
        HOST_ENTRY,
        format!(
            "{declarations}for_user({account:?}) {{ file '~/config', content: force('ordinary') }}\n",
        ),
    );
    let bundle = site.verified_bundle();
    let report = dotm::target::plan(&bundle, Some(&Default::default()));
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");

    // The file wins only if the absolute declaration aliases the pending home.
    site.put(
        HOST_ENTRY,
        format!(
            "account {account:?}\nfor_user({account:?}) do\n  file '~/config', content: force(secret('token'))\n  directory '~/config'\nend\nfile {absolute:?}, content: 'ordinary'\n",
        ),
    );
    let alias_only = site.verified_bundle();
    let report = dotm::target::plan(&alias_only, Some(&Default::default()));
    assert!(
        report
            .incomplete_reasons
            .iter()
            .any(|issue| issue.message.contains("cannot decrypt age item")),
        "{report:?}"
    );
}

#[test]
fn imports_and_refreshes_a_whole_secret_with_no_plain_workspace_copy() {
    let site = Workspace::new();
    site.key();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let source = source.path().to_str().unwrap().to_owned();
    let options = ["import", &source, HOST_ENTRY, "--secret", "token"];
    let imported = site.ok(&options);
    assert!(
        !imported
            .stdout
            .windows(SECRET.len())
            .any(|bytes| bytes == SECRET)
    );
    let declaration = site.path(HOST_ENTRY);
    let initial = fs::read_to_string(&declaration).unwrap();
    assert!(initial.contains("content: secret(\"token\")"));
    let first = site.verified_bundle();
    assert!(
        first
            .blobs
            .values()
            .all(|blob| !blob.windows(SECRET.len()).any(|window| window == SECRET))
    );
    assert_eq!(
        site.ok(&["decrypt", SEALED, "-i", "host.id"]).stdout,
        SECRET
    );
    assert!(
        !site
            .path("hosts/lab")
            .join(Path::new(&source).file_name().unwrap())
            .exists()
    );

    let replacement = b"second-synthetic-value\0";
    fs::write(&source, replacement).unwrap();
    site.ok(&options);
    assert_eq!(fs::read_to_string(declaration).unwrap(), initial);
    assert_ne!(site.verified_bundle().sha256(), first.sha256());
    assert_eq!(
        site.ok(&["decrypt", SEALED, "-i", "host.id"]).stdout,
        replacement
    );
}

#[test]
fn refuses_to_write_imported_ciphertext_outside_the_workspace() {
    use std::os::unix::fs::symlink;

    let site = Workspace::new();
    site.key();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), site.path("secrets")).unwrap();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let source = source.path().to_str().unwrap();
    let outcome = site.run(&["import", source, "hosts/lab/split.rb", "--secret", "token"]);
    assert_eq!(outcome.status.code(), Some(4));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert!(!site.path("hosts/lab/split.rb").exists());
}

#[test]
fn imports_a_secret_into_an_unreferenced_nested_host_file() {
    let site = Workspace::new();
    site.key();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let path = source.path().to_str().unwrap();
    let dest = "hosts/lab/conf/credentials.rb";
    let args = ["import", path, dest, "--secret", "token"];
    site.ok(&args);
    let declaration = fs::read(site.path(dest)).unwrap();
    assert_eq!(
        site.ok(&["decrypt", SEALED, "-i", "host.id"]).stdout,
        SECRET
    );
    site.ok(&args);
    assert_eq!(fs::read(site.path(dest)).unwrap(), declaration);
    assert!(site.verified_bundle().manifest.declarations.is_empty());
    let common = "common/credentials.rb";
    site.ok(&["import", path, common, "--secret", "shared-token"]);
    let declaration = fs::read_to_string(site.path(common)).unwrap();
    assert!(declaration.contains("content: secret(\"shared-token\")"));
    assert!(site.path("secrets/shared-token.age").is_file());
}

#[test]
fn refuses_to_import_a_ciphertext_onto_itself() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    let before = fs::read(site.path(SEALED)).unwrap();
    let destination = "hosts/lab/credentials.rb";
    let result = site.run(&["import", SEALED, destination, "--secret", "token"]);
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before);
    assert!(!site.path(destination).exists());
}

#[test]
fn refuses_to_replace_a_secret_owned_by_an_unloaded_split_file() {
    let site = Workspace::new();
    site.key();
    let first = tempfile::NamedTempFile::new().unwrap();
    let second = tempfile::NamedTempFile::new().unwrap();
    fs::write(first.path(), SECRET).unwrap();
    fs::write(second.path(), b"second").unwrap();
    site.ok(&[
        "import",
        first.path().to_str().unwrap(),
        "hosts/lab/a.rb",
        "--secret",
        "token",
    ]);
    let before = fs::read(site.path(SEALED)).unwrap();
    let metadata = fs::read(site.path(META)).unwrap();
    let result = site.run(&[
        "import",
        second.path().to_str().unwrap(),
        "hosts/lab/b.rb",
        "--secret",
        "token",
    ]);
    failure(result, 4, &["token"]);
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before);
    assert_eq!(fs::read(site.path(META)).unwrap(), metadata);
    assert!(!site.path("hosts/lab/b.rb").exists());
}

#[test]
fn a_rejected_ruby_edit_releases_the_new_secret_name() {
    use dotm::secrets::workspace::{SecretItem, SecretWrite, lock, write_secret_then};
    let site = Workspace::new();
    site.key();
    success(site.set());
    let original = fs::read(site.path(META)).unwrap();
    let ciphertext = fs::read(site.path(SEALED)).unwrap();
    let root = site.path("");
    let item = SecretItem {
        name: "second".into(),
    };
    let _locked = lock(&root).unwrap();
    let key = fs::read_to_string(site.path(KEY)).unwrap();
    let error = write_secret_then(
        &root,
        &item,
        SecretWrite::Ciphertext {
            bytes: &ciphertext,
            recipient: key.trim(),
            replace: false,
        },
        || Err(std::io::Error::other("destination changed")),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "destination changed");
    assert!(!site.path("secrets/second.age").exists());
    assert_eq!(fs::read(site.path(META)).unwrap(), original);
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), ciphertext);
}
