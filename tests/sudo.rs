use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};

use dotm::apply;
use dotm::build::evaluate;
use dotm::bundle::{BlobContent, BlobData, Cache, VerifiedBundle, read_verified};
use dotm::state::StatePaths;
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";
const DIRECTORY: &str = "/etc/sudoers.d";
const DEFAULT_PATH: &str = "/etc/sudoers.d/50-dotm";
const HEADER: &str = "# Managed by dotm (builtin/system/sudo)";

fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn build(root: &Path) -> VerifiedBundle {
    let output = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap()
}

fn declaration<'a>(
    bundle: &'a VerifiedBundle,
    kind: &str,
    argument: &str,
) -> &'a dotm::build::Declaration<BlobContent> {
    bundle
        .manifest
        .declarations
        .iter()
        .find(|item| item.kind == kind && item.arguments == [json!(argument)])
        .unwrap_or_else(|| panic!("missing {kind} {argument}"))
}

fn rendered<'a>(root: &Path, bundle: &'a VerifiedBundle, path: &str) -> &'a str {
    let file = declaration(bundle, "file", path);
    let BlobData::Plain { blob } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain sudoers content");
    };
    let content = std::str::from_utf8(&bundle.blobs[blob]).unwrap();
    let mut check = tempfile::NamedTempFile::new_in(root).unwrap();
    check.write_all(content.as_bytes()).unwrap();
    fs::set_permissions(check.path(), fs::Permissions::from_mode(0o440)).unwrap();
    match Command::new("visudo").arg("-cf").arg(check.path()).output() {
        Ok(output) => assert!(
            output.status.success(),
            "{content}\n{}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => panic!("cannot run visudo: {error}"),
    }
    content
}

#[test]
fn sudo_declares_system_paths_package_permissions_and_validator() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    put(
        root,
        HOST,
        r#"use_module "system/sudo", rules: {wheel: {group: "wheel", nopasswd: true, commands: :all}}"#,
    );
    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["file_validate", "module_resource_resolution", "packages"]
    );
    assert_eq!(bundle.manifest.declarations.len(), 3);
    assert_eq!(declaration(&bundle, "packages", "sudo").target_user, None);
    for (kind, path, mode) in [
        ("directory", DIRECTORY, 0o750),
        ("file", DEFAULT_PATH, 0o440),
    ] {
        let item = declaration(&bundle, kind, path);
        assert_eq!(item.target_user, None);
        assert_eq!(item.attributes["owner"], "root");
        assert_eq!(item.attributes["group"], "root");
        assert_eq!(item.attributes["mode"], mode);
    }
    assert_eq!(
        declaration(&bundle, "file", DEFAULT_PATH).attributes["validate"],
        json!(["/usr/bin/visudo", "-cf", "%s"])
    );
    assert_eq!(
        rendered(root, &bundle, DEFAULT_PATH),
        format!("{HEADER}\n%wheel ALL=(ALL:ALL) NOPASSWD: ALL\n")
    );

    put(
        root,
        HOST,
        r#"use_module "system/sudo", dropin: "admin", package: nil, rules: {wheel: {group: "wheel", commands: :all}}"#,
    );
    let bundle = build(root);
    assert_eq!(bundle.manifest.declarations.len(), 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["file_validate", "module_resource_resolution"]
    );
    assert_eq!(
        rendered(root, &bundle, "/etc/sudoers.d/50-admin"),
        format!("{HEADER}\n%wheel ALL=(ALL:ALL) ALL\n")
    );
}

fn rejects(root: &Path, params: &str, expected: &str) {
    put(root, HOST, format!("use_module 'system/sudo', {params}\n"));
    let error = evaluate(root, "lab").unwrap_err().to_string();
    assert!(error.contains(expected), "{params}: {error}");
}

#[test]
fn sudo_rejects_bad_dropin_and_package_values() {
    let root = TempDir::new().unwrap();
    for dropin in ["50-dotm", "10admin"] {
        rejects(
            root.path(),
            &format!("dropin: {dropin:?}"),
            "must not include a numeric prefix",
        );
    }
    for dropin in [
        r#""dotm.conf""#,
        r#""dotm~""#,
        r#""a/b""#,
        r#""""#,
        r#""some name""#,
        r#""a\tb""#,
        "false",
        ":name",
    ] {
        rejects(root.path(), &format!("dropin: {dropin}"), "dropin");
    }
    rejects(root.path(), "package: 'sudo-rs'", "package");
}

