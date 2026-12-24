#[path = "support/workspace.rs"]
mod workspace;

use workspace::put;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn build_host(root: &Path, host: &str) -> Output {
    workspace::dotm(root)
        .args(["build", "--json", "--host", host])
        .output()
        .unwrap()
}

fn evaluation(workspace: &Path, host: &str) -> Value {
    let evaluation = dotm::build::evaluate(workspace, host).unwrap();
    serde_json::to_value(evaluation).unwrap()
}

#[test]
fn openssh_system_client_configures_shared_aliases() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"use_module "network/ssh", extra_config: "ServerAliveInterval 60"
use_feature "work"
use_feature "personal"
"#,
    );
    put(
        root,
        "features/work.rb",
        r#"use_module "network/ssh", hosts: {
  build: {hostname: "192.0.2.11", user: "ci", port: 2222, identity_file: "~/.ssh/work"},
  "192.0.2.11" => {hostname: "192.0.2.12", identity_file: "~/.ssh/numeric"}
}
"#,
    );
    put(
        root,
        "features/personal.rb",
        r#"use_module "network/ssh", hosts: {home: {hostname: "home.example.org"}}"#,
    );
    let result = evaluation(root, "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    let declarations = result["declarations"].as_array().unwrap();
    assert!(declarations.iter().any(|entry| {
        entry["kind"] == "packages"
            && entry["arguments"]
                .as_array()
                .is_some_and(|args| args.iter().any(|pkg| pkg == "openssh"))
    }));
    assert!(
        !declarations
            .iter()
            .any(|entry| entry["arguments"][0] == "~/.ssh/authorized_keys")
    );
    let config = declarations
        .iter()
        .find(|entry| entry["arguments"][0] == "/etc/ssh/ssh_config.d/50-dotm.conf")
        .unwrap();
    assert!(config["target_user"].is_null());
    assert_eq!(config["attributes"]["owner"], "root");
    assert_eq!(config["attributes"]["group"], "root");
    assert_eq!(
        config["attributes"]["validate"],
        serde_json::json!([
            "/usr/bin/ssh",
            "-G",
            "-o",
            "CanonicalizeHostname=no",
            "-F",
            "%s",
            "dotm-check.invalid"
        ])
    );
    assert_eq!(config["attributes"]["mode"], 0o644);
    let bytes = STANDARD
        .decode(config["content"]["bytes"].as_str().unwrap())
        .unwrap();
    assert!(bytes.starts_with(b"# Managed by dotm (builtin/network/ssh)\nMatch "));
    put(root, "ssh_config", bytes);

    for (alias, canonicalize, identity, host) in [
        ("build", "yes", "~/.ssh/work", "192.0.2.11"),
        ("BUILD", "no", "~/.ssh/work", "192.0.2.11"),
        ("192.0.2.11", "yes", "~/.ssh/numeric", "192.0.2.12"),
        ("home", "no", "~/.ssh/id_rsa", "home.example.org"),
        ("unlisted", "no", "~/.ssh/id_rsa", "unlisted"),
    ] {
        let output = Command::new("ssh")
            .args([
                "-G",
                "-o",
                &format!("CanonicalizeHostname={canonicalize}"),
                "-F",
            ])
            .arg(root.join("ssh_config"))
            .arg(alias)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        let config = String::from_utf8(output.stdout).unwrap();
        let identities: Vec<_> = config
            .lines()
            .filter_map(|line| line.strip_prefix("identityfile "))
            .collect();
        if identity == "~/.ssh/id_rsa" {
            assert!(identities.contains(&identity), "{alias}");
            assert!(config.lines().any(|line| line == "identitiesonly no"));
        } else {
            assert_eq!(identities, [identity], "{alias}");
            assert!(config.lines().any(|line| line == "identitiesonly yes"));
        }
        assert!(config.lines().any(|line| line == "serveraliveinterval 60"));
        assert!(
            config
                .lines()
                .any(|line| line == format!("hostname {host}"))
        );
        if alias.eq_ignore_ascii_case("build") {
            assert!(config.lines().any(|line| line == "port 2222"));
            assert!(config.lines().any(|line| line == "user ci"));
        }
    }
}

