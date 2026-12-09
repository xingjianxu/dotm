use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use tempfile::TempDir;

const SECRET: &[u8] = b"synthetic-private-content\0\xff\n";
const HOST_ENTRY: &str = "hosts/lab.rb";
const META: &str = "hosts/lab/secrets/metadata.json";
const HOST_KEY: &str = "hosts/lab/keys/host.pub";
const ALICE_KEY: &str = "hosts/lab/keys/users/alice.pub";
const HOST_SECRET: &str = "hosts/lab/secrets/host/token.age";
const ALICE_SECRET: &str = "hosts/lab/secrets/users/alice/token.age";

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let workspace = Self(TempDir::new().unwrap());
        workspace.put(HOST_ENTRY, "host_age_key\n");
        workspace
    }

    fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.path().join(name)
    }

    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotm"));
        cmd.current_dir(self.0.path())
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_CACHE_HOME", self.path("cache"))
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

    fn key(&self, id: &str, public: &str) -> Vec<u8> {
        let output = self.ok(&["key", "init", "-i", id]);
        self.put(public, &output.stdout);
        output.stdout
    }

    fn set(&self, scope: &[&str]) -> Output {
        let mut args = vec!["secret", "set", "--host", "lab"];
        args.extend_from_slice(scope);
        args.push("token");
        let mut child = self
            .command(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(SECRET);
        child.wait_with_output().unwrap()
    }

    fn build(&self) -> Output {
        self.run(&["build", "--host", "lab"])
    }

    fn verified_bundle(&self) -> dotm::bundle::VerifiedBundle {
        let output = self.ok(&["build", "--host", "lab"]);
        let info: dotm::bundle::BundleInfo = serde_json::from_slice(&output.stdout).unwrap();
        let bytes = fs::read(info.path).unwrap();
        dotm::bundle::read_verified(&bytes, &info.sha256).unwrap()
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
fn writes_and_rekeys_only_to_current_authorized_recipients() {
    let site = Workspace::new();
    let host = site.key("old.id", HOST_KEY);
    let alice = site.key("alice.id", ALICE_KEY);
    let admin = site.key("admin.id", "keys/admins/ops.pub");
    let _ungranted = site.key("other.id", "keys/admins/unused.pub");
    site.put(
        HOST_ENTRY,
        r#"
host_age_key
user_age_key "alice"
grant_age_recipient "token", user: "alice", admin: "ops"
file "/tmp/site-system", content: secret("token")
for_user "alice" do
  file "/tmp/site-user", content: secret("token")
end
"#,
    );
    success(site.set(&["--system"]));
    site.put("input", SECRET);
    success(site.run(&[
        "secret",
        "set",
        "--host",
        "lab",
        "--user",
        "alice",
        "token",
        "--from-file",
        "input",
    ]));

    let metadata: Value = serde_json::from_slice(&fs::read(site.path(META)).unwrap()).unwrap();
    let key = |key: Vec<u8>| String::from_utf8(key).unwrap().trim().to_owned();
    let mut alice_keys = [key(alice), key(admin)];
    alice_keys.sort();
    assert_eq!(
        metadata["host/token.age"]["recipients"],
        serde_json::json!([key(host)])
    );
    assert_eq!(
        metadata["users/alice/token.age"]["recipients"],
        serde_json::json!(alice_keys)
    );
    for id in ["alice.id", "admin.id"] {
        assert_eq!(site.ok(&["decrypt", ALICE_SECRET, "-i", id]).stdout, SECRET);
    }
    for id in ["old.id", "other.id"] {
        assert!(
            !site
                .run(&["decrypt", ALICE_SECRET, "-i", id])
                .status
                .success()
        );
    }
    let old = site.verified_bundle();
    site.key("new.id", HOST_KEY);
    failure(
        site.build(),
        4,
        &[
            "host/token.age",
            "hosts/lab.rb:5",
            "dotm secret rekey",
            "--system",
        ],
    );
    for command in ["plan", "apply"] {
        let saved = fs::read(site.path(META)).unwrap();
        let ciphertext = fs::read(site.path(HOST_SECRET)).unwrap();
        failure(
            site.run(&[command, "--host", "lab"]),
            4,
            &["dotm secret rekey"],
        );
        assert_eq!(fs::read(site.path(META)).unwrap(), saved);
        assert_eq!(fs::read(site.path(HOST_SECRET)).unwrap(), ciphertext);
    }
    success(site.run(&[
        "secret", "rekey", "--host", "lab", "--system", "token", "-i", "old.id",
    ]));
    assert_ne!(site.verified_bundle().sha256(), old.sha256());
    assert_eq!(
        site.ok(&["decrypt", HOST_SECRET, "-i", "new.id"]).stdout,
        SECRET
    );
    assert!(
        !site
            .run(&["decrypt", HOST_SECRET, "-i", "old.id"])
            .status
            .success()
    );

    fs::remove_file(site.path(META)).unwrap();
    failure(site.build(), 4, &["metadata.json", "dotm secret rekey"]);
    fs::remove_file(site.path(ALICE_KEY)).unwrap();
    failure(site.build(), 4, &[ALICE_KEY, "--user alice"]);
}

#[test]
fn rejects_a_half_written_pair_and_repairs_it_with_rekey() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    site.put(
        HOST_ENTRY,
        "host_age_key\nfile '/tmp/site', content: secret('token')\n",
    );
    success(site.set(&["--system"]));
    let previous = fs::read(site.path(META)).unwrap();
    site.verified_bundle();
    success(site.set(&["--system"]));
    site.put(META, previous);
    failure(
        site.build(),
        4,
        &["host/token.age", "metadata.json", "dotm secret rekey"],
    );
    success(site.run(&[
        "secret", "rekey", "--host", "lab", "--system", "token", "-i", "host.id",
    ]));
    site.verified_bundle();
}

#[test]
fn packages_erb_parts_and_whole_file_with_bytes_left_encrypted() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    success(site.set(&["--system"]));
    site.put(
        HOST_ENTRY,
        r#"
host_age_key
default_user "alice"
file "/tmp/site-erb", content: template("site.erb")
file "/tmp/site-parts", content: parts("user=", secret("token"), "\n")
file "/tmp/site-whole", content: secret("token", scope: :host)
"#,
    );
    site.put(
        "hosts/lab/site.erb",
        b"<% 2.times do |i| %><%= i %>:<%= secret('token', scope: :host) %>\n<% end %>",
    );
    failure(
        site.build(),
        2,
        &["alice", "users/alice/token.age", "hosts/lab.rb:5"],
    );
    success(site.set(&["--user", "alice"]));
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
    let different_user_ciphertext = fs::read(site.path(ALICE_SECRET)).unwrap();
    let host_ciphertext = fs::read(site.path(HOST_SECRET)).unwrap();
    assert_eq!(bytes(&erb[1]), &host_ciphertext);
    assert_eq!(bytes(&erb[3]), &host_ciphertext);
    let parts = files[1]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(bytes(&parts[0]), b"user=");
    assert_eq!(bytes(&parts[1]), &different_user_ciphertext);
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
    site.key("host.id", HOST_KEY);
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
    let edit = || {
        let mut cmd = site.command(&[
            "secret", "edit", "--host", "lab", "--system", "token", "-i", "host.id",
        ]);
        cmd.env("EDITOR", "false")
            .env("VISUAL", format!("'{}' --wait", editor.display()))
            .env_remove("EDIT_EXISTING")
            .env_remove("FAIL_EDIT");
        cmd
    };
    success(edit().output().unwrap());
    assert_eq!(
        site.ok(&["decrypt", HOST_SECRET, "-i", "host.id"]).stdout,
        b"synthetic edit"
    );
    let saved = fs::read(site.path(META)).unwrap();
    let ciphertext = fs::read(site.path(HOST_SECRET)).unwrap();
    let failed = edit()
        .env("EDIT_EXISTING", "1")
        .env("FAIL_EDIT", "1")
        .output()
        .unwrap();
    failure(failed.clone(), 1, &["editor did not exit successfully"]);
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("editor should stay private"));
    assert_eq!(fs::read(site.path(META)).unwrap(), saved);
    assert_eq!(fs::read(site.path(HOST_SECRET)).unwrap(), ciphertext);
    assert_eq!(
        fs::read_dir(site.path("hosts/lab/secrets/host"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn rejects_mixed_age_keys_before_replacing_a_pair() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    let alternative = age::pq::Identity::generate().to_public();
    site.put("keys/admins/pq.pub", alternative.to_string());
    success(site.set(&["--system"]));
    let saved = fs::read(site.path(META)).unwrap();
    let ciphertext = fs::read(site.path(HOST_SECRET)).unwrap();
    site.put(
        HOST_ENTRY,
        "host_age_key\ngrant_age_recipient 'token', admin: 'pq'\nfile '/tmp/site', content: secret('token')\n",
    );
    failure(
        site.set(&["--system"]),
        1,
        &["incompatible age recipients", "same type"],
    );
    failure(
        site.run(&[
            "secret", "rekey", "--host", "lab", "--system", "token", "-i", "host.id",
        ]),
        1,
        &["incompatible age recipients"],
    );
    failure(
        site.build(),
        4,
        &["incompatible age recipients", "dotm secret rekey"],
    );
    assert_eq!(fs::read(site.path(META)).unwrap(), saved);
    assert_eq!(fs::read(site.path(HOST_SECRET)).unwrap(), ciphertext);

    site.put(HOST_ENTRY, format!("host_age_key '{}'", alternative));
    success(site.set(&["--system"]));
}

#[test]
fn uses_only_the_explicit_declarations_and_tracks_overridden_key_paths() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    site.key("custom.id", "public/lab.age");
    site.put(HOST_ENTRY, "file '/tmp/site', content: secret('token')\n");
    failure(site.set(&["--system"]), 1, &["declare host_age_key"]);
    site.put(
        HOST_ENTRY,
        "host_age_key path: 'public/lab.age'\nfor_user('alice') { file '/tmp/site', content: secret('token') }\n",
    );
    site.key("unselected.id", ALICE_KEY);
    success(site.set(&["--user", "alice"]));
    let bundle = site.verified_bundle();
    assert_eq!(
        site.ok(&["decrypt", ALICE_SECRET, "-i", "custom.id"])
            .stdout,
        SECRET
    );
    assert!(
        !site
            .run(&["decrypt", ALICE_SECRET, "-i", "unselected.id"])
            .status
            .success()
    );
    site.key("another.id", ALICE_KEY);
    assert_eq!(site.verified_bundle().sha256(), bundle.sha256());
    fs::remove_file(site.path("public/lab.age")).unwrap();
    failure(site.build(), 4, &["public/lab.age", "dotm secret rekey"]);
}

#[test]
fn validates_and_tracks_explicit_public_keys_without_secret_references() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    success(site.set(&["--system"]));
    const USER_KEY: &str = "hosts/lab/keys/users/unused.pub";
    const ADMIN_KEY: &str = "keys/admins/unused.pub";
    site.put(
        HOST_ENTRY,
        "host_age_key\nuser_age_key 'unused'\ngrant_age_recipient 'unused', admin: 'unused'\nfile '/tmp/site', content: secret('token')\n",
    );
    failure(site.build(), 4, &[USER_KEY, "hosts/lab.rb:2"]);
    site.key("user.id", USER_KEY);
    failure(site.build(), 4, &[ADMIN_KEY, "hosts/lab.rb:3"]);
    site.key("admin.id", ADMIN_KEY);
    let first = site.verified_bundle();
    site.key("new-user.id", USER_KEY);
    assert_ne!(site.verified_bundle().sha256(), first.sha256());
    fs::remove_file(site.path(ADMIN_KEY)).unwrap();
    failure(site.build(), 4, &[ADMIN_KEY, "hosts/lab.rb:3"]);

    site.put(HOST_ENTRY, "host_age_key path: 'unused/host.pub'\n");
    failure(site.build(), 4, &["unused/host.pub", "hosts/lab.rb:1"]);
    site.put("unused/host.pub", b"invalid age public key");
    failure(
        site.build(),
        4,
        &["unused/host.pub", "expected one native age public key"],
    );
}