#[test]
fn sudo_merges_features_and_applies_host_overrides_in_priority_order() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    put(
        root,
        "features/first.rb",
        r#"use_module "system/sudo",
          rules: {
            Wheel: {group: "wheel", commands: :all, priority: 40},
            hidden: {user: "alice", commands: :all},
            zulu: {user: "zulu", commands: :all, priority: 70}
          },
          defaults: {env_keep: ["TERM"], use_pty: true, timestamp_timeout: 10}"#,
    );
    put(
        root,
        "features/second.rb",
        r#"use_module "system/sudo",
          rules: {
            beta: {user: "beta", commands: :all, priority: 0},
            alpha: {user: "alpha", commands: :all, priority: 70}
          },
          defaults: {passwd_tries: 4}"#,
    );
    let features = "use_feature 'first'\nuse_feature 'second'\n";
    put(
        root,
        HOST,
        format!(
            r#"{features}use_module "system/sudo", package: nil,
                 rules: {{Wheel: {{group: "wheel", nopasswd: true, commands: :all}}, hidden: nil}},
                 defaults: {{env_keep: nil, use_pty: false}}"#
        ),
    );
    let bundle = build(root);
    assert_eq!(
        rendered(root, &bundle, DEFAULT_PATH),
        format!(
            "{HEADER}\nDefaults passwd_tries=4\nDefaults timestamp_timeout=10\nDefaults !use_pty\nbeta ALL=(ALL:ALL) ALL\n%wheel ALL=(ALL:ALL) NOPASSWD: ALL\nalpha ALL=(ALL:ALL) ALL\nzulu ALL=(ALL:ALL) ALL\n"
        )
    );
    put(
        root,
        HOST,
        format!(
            r#"{features}use_module "system/sudo", package: nil,
                 rules: {{Wheel: nil, hidden: nil, zulu: nil, beta: nil, alpha: nil}},
                 defaults: {{env_keep: nil, use_pty: nil, timestamp_timeout: nil, passwd_tries: nil}}"#
        ),
    );
    assert_eq!(
        rendered(root, &build(root), DEFAULT_PATH),
        format!("{HEADER}\n")
    );
}

#[test]
fn sudo_renders_defaults_lists_run_as_tags_and_command_arguments() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    put(
        root,
        HOST,
        r#"use_module "system/sudo",
          defaults: {USE_PTY: true, pwfeedback: false, insults: false, env_keep: ["TERM", "DISPLAY", "TERM"],
                     secure_path: "/usr/local/bin:/usr/bin", passwd_tries: 10, timestamp_timeout: -1},
          rules: {
            a: {user: ["alice", "bob", "alice"], hosts: ["alpha.example", "192.0.2.7", "alpha.example"],
                run_as: :all, nopasswd: true, setenv: true, noexec: true,
                commands: ["/usr/bin/id", {path: "/usr/bin/true", args: []},
                           {path: "/usr/bin/false", args: ""}, {path: "/usr/bin/whoami", args: nil},
                           {path: "/usr/bin/printf", args: ['a b', 'c,d', 'e:f', 'g=h', 'i\j', '#tag']}]},
            b: {group: ["wheel", "staff", "wheel"], run_as: "root", commands: :all},
            c: {user: "alice", run_as: {user: :all, group: "wheel"}, commands: :all},
            d: {user: "alice", run_as: {user: "root", group: :all}, commands: :all},
            e: {user: "alice", run_as: {"user" => "root"}, commands: :all},
            f: {user: "alice", run_as: {group: "staff"}, commands: :all},
            g: {user: "alice", hosts: "box.example", run_as: "root:wheel", commands: :all}
          }"#,
    );
    let bundle = build(root);
    let content = rendered(root, &bundle, DEFAULT_PATH);
    assert_eq!(
        content,
        concat!(
            "# Managed by dotm (builtin/system/sudo)\n",
            "Defaults env_keep += \"TERM DISPLAY\"\n",
            "Defaults !insults\n",
            "Defaults passwd_tries=10\n",
            "Defaults !pwfeedback\n",
            "Defaults secure_path=\"/usr/local/bin:/usr/bin\"\n",
            "Defaults timestamp_timeout=-1\n",
            "Defaults use_pty\n",
            "alice, bob alpha.example, 192.0.2.7=(ALL:ALL) NOPASSWD: SETENV: NOEXEC: /usr/bin/id, /usr/bin/true \"\", ",
            "/usr/bin/false \"\", /usr/bin/whoami, /usr/bin/printf a\\ b c\\,d e\\:f g\\=h i\\\\j \\#tag\n",
            "%wheel, %staff ALL=(root) ALL\n",
            "alice ALL=(ALL:wheel) ALL\n",
            "alice ALL=(root:ALL) ALL\n",
            "alice ALL=(root) ALL\n",
            "alice ALL=(:staff) ALL\n",
            "alice box.example=(root:wheel) ALL\n",
        )
    );
}