#[test]
fn openssh_identity_secret_keeps_evaluation_reusable() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"default_user "alice", identity_secret: "../secrets/alice.age"
account "bob", identity_secret: "@/secrets/bob.age", identity_file: "~/.ssh/id_work"
use_module "system/users", users: {carol: {identity_secret: "../secrets/carol.age"}}
"#,
    );
    let result = evaluation(root, "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    let declarations = result["declarations"].as_array().unwrap();
    for (user, path, secret) in [
        ("alice", "~/.ssh/id_rsa", "secrets/alice.age"),
        ("bob", "~/.ssh/id_work", "secrets/bob.age"),
        ("carol", "~/.ssh/id_rsa", "secrets/carol.age"),
    ] {
        let entry = |path: &str| {
            declarations
                .iter()
                .find(|entry| entry["target_user"] == user && entry["arguments"][0] == path)
                .unwrap()
        };
        assert_eq!(entry("~/.ssh")["attributes"]["mode"], 0o700);
        let key = entry(path);
        assert_eq!(key["attributes"]["mode"], 0o600);
        assert_eq!(key["content"]["fragments"][0]["item"]["name"], secret);
        assert!(key["content"]["bytes"].is_null());
    }
    assert!(!declarations.iter().any(|entry| {
        matches!(
            entry["arguments"][0].as_str(),
            Some("~/.ssh/config" | "/etc/ssh/ssh_config.d/50-dotm.conf")
        )
    }));
}

#[test]
fn account_identity_resolves_path_and_ciphertext_as_one_setting() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/keys.rb",
        r#"account target_user, identity_secret: "../secrets/old.age", identity_file: "~/.ssh/id_old""#,
    );
    put(
        root,
        "hosts/lab.rb",
        r#"default_user "alice", identity_secret: "unused.age"
default_user "bob", identity_secret: "@/secrets/bob.age"
use_feature "keys"
account "bob", identity_secret: "../secrets/bob.age"
"#,
    );
    let result = evaluation(root, "lab");
    let declarations = result["declarations"].as_array().unwrap();
    let keys: Vec<_> = declarations
        .iter()
        .filter(|entry| entry["kind"] == "file")
        .collect();
    let [key] = keys.as_slice() else {
        panic!("expected a single managed identity");
    };
    assert_eq!(key["target_user"], "bob");
    assert_eq!(key["arguments"][0], "~/.ssh/id_rsa");
    assert_eq!(
        key["content"]["fragments"][0]["item"]["name"],
        "secrets/bob.age"
    );

    put(
        root,
        "hosts/conflict.rb",
        r#"account "bob", identity_secret: "@/secrets/bob.age"
account "bob", identity_secret: "@/secrets/bob.age", identity_file: "~/.ssh/id_work"
"#,
    );
    let error = dotm::build::evaluate(root, "conflict")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("identity_secret: conflicting values"),
        "{error}"
    );
    assert!(error.contains("hosts/conflict.rb:1"), "{error}");
    assert!(error.contains("hosts/conflict.rb:2"), "{error}");
}

