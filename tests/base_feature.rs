use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use dotm::build::{Declaration, PortStatus, PortValue, evaluate};
use dotm::bundle::{BlobContent, BlobData, BundleInfo, VerifiedBundle, read_verified};
use serde_json::json;
use tempfile::TempDir;

const BASE: &str = r#"use_feature "builtin/base", hostname: "wks-lab", authorized_keys: File.read("keys/ssh/xingjian.pub").strip"#;

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn public_key(path: &Path) -> String {
    let identity = path.with_extension("");
    let generated = Command::new("ssh-keygen")
        .args([
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "base-feature-test",
            "-f",
        ])
        .arg(&identity)
        .output()
        .unwrap();
    assert!(generated.status.success(), "{generated:?}");
    fs::remove_file(identity).unwrap();
    fs::read_to_string(path).unwrap().trim_end().to_owned()
}

fn workspace() -> (TempDir, String) {
    let root = TempDir::new().unwrap();
    let keys = root.path().join("keys/ssh");
    fs::create_dir_all(&keys).unwrap();
    let key = public_key(&keys.join("xingjian.pub"));
    (root, key)
}

fn run(root: &Path, code: &str) -> Output {
    put(root, "hosts/lab.rb", code);
    Command::new(env!("CARGO_BIN_EXE_dotm"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join(".test-cache"))
        .args(["build", "--host", "lab", "--json"])
        .output()
        .unwrap()
}

fn bundle(root: &Path, code: &str) -> VerifiedBundle {
    let output = run(root, code);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let info: BundleInfo = serde_json::from_slice(&output.stdout).unwrap();
    read_verified(&fs::read(info.path).unwrap(), &info.sha256).unwrap()
}

fn reject(root: &Path, code: &str, diagnostic: &str) {
    let output = run(root, code);
    assert!(
        !output.status.success(),
        "build unexpectedly passed:\n{code}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(diagnostic), "{code}\n{stderr}");
}

fn declaration<'a>(
    bundle: &'a VerifiedBundle,
    kind: &str,
    arg: &str,
) -> &'a Declaration<BlobContent> {
    let mut matches = bundle
        .manifest
        .declarations
        .iter()
        .filter(|decl| decl.kind == kind && decl.arguments.first() == Some(&json!(arg)));
    let item = matches
        .next()
        .unwrap_or_else(|| panic!("missing {kind} {arg}"));
    assert!(matches.next().is_none(), "duplicate {kind} {arg}");
    item
}

fn login_shell<'a>(bundle: &'a VerifiedBundle, user: &str) -> &'a Declaration<BlobContent> {
    let mut matches = bundle
        .manifest
        .declarations
        .iter()
        .filter(|item| item.kind == "login_shell");
    let shell = matches.next().expect("missing login shell");
    assert!(matches.next().is_none(), "duplicate login shell");
    assert_eq!(shell.target_user.as_deref(), Some(user));
    shell
}

fn file_text<'a>(bundle: &'a VerifiedBundle, path: &str) -> &'a str {
    let content = declaration(bundle, "file", path).content.as_ref().unwrap();
    let BlobData::Plain { blob } = &content.data else {
        panic!("expected a plain file at {path}");
    };
    std::str::from_utf8(&bundle.blobs[blob]).unwrap()
}

#[test]
fn default_feature_matches_the_five_explicit_module_calls() {
    let (root, _) = workspace();
    let root = root.path();
    let from_feature = bundle(root, &format!("default_user 'xingjian'\n{BASE}"));
    let standalone = bundle(
        root,
        r#"default_user "xingjian"
use_module "system/base", hostname: "wks-lab", timezone: "Asia/Shanghai",
  locale: { lang: "en_US.UTF-8" }, locale_gen: "en_US.UTF-8"
use_module "system/users", users: { xingjian: { uid: 1000, home: "/home/xingjian", groups: %w[wheel dotm] } }
use_module "shell/fish", as_login_shell: true
use_module "network/ssh", authorized_keys: File.read("keys/ssh/xingjian.pub").strip
use_module "network/sshd", ports: 22, authentication: :public_key,
  extra_config: ["PermitRootLogin no", "AllowUsers xingjian dotm-deploy"]
"#,
    );
    let comparable = |bundle: &VerifiedBundle| {
        let mut declarations = bundle
            .manifest
            .declarations
            .iter()
            .map(|item| {
                json!({
                    "kind": item.kind,
                    "arguments": item.arguments,
                    "attributes": item.attributes,
                    "target_user": item.target_user,
                    "source": item.source,
                    "content": item.content,
                })
                .to_string()
            })
            .collect::<Vec<_>>();
        declarations.sort_unstable();
        declarations
    };
    assert_eq!(comparable(&from_feature), comparable(&standalone));
    assert_eq!(from_feature.blobs, standalone.blobs);
    assert_eq!(
        from_feature.manifest.required_capabilities,
        standalone.manifest.required_capabilities
    );
}