#[test]
fn sudo_renders_single_command_path_or_mapping() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    put(
        root,
        HOST,
        r#"use_module "system/sudo", rules: {
          single_path: {user: "alice", commands: "/usr/bin/id"},
          single_mapping: {user: "bob", commands: {path: "/usr/bin/echo", args: ["hello world"]}}
        }"#,
    );
    assert_eq!(
        rendered(root, &build(root), DEFAULT_PATH),
        format!(
            "{HEADER}\nbob ALL=(ALL:ALL) /usr/bin/echo hello\\ world\nalice ALL=(ALL:ALL) /usr/bin/id\n"
        )
    );
}

#[test]
fn sudo_rejects_invalid_rules_and_defaults() {
    let root = TempDir::new().unwrap();
    for (rule, expected) in [
        ("7", "must be a Hash"),
        ("{user: 'root', something: true, commands: :all}", "unknown"),
        ("{commands: :all}", "exactly one"),
        (
            "{user: 'alice', group: 'wheel', commands: :all}",
            "exactly one",
        ),
        ("{user: 'ALL', commands: :all}", "user"),
        ("{group: '%wheel', commands: :all}", "group"),
        ("{user: [], commands: :all}", "user"),
        (
            "{user: 'alice', hosts: 'bad host', commands: :all}",
            "hosts",
        ),
        ("{user: 'alice', hosts: 'ALL', commands: :all}", "hosts"),
        ("{user: 'alice', hosts: ['ALL'], commands: :all}", "hosts"),
        ("{user: 'alice', run_as: '', commands: :all}", "run_as"),
        ("{user: 'alice', run_as: 'root:', commands: :all}", "run_as"),
        ("{user: 'alice', run_as: 'ALL', commands: :all}", "run_as"),
        (
            "{user: 'alice', run_as: 'ALL:wheel', commands: :all}",
            "run_as",
        ),
        (
            "{user: 'alice', run_as: {user: 'ALL'}, commands: :all}",
            "run_as",
        ),
        (
            "{user: 'alice', run_as: {group: nil}, commands: :all}",
            "run_as",
        ),
        ("{user: 'alice', nopasswd: nil, commands: :all}", "nopasswd"),
        ("{user: 'alice', priority: 100, commands: :all}", "priority"),
        ("{user: 'alice'}", "commands"),
        ("{user: 'alice', commands: nil}", "commands"),
        ("{user: 'alice', commands: []}", "commands"),
        ("{user: 'alice', commands: 'ALL'}", "commands"),
        ("{user: 'alice', commands: ['ALL']}", "commands"),
        ("{user: 'alice', commands: ['bin/true']}", "absolute path"),
        ("{user: 'alice', commands: ['/bin/a,b']}", "absolute path"),
        ("{user: 'alice', commands: ['/bin/a#b']}", "absolute path"),
        ("{user: 'alice', commands: [{args: []}]}", "absolute path"),
        (
            "{user: 'alice', commands: [{path: '/bin/true', args: ['']}]}",
            "args",
        ),
        (
            r#"{user: 'alice', commands: [{path: '/bin/true', args: ["bad\narg"]}]}"#,
            "args",
        ),
    ] {
        rejects(root.path(), &format!("rules: {{entry: {rule}}}"), expected);
    }
    for (params, expected) in [
        ("rules: {Foo: nil, foo: nil}", "duplicate"),
        ("rules: {'bad.key' => nil}", "rule key"),
        ("defaults: {Env_Keep: nil, env_keep: nil}", "duplicate"),
        ("defaults: {unknown: true}", "unknown"),
        ("defaults: {env_keep: []}", "env_keep"),
        ("defaults: {env_keep: ['bad-name']}", "env_keep"),
        ("defaults: {timestamp_timeout: -2}", "timestamp_timeout"),
        ("defaults: {passwd_tries: 0}", "passwd_tries"),
        ("defaults: {passwd_tries: 11}", "passwd_tries"),
        ("defaults: {use_pty: 'true'}", "use_pty"),
        ("defaults: {secure_path: 'bin:/usr/bin'}", "secure_path"),
        ("defaults: {secure_path: '/bin:'}", "secure_path"),
        (r#"defaults: {secure_path: '/bin\\'}"#, "secure_path"),
        ("defaults: {secure_path: '/bin::/usr/bin'}", "secure_path"),
        ("defaults: {secure_path: '/usr/local bin'}", "secure_path"),
    ] {
        rejects(root.path(), params, expected);
    }
}

#[test]
fn sudo_runs_in_system_scope_even_under_for_user() {
    let root = TempDir::new().unwrap();
    for (source, warns) in [
        ("default_user 'alice'\nuse_module 'system/sudo'\n", false),
        (
            "default_user 'alice'\nfor_user('bob') { use_module 'system/sudo' }\n",
            true,
        ),
    ] {
        put(root.path(), HOST, source);
        let evaluated = evaluate(root.path(), "lab").unwrap();
        assert!(evaluated.inputs.reusable);
        assert_eq!(evaluated.declarations.len(), 3);
        assert!(
            evaluated
                .declarations
                .iter()
                .all(|item| item.target_user.is_none())
        );
        let log = String::from_utf8(evaluated.logs).unwrap();
        assert_eq!(log.contains("warning:"), warns, "{log}");
        if warns {
            assert!(
                log.contains("ignoring for_user \"bob\" and evaluating in system scope"),
                "{log}"
            );
        }
    }
}

fn state_at(root: &Path) -> StatePaths {
    let state = StatePaths {
        database: root.join("state.db"),
        apply_lock: root.join("apply.lock"),
    };
    fs::write(&state.database, []).unwrap();
    fs::write(&state.apply_lock, []).unwrap();
    state
}

fn assert_no_staged_files(root: &Path) {
    assert!(!fs::read_dir(root).unwrap().any(|item| {
        item.unwrap()
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".dotm-")
    }));
}