#[test]
fn openssh_modules_manage_plain_public_key_files_and_remain_reusable() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();

    // 1. The bare network/ssh module still declares packages "openssh" without touching ~/.ssh.
    put(root, "hosts/bare.rb", "use_module \"network/ssh\"\n");
    let bare = evaluation(root, "bare");
    assert_eq!(bare["inputs"]["reusable"], true);
    let bare_decls = bare["declarations"].as_array().unwrap();
    assert!(bare_decls.iter().any(|entry| {
        entry["kind"] == "packages"
            && entry["arguments"]
                .as_array()
                .is_some_and(|args| args.iter().any(|pkg| pkg == "openssh"))
    }));
    assert!(!bare_decls.iter().any(|entry| {
        matches!(
            entry["arguments"][0].as_str(),
            Some("~/.ssh" | "/etc/ssh/ssh_config.d/50-dotm.conf" | "~/.ssh/authorized_keys")
        )
    }));

    // 2. An explicitly empty authorization set manages a zero-byte file.
    put(
        root,
        "hosts/empty.rb",
        "default_user \"alice\", authorized_keys: []\n",
    );
    let empty = evaluation(root, "empty");
    assert_eq!(empty["inputs"]["reusable"], true);
    let empty_decls = empty["declarations"].as_array().unwrap();
    assert!(
        !empty_decls
            .iter()
            .any(|entry| { entry["kind"] == "packages" && entry["arguments"][0] == "openssh" })
    );
    let ssh_dir = empty_decls
        .iter()
        .find(|entry| entry["kind"] == "directory" && entry["arguments"][0] == "~/.ssh")
        .unwrap();
    assert_eq!(ssh_dir["attributes"]["mode"], 0o700);
    let empty_keys = empty_decls
        .iter()
        .find(|entry| entry["kind"] == "file" && entry["arguments"][0] == "~/.ssh/authorized_keys")
        .unwrap();
    assert_eq!(empty_keys["target_user"], "alice");
    assert_eq!(empty_keys["attributes"]["mode"], 0o600);
    assert_eq!(
        STANDARD
            .decode(empty_keys["content"]["bytes"].as_str().unwrap())
            .unwrap(),
        b""
    );
    assert!(
        !empty_decls
            .iter()
            .any(|entry| entry["arguments"][0] == "/etc/ssh/ssh_config.d/50-dotm.conf")
    );

    // 3. Account authorization coexists with feature-contributed system aliases.
    let key_path = root.join("id_ed25519");
    let generated = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key_path)
        .output()
        .unwrap();
    assert!(generated.status.success(), "{:?}", generated.stderr);
    let pub_key = fs::read_to_string(key_path.with_extension("pub"))
        .unwrap()
        .trim_end()
        .to_string();

    put(
        root,
        "features/client-hosts.rb",
        "use_module \"network/ssh\", hosts: {box: {hostname: \"box.example.org\"}}\n",
    );
    for keys in [
        format!("{pub_key:?}"),
        format!("[{pub_key:?}, {pub_key:?}]"),
    ] {
        put(
            root,
            "hosts/combined.rb",
            format!(
                "default_user \"alice\", authorized_keys: {keys}\nuse_feature \"client-hosts\"\nuse_module \"network/sshd\", authentication: :certificate, trusted_user_ca_keys: {keys}\n"
            ),
        );
        let combined = evaluation(root, "combined");
        assert_eq!(combined["inputs"]["reusable"], true);
        let declarations = combined["declarations"].as_array().unwrap();
        assert!(declarations.iter().any(|entry| entry["kind"] == "file"
            && entry["arguments"][0] == "/etc/ssh/ssh_config.d/50-dotm.conf"));
        for path in ["~/.ssh/authorized_keys", "/etc/ssh/dotm-user-ca-keys.pub"] {
            let keys = declarations
                .iter()
                .find(|entry| entry["kind"] == "file" && entry["arguments"][0] == path)
                .unwrap();
            let bytes = STANDARD
                .decode(keys["content"]["bytes"].as_str().unwrap())
                .unwrap();
            assert_eq!(String::from_utf8(bytes).unwrap(), format!("{pub_key}\n"));
        }
    }
}

#[test]
fn openssh_modules_append_extra_config_and_skip_packages() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let ssh_extra = "Host *\n  ServerAliveInterval 20\n";
    let sshd_extra = "AllowTcpForwarding no\nMaxSessions 4\n";
    for (ssh, sshd) in [
        (format!("{ssh_extra:?}"), format!("{sshd_extra:?}")),
        (
            r#"["Host *", "  ServerAliveInterval 20"]"#.to_owned(),
            r#"["AllowTcpForwarding no", "MaxSessions 4"]"#.to_owned(),
        ),
    ] {
        put(
            root,
            "hosts/lab.rb",
            format!(
                "default_user 'alice', nopasswd: false\nuse_module 'network/ssh', package: nil, extra_config: {ssh}\nuse_module 'network/sshd', package: nil, ports: 2222, extra_config: {sshd}\n"
            ),
        );
        let result = evaluation(root, "lab");
        assert_eq!(result["inputs"]["reusable"], true);
        let declarations = result["declarations"].as_array().unwrap();
        assert!(!declarations.iter().any(|entry| entry["kind"] == "packages"));
        let entry = |path: &str| {
            declarations
                .iter()
                .find(|entry| entry["arguments"][0] == path)
                .unwrap()
        };
        let content = |path| {
            let bytes = STANDARD
                .decode(entry(path)["content"]["bytes"].as_str().unwrap())
                .unwrap();
            String::from_utf8(bytes).unwrap()
        };
        assert_eq!(entry("/etc/ssh/ssh_config.d")["attributes"]["mode"], 0o755);
        assert_eq!(
            content("/etc/ssh/ssh_config.d/50-dotm.conf"),
            format!("# Managed by dotm (builtin/network/ssh)\nMatch all\n{ssh_extra}\nMatch all\n")
        );
        let config = content("/etc/ssh/sshd_config");
        assert!(config.starts_with("# Managed by dotm (builtin/network/sshd)\nPort 2222\n"));
        assert!(config.ends_with(&format!(
            "AuthorizedKeysFile .ssh/authorized_keys\n{sshd_extra}"
        )));
        let validator = r#"if [ ! -e /etc/ssh/ssh_host_ed25519_key ] &&
   [ ! -e /etc/ssh/ssh_host_rsa_key ] &&
   [ ! -e /etc/ssh/ssh_host_ecdsa_key ]; then
  dir=$(mktemp -d)
  trap 'rm -rf -- "$dir"' EXIT
  /usr/bin/ssh-keygen -q -t ed25519 -N "" -f "$dir/host_key"
  /usr/bin/sshd -t -f "$1" -o "HostKey=$dir/host_key"
  exit $?
fi
exec /usr/bin/sshd -t -f "$1"
"#;
        assert_eq!(
            entry("/etc/ssh/sshd_config")["attributes"]["validate"],
            serde_json::json!(["/bin/sh", "-ec", validator, "sh", "%s"])
        );
    }
}