#[test]
fn customizes_base_resources_and_deduplicates_keys_ports_and_users() {
    let (root, key) = workspace();
    let root = root.path();
    let second_key = public_key(&root.join("keys/ssh/other.pub"));
    let built = bundle(
        root,
        &format!(
            r#"default_user "someone"
for_user "alice" do
  use_feature "builtin/base", hostname: "wks-dev", timezone: "Europe/Berlin", locale: "de_DE.UTF-8",
    uid: 1001, home: "/srv/home/alice", groups: "wheel", as_login_shell: false,
    authorized_keys: ["{key}", "{second_key}", "{key}"], ssh_ports: [2223, 2222, 2222],
    ssh_extra_users: %w[operator alice operator]
end"#
        ),
    );
    let evaluated = evaluate(root, "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    assert_eq!(evaluated.ports[0].name, "sshd");
    assert_eq!(evaluated.ports[0].status, PortStatus::Active);
    assert_eq!(
        evaluated.ports[0].value,
        PortValue::List {
            ports: vec![2222, 2223]
        }
    );

    assert!(file_text(&built, "/etc/hostname").ends_with("\nwks-dev\n"));
    let zone = declaration(&built, "symlink", "/etc/localtime");
    assert_eq!(zone.attributes["to"], "/usr/share/zoneinfo/Europe/Berlin");
    assert!(file_text(&built, "/etc/locale.conf").ends_with("\nLANG=de_DE.UTF-8\n"));
    assert!(file_text(&built, "/etc/locale.gen").ends_with("\nde_DE.UTF-8 UTF-8\n"));

    let account = declaration(&built, "ensure_user", "alice");
    assert_eq!(
        json!(account.attributes),
        json!({"groups": ["wheel"], "home": "/srv/home/alice", "uid": 1001})
    );
    assert!(account.target_user.is_none());
    let shell = login_shell(&built, "alice");
    assert_eq!(
        shell.attributes["shell"],
        json!({"$dotm": "default", "value": null})
    );

    let keys = declaration(&built, "file", "~/.ssh/authorized_keys");
    assert_eq!(keys.target_user.as_deref(), Some("alice"));
    assert_eq!(keys.attributes["mode"], 0o600);
    assert_eq!(
        file_text(&built, "~/.ssh/authorized_keys"),
        format!("{key}\n{second_key}\n")
    );

    let sshd = declaration(&built, "file", "/etc/ssh/sshd_config");
    assert!(sshd.target_user.is_none());
    assert!(sshd.attributes.contains_key("validate"));
    let config = file_text(&built, "/etc/ssh/sshd_config");
    assert!(config.contains("\nPort 2222\nPort 2223\n"));
    assert!(config.contains("\nAuthenticationMethods publickey\n"));
    assert!(config.contains("\nPasswordAuthentication no\n"));
    assert!(config.ends_with("\nPermitRootLogin no\nAllowUsers alice operator\n"));
}

#[test]
fn can_use_the_host_port_table_without_extra_accounts_or_account_defaults() {
    let (root, _) = workspace();
    let built = bundle(
        root.path(),
        &format!(
            "default_user 'xingjian'\nport :sshd, 2201\n{BASE}, uid: nil, groups: nil, ssh_extra_users: []"
        ),
    );
    let account = declaration(&built, "ensure_user", "xingjian");
    assert_eq!(json!(account.attributes), json!({"home": "/home/xingjian"}));
    let config = file_text(&built, "/etc/ssh/sshd_config");
    assert!(config.contains("\nPort 2201\n"));
    assert!(config.ends_with("\nAllowUsers xingjian\n"));
}

#[test]
fn host_resolves_conflicts_with_other_features_sharing_the_modules() {
    let (root, _) = workspace();
    let root = root.path();
    put(
        root,
        "features/shared.rb",
        r#"use_module "shell/fish", as_login_shell: false, env: {EDITOR: "hx"}"#,
    );
    let host = format!("default_user 'xingjian'\n{BASE}\nuse_feature 'shared'");
    reject(root, &host, "conflicting parameter :as_login_shell");
    let built = bundle(
        root,
        &format!(
            r#"{host}
use_module "shell/fish", as_login_shell: true, package: nil
use_module "system/users", users: {{ "xingjian" => {{ uid: 1500, home: "/srv/home/xingjian" }} }}
"#
        ),
    );
    let shell = login_shell(&built, "xingjian");
    assert_eq!(shell.attributes["shell"]["value"]["path"], "/usr/bin/fish");
    let account = declaration(&built, "ensure_user", "xingjian");
    assert_eq!(
        json!(account.attributes),
        json!({"home": "/srv/home/xingjian", "uid": 1500})
    );
    assert!(file_text(&built, "~/.config/fish/conf.d/50-dotm.fish").contains("EDITOR 'hx'"));
}

#[test]
fn rejects_missing_required_parameters_and_invalid_access_policy_inputs() {
    let (root, _) = workspace();
    let root = root.path();
    reject(root, BASE, "requires a target user");
    for (code, diagnostic) in [
        (format!("default_user 'root'\n{BASE}"), "root"),
        (
            format!("default_user 'bad user'\n{BASE}"),
            "Unix account name",
        ),
        (
            r#"default_user "alice"
use_feature "builtin/base", authorized_keys: []"#
                .to_owned(),
            "missing required feature parameter :hostname",
        ),
        (
            r#"default_user "alice"
use_feature "builtin/base", hostname: "wks-lab""#
                .to_owned(),
            "missing required feature parameter :authorized_keys",
        ),
        (
            r#"default_user "alice"
use_feature "builtin/base", hostname: "wks-lab", authorized_keys: []"#
                .to_owned(),
            "authorized_keys must not be empty",
        ),
        (
            r#"default_user "alice"
use_feature "builtin/base", hostname: "wks-lab", authorized_keys: "ssh-ed25519 AAAA""#
                .to_owned(),
            "valid OpenSSH public-key line",
        ),
        (
            format!("default_user 'alice'\n{BASE}, ssh_extra_users: ['alice@*']"),
            "ssh_extra_users entry 1 must be a Unix account name",
        ),
        (
            format!("default_user 'alice'\n{BASE}, ssh_ports: 0"),
            "1..65535",
        ),
    ] {
        reject(root, &code, diagnostic);
    }
}