#[test]
fn blocks_apply_if_a_pending_home_path_may_select_sensitive_content() {
    use dotm::state::StatePaths;
    use nix::unistd::User;

    let site = Workspace::new();
    let account = "dotm-pr39-pending-fixture";
    assert!(User::from_name(account).unwrap().is_none());
    site.key("host.id", HOST_KEY);
    success(site.set(&["--system"]));
    let absolute = site.path("config");
    let declarations = format!(
        "host_age_key\nensure_user {account:?}\nfor_user({account:?}) {{ file '~/config', content: secret('token', scope: :host) }}\nfile {absolute:?}, content: 'ordinary'\n",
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
            "{declarations}for_user({account:?}) {{ file '~/config', content: mkforce('ordinary') }}\n",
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
            "host_age_key\nensure_user {account:?}\nfor_user({account:?}) do\n  file '~/config', content: mkforce(secret('token', scope: :host))\n  directory '~/config'\nend\nfile {absolute:?}, content: 'ordinary'\n",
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
    site.key("host.id", HOST_KEY);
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
    assert!(initial.contains("content: secret(\"token\", scope: :host)"));
    let first = site.verified_bundle();
    assert!(
        first
            .blobs
            .values()
            .all(|blob| !blob.windows(SECRET.len()).any(|window| window == SECRET))
    );
    assert_eq!(
        site.ok(&["decrypt", HOST_SECRET, "-i", "host.id"]).stdout,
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
        site.ok(&["decrypt", HOST_SECRET, "-i", "host.id"]).stdout,
        replacement
    );
}

#[test]
fn refuses_to_write_imported_ciphertext_outside_the_workspace() {
    use std::os::unix::fs::symlink;

    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), site.path("hosts/lab/secrets")).unwrap();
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
    site.key("host.id", HOST_KEY);
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let path = source.path().to_str().unwrap();
    let dest = "hosts/lab/conf/credentials.rb";
    let args = ["import", path, dest, "--secret", "token"];
    site.ok(&args);
    let declaration = fs::read(site.path(dest)).unwrap();
    assert_eq!(
        site.ok(&["decrypt", HOST_SECRET, "-i", "host.id"]).stdout,
        SECRET
    );
    site.ok(&args);
    assert_eq!(fs::read(site.path(dest)).unwrap(), declaration);
    assert!(site.verified_bundle().manifest.declarations.is_empty());
    let invalid = "common/credentials.rb";
    assert_eq!(
        site.run(&["import", path, invalid, "--secret", "token"])
            .status
            .code(),
        Some(2)
    );
    assert!(!site.path(invalid).exists());
}