#[test]
fn sudo_appends_extra_config_and_validates_it_with_visudo() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    for extra in [
        r#""Defaults log_input\nDefaults log_output\n""#,
        r#"["Defaults log_input", "Defaults log_output"]"#,
    ] {
        put(
            root,
            HOST,
            format!(
                "use_module 'system/sudo', defaults: {{env_keep: 'TERM'}}, rules: {{alice: {{user: 'alice', hosts: :all, commands: :all}}}}, extra_config: {extra}"
            ),
        );
        assert_eq!(
            rendered(root, &build(root), DEFAULT_PATH),
            format!(
                "{HEADER}\nDefaults env_keep += \"TERM\"\nalice ALL=(ALL:ALL) ALL\nDefaults log_input\nDefaults log_output\n"
            )
        );
    }
    for extra in [
        r#""Defaults log_input\r""#,
        r#"["Defaults log_input\nDefaults log_output"]"#,
    ] {
        rejects(
            root,
            &format!("extra_config: {extra}"),
            "control characters",
        );
    }
}

#[test]
fn sudo_invalid_extra_config_preserves_the_original_file() {
    let Some(visudo) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("visudo"))
        .find(|path| path.is_absolute() && path.is_file())
    else {
        return;
    };
    let root = TempDir::new().unwrap();
    let root = root.path();
    let state = state_at(root);
    let target = root.join("sudoers");
    let original = b"Defaults use_pty\n";
    fs::write(&target, original).unwrap();
    let inode = fs::metadata(&target).unwrap().ino();
    put(
        root,
        HOST,
        r#"use_module 'system/sudo', package: nil, extra_config: "alice ALL=(root)""#,
    );
    let mut bundle = build(root);
    bundle
        .manifest
        .declarations
        .retain(|item| item.kind == "file");
    let [file] = bundle.manifest.declarations.as_mut_slice() else {
        panic!("expected one sudoers file");
    };
    assert_eq!(file.arguments, [json!(DEFAULT_PATH)]);
    assert_eq!(
        file.attributes["validate"],
        json!(["/usr/bin/visudo", "-cf", "%s"])
    );
    file.arguments[0] = json!(target);
    file.attributes.remove("owner");
    file.attributes.remove("group");
    file.attributes.get_mut("validate").unwrap()[0] = json!(visudo);

    let applied = apply::prepare(&bundle, &state, &root.join("machine.toml"))
        .unwrap()
        .execute();
    assert_eq!(applied.exit_code, 1, "{:?}", applied.plan);
    let [error] = applied.plan.errors.as_slice() else {
        panic!("{:?}", applied.plan);
    };
    assert!(error.message.contains("syntax error"), "{error}");
    assert!(applied.backups.is_empty() && !root.join("sudoers.bak").exists());
    assert_eq!(fs::read(&target).unwrap(), original);
    assert_eq!(fs::metadata(&target).unwrap().ino(), inode);
    assert_no_staged_files(root);
}