#[test]
fn openssh_client_cancels_inherited_alias_and_appends_extra_config_after_sections() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/client-hosts.rb",
        r#"use_module "network/ssh", hosts: {gone: {hostname: "gone.example"}, Keep: {hostname: "keep.example"}}"#,
    );
    put(
        root,
        "hosts/lab.rb",
        r#"default_user "alice"
use_feature "client-hosts"
use_module "network/ssh", hosts: {gone: nil}, extra_config: ["Host *", "  ServerAliveInterval 20"]
"#,
    );
    let result = evaluation(root, "lab");
    let config = result["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["arguments"][0] == "/etc/ssh/ssh_config.d/50-dotm.conf")
        .unwrap();
    let bytes = STANDARD
        .decode(config["content"]["bytes"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "# Managed by dotm (builtin/network/ssh)\nMatch originalhost keep\n  HostName keep.example\n\nMatch all\nHost *\n  ServerAliveInterval 20\n\nMatch all\n"
    );
}

#[test]
fn openssh_modules_reject_wrong_scope_and_invalid_inputs_during_build() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (host, source, diagnostic) in [
        (
            "keys-scope",
            r#"use_module "network/ssh", authorized_keys: []"#,
            "Move user SSH keys",
        ),
        (
            "key-path-only",
            r#"account "alice", identity_file: "~/.ssh/id_ed25519""#,
            "identity_file requires identity_secret",
        ),
        (
            "ssh-match-exec",
            r#"use_module "network/ssh", extra_config: 'mAtCh=exec "true"'"#,
            "does not accept Include, Match or IgnoreUnknown",
        ),
        (
            "ssh-include",
            r#"use_module "network/ssh", extra_config: "  Include ./other.conf""#,
            "does not accept Include, Match or IgnoreUnknown",
        ),
        (
            "removed-ssh-client",
            "default_user \"alice\"\nuse_module \"ssh-client\"",
            "ssh-client",
        ),
        (
            "removed-ssh-authorized-keys",
            "default_user \"alice\"\nuse_module \"ssh-authorized-keys\", keys: []",
            "ssh-authorized-keys",
        ),
        (
            "legacy-keys-param",
            "default_user \"alice\"\nuse_module \"network/ssh\", keys: []",
            "keys",
        ),
        (
            "reserved-secret-target",
            "default_user \"alice\", identity_file: \"~/.ssh/authorized_keys\", identity_secret: \"@/secrets/login.age\"",
            "private-key file directly under ~/.ssh",
        ),
        (
            "bad-keys-type",
            "default_user \"alice\", authorized_keys: \"ssh-ed25519 AAAA\"",
            "authorized_keys entry 1 must be a single valid OpenSSH public-key line",
        ),
        (
            "port",
            r#"use_module "network/sshd", ports: [0]"#,
            "1..65535",
        ),
        (
            "port-count",
            r#"use_module "network/sshd", ports: [1, 2, 3, 4, 5, 6, 7, 8, 9]"#,
            "at most 8",
        ),
        (
            "mode",
            r#"use_module "network/sshd", authentication: :password"#,
            "authentication",
        ),
        (
            "ca",
            r#"use_module "network/sshd", authentication: :certificate"#,
            "trusted_user_ca_keys",
        ),
        (
            "bad-ca",
            r#"use_module "network/sshd", authentication: :certificate, trusted_user_ca_keys: ["ssh-ed25519 AAAA"]"#,
            "valid OpenSSH public-key line",
        ),
        (
            "ca-nil",
            r#"use_module "network/sshd", trusted_user_ca_keys: nil"#,
            "trusted_user_ca_keys requires authentication: :certificate",
        ),
        (
            "ca-empty",
            r#"use_module "network/sshd", authentication: :public_key, trusted_user_ca_keys: []"#,
            "trusted_user_ca_keys requires authentication: :certificate",
        ),
        (
            "ssh-package",
            "default_user 'alice'\nuse_module 'network/ssh', package: 'other'\n",
            "parameter :package",
        ),
        (
            "sshd-package",
            "use_module 'network/sshd', package: 'other'\n",
            "parameter :package",
        ),
        (
            "ssh-extra",
            "default_user 'alice'\nuse_module 'network/ssh', extra_config: \"Host *\\r\"\n",
            "extra_config contains invalid text or control characters",
        ),
        (
            "sshd-extra",
            "use_module 'network/sshd', extra_config: [\"MaxSessions 4\\nPasswordAuthentication yes\"]\n",
            "extra_config entries must be single lines without control characters",
        ),
        (
            "ssh-alias-duplicate",
            "default_user 'alice'\nuse_module 'network/ssh', hosts: {Box: nil, 'box' => {hostname: 'box.example'}}\n",
            "duplicate",
        ),
        (
            "inject",
            r#"default_user "alice"
use_module "network/ssh", hosts: {box: {hostname: "example.org\nProxyCommand false"}}
"#,
            "hostname",
        ),
        (
            "key-inject",
            r#"default_user "alice", authorized_keys: ["first\nsecond"]
"#,
            "authorized_keys",
        ),
    ] {
        put(root, &format!("hosts/{host}.rb"), source);
        let output = build_host(root, host);
        assert_eq!(output.status.code(), Some(2), "{host}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(diagnostic), "{host}: {stderr}");
    }
}

#[test]
fn openssh_authorized_keys_rejects_a_known_hosts_entry() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let key = root.join("key");
    let generated = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(generated.status.success(), "{:?}", generated.stderr);
    let key = fs::read_to_string(key.with_extension("pub")).unwrap();
    put(
        root,
        "hosts/lab.rb",
        format!(
            "default_user 'alice', authorized_keys: ['box.example.org {}']\n",
            key.trim_end()
        ),
    );
    let rejected = build_host(root, "lab");
    assert_eq!(rejected.status.code(), Some(2));
    let stderr = String::from_utf8(rejected.stderr).unwrap();
    assert!(
        stderr.contains("single valid OpenSSH public-key line"),
        "{stderr}"
    );
}