#[test]
fn refuses_to_import_a_ciphertext_onto_itself() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    success(site.set(&["--system"]));
    let before = fs::read(site.path(HOST_SECRET)).unwrap();
    let destination = "hosts/lab/credentials.rb";
    let result = site.run(&["import", HOST_SECRET, destination, "--secret", "token"]);
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(fs::read(site.path(HOST_SECRET)).unwrap(), before);
    assert!(!site.path(destination).exists());
}

#[test]
fn refuses_to_replace_a_secret_owned_by_an_unloaded_split_file() {
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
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
    let before = fs::read(site.path(HOST_SECRET)).unwrap();
    let metadata = fs::read(site.path(META)).unwrap();
    let result = site.run(&[
        "import",
        second.path().to_str().unwrap(),
        "hosts/lab/b.rb",
        "--secret",
        "token",
    ]);
    failure(result, 4, &["token"]);
    assert_eq!(fs::read(site.path(HOST_SECRET)).unwrap(), before);
    assert_eq!(fs::read(site.path(META)).unwrap(), metadata);
    assert!(!site.path("hosts/lab/b.rb").exists());
}

#[test]
fn a_rejected_ruby_edit_releases_the_new_secret_name() {
    use dotm::secrets::workspace::{
        SecretItem, SecretWrite, authorized_recipients, write_secret_then,
    };
    let site = Workspace::new();
    site.key("host.id", HOST_KEY);
    success(site.set(&["--system"]));
    let original = fs::read(site.path(META)).unwrap();
    let ciphertext = fs::read(site.path(HOST_SECRET)).unwrap();
    let root = site.0.path();
    let item = SecretItem {
        name: "second".into(),
        user: None,
    };
    let mut evaluation = dotm::build::evaluate_for_import(root, "lab").unwrap();
    let recipients = authorized_recipients(root, &mut evaluation, &item).unwrap();
    let error = write_secret_then(
        root,
        &mut evaluation,
        &item,
        SecretWrite::Ciphertext {
            bytes: &ciphertext,
            recipients: &recipients,
            replace: false,
        },
        || Err(std::io::Error::other("destination changed")),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "destination changed");
    assert!(!site.path("hosts/lab/secrets/host/second.age").exists());
    assert_eq!(fs::read(site.path(META)).unwrap(), original);
    assert_eq!(fs::read(site.path(HOST_SECRET)).unwrap(), ciphertext);
}

#[test]
fn local_decrypt_edit_and_rekey_use_the_configured_identity() {
    let site = Workspace::new();
    site.key("custom.id", HOST_KEY);
    let identity = site.path("custom.id");
    site.ok(&["config", "set", "age_identity", identity.to_str().unwrap()]);
    success(site.set(&["--system"]));
    let decrypt = || site.ok(&["decrypt", HOST_SECRET]).stdout;
    assert_eq!(decrypt(), SECRET);

    let editor = site
        .command(&["secret", "edit", "--host", "lab", "--system", "token"])
        .env("VISUAL", "true")
        .output()
        .unwrap();
    success(editor);

    site.key("new.id", HOST_KEY);
    success(site.run(&["secret", "rekey", "--host", "lab", "--system", "token"]));
    assert!(!site.run(&["decrypt", HOST_SECRET]).status.success());
    assert_eq!(
        site.ok(&["decrypt", HOST_SECRET, "-i", "new.id"]).stdout,
        SECRET
    );
}