#[test]
fn file_validate_checks_staged_content_before_backup_and_publish() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let state = state_at(root);
    let path = root.join("config");
    let backup = root.join("config.bak");
    let marker = root.join("validated");
    let machine = root.join("machine.toml");
    fs::write(&path, b"original\n").unwrap();
    let original = fs::metadata(&path).unwrap();
    let script = r#"
case "$1" in "$2"/.dotm-*) ;; *) exit 90 ;; esac
[ "$1" = "$3" ] && [ "$4" = "literal=%s" ] && [ ! -e "$2/config.bak" ] || exit 91
IFS= read -r staged < "$1"
IFS= read -r original < "$2/config"
[ "$staged" = replacement ] && [ "$original" = original ] || exit 92
printf checked > "$2/validated"
"#;
    let command = json!([
        "/bin/sh",
        "-ec",
        script,
        "validator",
        "%s",
        root.to_str().unwrap(),
        "%s",
        "literal=%s"
    ]);
    put(
        root,
        HOST,
        format!(r#"file {path:?}, content: "replacement\n", mode: 0o440, validate: {command}"#),
    );
    let bundle = build(root);
    let prepared = apply::prepare(&bundle, &state, &machine).unwrap();
    assert_eq!(prepared.exit_code(), 0, "{:?}", prepared.plan());
    assert!(!marker.exists() && !backup.exists());
    assert_eq!(fs::metadata(&path).unwrap().ino(), original.ino());
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    assert_eq!(fs::read(&path).unwrap(), b"replacement\n");
    assert_eq!(fs::read(&backup).unwrap(), b"original\n");
    assert_eq!(fs::read(&marker).unwrap(), b"checked");
    let published = fs::metadata(&path).unwrap();
    assert_ne!(published.ino(), original.ino());
    assert_eq!(published.mode() & 0o777, 0o440);
    assert_no_staged_files(root);
}

#[test]
fn file_validate_failure_preserves_original_and_attribute_only_changes_skip_validation() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let path = root.join("config");
    fs::write(&path, b"original").unwrap();
    let original = fs::metadata(&path).unwrap();
    let validator = json!([
        "/bin/sh",
        "-c",
        "printf rejected; printf invalid >&2; exit 7",
        "validator",
        "%s"
    ]);
    put(
        root,
        HOST,
        format!("file {path:?}, content: 'replacement', validate: {validator}"),
    );
    let bundle = build(root);
    let applied = apply::prepare(&bundle, &state, &machine).unwrap().execute();
    assert_eq!(applied.exit_code, 1, "{:?}", applied.plan);
    let message = &applied.plan.errors[0].message;
    for expected in ["exit status: 7", "stdout: rejected", "stderr: invalid"] {
        assert!(message.contains(expected), "{message}");
    }
    assert!(applied.backups.is_empty() && !root.join("config.bak").exists());
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(fs::metadata(&path).unwrap().ino(), original.ino());
    assert_no_staged_files(root);

    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    put(
        root,
        HOST,
        format!("file {path:?}, content: 'original', mode: 0o440, validate: {validator}"),
    );
    let bundle = build(root);
    let applied = apply::prepare(&bundle, &state, &machine).unwrap().execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    let updated = fs::metadata(&path).unwrap();
    assert_eq!(updated.mode() & 0o777, 0o440);
    assert_eq!(updated.ino(), original.ino());
    assert_eq!(fs::read(&path).unwrap(), b"original");
}