#[test]
fn sshd_uses_and_validates_the_resolved_port_list() {
    use dotm::build::{FileData, PortValue, evaluate};
    let root = tempfile::tempdir().unwrap();
    let host = root.path().join("hosts/lab.rb");
    fs::create_dir(host.parent().unwrap()).unwrap();
    fs::write(
        &host,
        "port :sshd, [2222, 22, 2222]\nuse_module 'network/sshd'",
    )
    .unwrap();
    let result = evaluate(root.path(), "lab").unwrap();
    assert!(result.inputs.reusable);
    let config = result
        .declarations
        .iter()
        .find(|d| d.arguments == ["/etc/ssh/sshd_config"])
        .unwrap();
    assert_eq!(
        config.attributes["package_config"],
        serde_json::json!({"package": "openssh", "service": "sshd.service"})
    );
    for attribute in ["owner", "group", "mode"] {
        assert!(!config.attributes.contains_key(attribute), "{attribute}");
    }
    let FileData::Plain { bytes } = &config.content.as_ref().unwrap().data else {
        panic!("expected sshd config");
    };
    assert!(String::from_utf8_lossy(bytes).contains("\nPort 22\nPort 2222\n"));
    assert_eq!(
        result.ports[0].value,
        PortValue::List {
            ports: vec![22, 2222]
        }
    );
    for (code, reason) in [
        (
            "port :sshd, (1..9).to_a\nuse_module 'network/sshd'",
            "at most 8",
        ),
        (
            "port :sshd, 2222\nuse_module 'network/sshd', ports: [22]",
            "claim and override conflict",
        ),
    ] {
        fs::write(&host, code).unwrap();
        let error = evaluate(root.path(), "lab").unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}