#[test]
fn file_validate_sensitive_failures_redact_both_streams() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let state = state_at(root);
    let machine = root.join("machine.toml");
    let identity = root.join("host.key");
    let path = root.join("sensitive");
    let secret = "sudo-test-sensitive-marker";
    put(
        root,
        "hosts/lab/keys/host.pub",
        dotm::secrets::init(&identity).unwrap(),
    );
    put(
        root,
        "machine.toml",
        format!("host_age_identity = {identity:?}\n"),
    );
    put(root, HOST, "age_key\n");
    let mut child = Command::new(env!("CARGO_BIN_EXE_dotm"))
        .current_dir(root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["secret", "set", "--host", "lab", "--system", "token"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{secret}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let validator = json!([
        "/bin/sh",
        "-ec",
        "IFS= read -r token < \"$1\"; [ -n \"$token\" ]; printf 'private-stdout:%s' \"$token\"; printf 'private-stderr:%s' \"$token\" >&2; exit 9",
        "validator",
        "%s"
    ]);
    put(
        root,
        HOST,
        format!(
            "age_key\nfile {path:?}, content: secret('token'), mode: 0o600, validate: {validator}"
        ),
    );
    let bundle = build(root);
    let applied = apply::prepare(&bundle, &state, &machine).unwrap().execute();
    assert_eq!(applied.exit_code, 1);
    let message = &applied.plan.errors[0].message;
    assert!(message.contains("exit status: 9 (output redacted for sensitive file)"));
    for hidden in [secret, "private-stdout", "private-stderr"] {
        assert!(!message.contains(hidden));
    }
    assert!(!path.exists());
    assert_no_staged_files(root);
}

#[test]
fn file_validate_can_be_cleared_by_host_and_requires_manifest_capability() {
    let root = TempDir::new().unwrap();
    let root = root.path();
    let state = state_at(root);
    let path = root.join("config");
    put(
        root,
        "features/lower.rb",
        format!(
            r#"file {path:?}, content: "desired", validate: default(["/bin/sh", "-c", "exit 7", "validator", "%s"])"#
        ),
    );
    put(
        root,
        HOST,
        format!("use_feature 'lower'\nfile {path:?}, validate: nil"),
    );
    let mut bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(bundle.manifest.required_capabilities, ["file_validate"]);
    let machine = root.join("machine.toml");
    let prepared = apply::prepare(&bundle, &state, &machine).unwrap();
    assert!(prepared.plan().resources[0].desired.validate.is_none());
    let applied = prepared.execute();
    assert_eq!(applied.exit_code, 0, "{:?}", applied.plan);
    assert_eq!(fs::read(&path).unwrap(), b"desired");
    bundle.manifest.required_capabilities.clear();
    for version in [2, 1] {
        bundle.manifest.format_version = version;
        let manifest = serde_json::to_vec(&bundle.manifest).unwrap();
        let compressor = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
        let mut archive = tar::Builder::new(compressor);
        for (name, bytes) in std::iter::once(("manifest.json".to_owned(), manifest.as_slice()))
            .chain(
                bundle
                    .blobs
                    .iter()
                    .map(|(digest, bytes)| (format!("blobs/{digest}"), bytes.as_slice())),
            )
        {
            let mut header = tar::Header::new_ustar();
            header.set_size(bytes.len() as u64);
            archive.append_data(&mut header, name, bytes).unwrap();
        }
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let error = read_verified(&bytes, &digest).unwrap_err();
        assert_eq!(error.exit_code(), 4);
        assert!(
            error
                .to_string()
                .contains("inconsistent manifest capabilities"),
            "{error}"
        );
    }
}
