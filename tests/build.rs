#[path = "support/build_report.rs"]
mod build_report;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn put(workspace: &Path, path: &str, content: impl AsRef<[u8]>) {
    let path = workspace.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn build(workspace: &Path, hosts: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(workspace)
        .env("XDG_CACHE_HOME", workspace.join(".test-cache"))
        .env("RUBYOPT", "-rdoes_not_exist")
        .env("GEM_HOME", "/invalid-gem-home")
        .env("GEM_PATH", "/invalid-gem-path")
        .env("BUNDLE_GEMFILE", "/invalid-gemfile")
        .env("BUNDLE_DOTM_TEST", "also-scrubbed")
        .args(["build", "--json"]);
    for host in hosts {
        command.args(["--host", host]);
    }
    command.output().unwrap()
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

    // 1. Bare builtin/ssh still declares packages "openssh" without touching ~/.ssh.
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
        let output = build(root, &[host]);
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
    let rejected = build(root, &["lab"]);
    assert_eq!(rejected.status.code(), Some(2));
    let stderr = String::from_utf8(rejected.stderr).unwrap();
    assert!(
        stderr.contains("single valid OpenSSH public-key line"),
        "{stderr}"
    );
}

#[test]
fn renders_mixed_entrypoints_for_each_user_and_tracks_inputs() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let host = "default_user 'alice'\nuse_feature 'parent', greeting: 'hello'\nfor_user 'bob' do\n  use_feature 'parent', greeting: 'bye'\nend\n";
    let parent =
        "param :greeting, required: true\nuse_feature 'demo', greeting: params[:greeting]\n";
    let demo = "param :greeting, required: true\ndirectory '~/.config/dotm-demo', mode: 0o700\nfile '~/.config/dotm-demo/config', content: template('config.erb'), mode: 0o600\nfile '~/.local/bin/demo', source: 'demo.bin'\nsymlink '~/.local/bin/alias', to: 'demo'\n";
    let erb = "host=<%= host_id %>\nuser=<%= target_user %>\ngreeting=<%= params[:greeting] %>\n";
    put(root, "hosts/lab.rb", host);
    put(root, "features/parent/feature.rb", parent);
    put(root, "features/demo.rb", demo);
    put(root, "features/demo/config.erb", erb);
    put(root, "features/demo/demo.bin", [0, 255, 10]);
    put(
        root,
        "features/demo/imports.rb",
        "raise 'obsolete include loaded'\n",
    );

    let result = evaluation(root, "lab");
    assert_eq!(result["host"], "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    let declarations: Vec<_> = result["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|decl| !decl["feature_calls"].as_array().unwrap().is_empty())
        .collect();
    assert_eq!(declarations.len(), 8);
    for (offset, user, greeting) in [(0, "alice", "hello"), (4, "bob", "bye")] {
        let file = &declarations[offset + 1];
        assert_eq!(file["kind"], "file");
        assert_eq!(file["target_user"], user);
        assert_eq!(
            file["source"],
            serde_json::json!({"path":"features/demo.rb","line":3})
        );
        assert_eq!(file["feature_calls"][0]["name"], "parent");
        assert_eq!(
            file["feature_calls"][1]["site"]["path"],
            "features/parent/feature.rb"
        );
        assert_eq!(file["attributes"]["mode"], 0o600);
        assert_eq!(
            file["content"]["origin"],
            serde_json::json!({"kind":"template","path":"features/demo/config.erb"}),
        );
        use base64::{Engine, engine::general_purpose::STANDARD};
        let bytes = STANDARD
            .decode(file["content"]["bytes"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            bytes,
            format!("host=lab\nuser={user}\ngreeting={greeting}\n").as_bytes()
        );
        assert_eq!(declarations[offset + 2]["content"]["bytes"], "AP8K");
        assert_eq!(declarations[offset + 3]["attributes"]["to"], "demo");
    }
    assert!(
        declarations[1]["feature_calls"][0]["order"].as_u64()
            < declarations[5]["feature_calls"][0]["order"].as_u64()
    );
    assert_eq!(
        result["inputs"]["read_files"]["features/demo/demo.bin"],
        "712450d3c4a79eea9509e75dc1dacdeff58034df538536cfae2da882bd8a0c50",
    );
    for missing in [
        "hosts/lab/host.rb",
        "features/demo/feature.rb",
        "features/parent.rb",
    ] {
        assert!(
            result["inputs"]["missing_paths"]
                .as_array()
                .unwrap()
                .contains(&Value::from(missing))
        );
    }

    fs::rename(root.join("hosts/lab.rb"), {
        fs::create_dir_all(root.join("hosts/lab")).unwrap();
        root.join("hosts/lab/host.rb")
    })
    .unwrap();
    fs::rename(
        root.join("features/demo.rb"),
        root.join("features/demo/feature.rb"),
    )
    .unwrap();
    let migrated = evaluation(root, "lab");
    assert_eq!(migrated["host"], result["host"]);
    for (before, after) in declarations
        .iter()
        .zip(migrated["declarations"].as_array().unwrap())
    {
        for field in ["kind", "target_user", "arguments", "attributes", "content"] {
            assert_eq!(before[field], after[field]);
        }
    }
    assert_ne!(migrated["inputs"], result["inputs"]);
}

#[test]
fn separates_ruby_logs_and_scrubs_environment_for_each_host() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let script = "raise 'gems enabled' if defined?(Gem)\nraise 'environment leaked' if ENV.keys.any? { |key| %w[RUBYOPT GEM_HOME GEM_PATH].include?(key) || key.start_with?('BUNDLE_') }\nraise 'Ruby was reused' if defined?($dotm_test_evaluated)\n$dotm_test_evaluated = true\nputs \"puts #{host_id}\"\nSTDOUT.puts \"STDOUT #{host_id}\"\nwarn \"warn #{host_id}\"\npackages 'git'\n";
    put(root, "hosts/lab.rb", script);
    put(root, "hosts/other/host.rb", script);
    let output = build(root, &["lab", "other"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let report = build_report::report(&output);
    let results = report["hosts"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    for (i, host) in ["lab", "other"].into_iter().enumerate() {
        assert_eq!(results[i]["host"], host);
        let info: dotm::bundle::BundleInfo = serde_json::from_value(results[i].clone()).unwrap();
        let bytes = fs::read(info.path).unwrap();
        let bundle = dotm::bundle::read_verified(&bytes, &info.sha256).unwrap();
        assert_eq!(bundle.manifest.declarations[0].arguments[0], "git");
        for prefix in ["puts", "STDOUT", "warn"] {
            assert!(stderr.contains(&format!("{prefix} {host}")));
        }
    }
}

#[test]
fn reports_ruby_errors_with_host_and_source_and_continues_other_hosts() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/duplicate.rb", "");
    put(root, "hosts/duplicate/host.rb", "");
    put(root, "hosts/missing.rb", "use_feature 'required'\n");
    put(
        root,
        "features/required.rb",
        "param :value, required: true\n",
    );
    put(root, "hosts/cycle.rb", "use_feature 'a'\n");
    put(root, "features/a.rb", "use_feature 'b'\n");
    put(root, "features/b/feature.rb", "use_feature 'a'\n");
    put(
        root,
        "hosts/no-user.rb",
        "file '~/.config/demo', content: 'hello'\n",
    );
    put(root, "hosts/feature-duplicate.rb", "use_feature 'a'\n");
    put(
        root,
        "hosts/good.rb",
        "file '/tmp/hello', content: 'hello'\n",
    );

    for (host, expected) in [
        (
            "duplicate",
            vec!["hosts/duplicate.rb", "hosts/duplicate/host.rb"],
        ),
        (
            "missing",
            vec!["features/required.rb:1", "hosts/missing.rb:1", "value"],
        ),
        (
            "cycle",
            vec![
                "hosts/cycle.rb:1",
                "features/a.rb:1",
                "features/b/feature.rb:1",
                "cycle",
            ],
        ),
        ("no-user", vec!["hosts/no-user.rb:1", "target user"]),
    ] {
        let output = build(root, &[host, "good"]);
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(host), "{stderr}");
        for part in expected {
            assert!(stderr.contains(part), "missing {part:?}: {stderr}");
        }
        let report = build_report::report(&output);
        assert_eq!(report["hosts"][0]["host"], host);
        assert_eq!(report["hosts"][0]["exit_code"], 2);
        assert_eq!(report["hosts"][1]["host"], "good");
        assert_eq!(report["hosts"][1]["exit_code"], 0);
    }

    put(root, "features/a/feature.rb", "");
    let output = build(root, &["feature-duplicate"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    for part in [
        "feature-duplicate",
        "features/a.rb",
        "features/a/feature.rb",
        "hosts/feature-duplicate.rb:1",
    ] {
        assert!(stderr.contains(part), "missing {part:?}: {stderr}");
    }
}

#[test]
fn looks_up_host_entries_without_treating_resource_directories_as_entries() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab/config.erb", "hello");
    let missing = dotm::build::find_host_entry(root, "lab")
        .unwrap_err()
        .to_string();
    for path in ["hosts/lab.rb", "hosts/lab/host.rb"] {
        assert!(missing.contains(path), "{missing}");
    }

    put(
        root,
        "hosts/lab.rb",
        "file '/tmp/demo', content: template('config.erb')",
    );
    let entry = dotm::build::find_host_entry(root, "lab").unwrap();
    assert_eq!(entry.path, "hosts/lab.rb");
    let result = evaluation(root, "lab");
    assert_eq!(result["declarations"][0]["source"]["path"], entry.path);
    let missing_paths = result["inputs"]["missing_paths"].as_array().unwrap();
    assert!(missing_paths.iter().any(|path| path == "hosts/lab/host.rb"));
    assert!(
        missing_paths
            .iter()
            .any(|path| path == "hosts/lab/disks.rb")
    );

    put(root, "hosts/lab/host.rb", "");
    let duplicate = dotm::build::find_host_entry(root, "lab")
        .unwrap_err()
        .to_string();
    let output = build(root, &["lab"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        format!("错误: {duplicate}")
    );
}

#[test]
fn reports_template_errors_at_the_template_and_declaration() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "file '/tmp/demo', content: template('config.erb')\n",
    );
    put(
        root,
        "hosts/lab/config.erb",
        "first line\n<%= raise 'template failed' %>\n",
    );

    let output = build(root, &["lab"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    for part in [
        "host \"lab\"",
        "template failed",
        "hosts/lab/config.erb:2",
        "hosts/lab.rb:1",
    ] {
        assert!(stderr.contains(part), "missing {part:?}: {stderr}");
    }
}

#[test]
fn applies_parameter_defaults_and_preserves_content_and_attribute_priorities() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "use_feature 'demo'\n");
    put(
        root,
        "features/demo.rb",
        "param :greeting, default: 'hello'\nfile '/tmp/demo', content: default(template('config.erb').strip), mode: force(0o600)\n",
    );
    put(
        root,
        "features/demo/config.erb",
        " <%= params[:greeting] %> \n",
    );

    let result = evaluation(root, "lab");
    let file = &result["declarations"][0];
    assert_eq!(file["content"]["bytes"], "aGVsbG8=");
    assert_eq!(file["content"]["priority"], "default");
    assert_eq!(
        file["attributes"]["mode"],
        serde_json::json!({"$dotm":"force","value":0o600})
    );
}

#[test]
fn core_dsl_resolves_parameter_values_and_explicit_presence() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"use_feature "demo", maybe: nil
use_module "@/demo", role: :server, entries: {host: true}
"#,
    );
    let params = r#"param :role, default: :client, values: [:server, :client]
param :maybe, default: "fallback", values: ["fallback", nil]
param :omitted, values: [nil]
"#;
    put(
        root,
        "features/demo.rb",
        format!(
            r#"{params}
use_module "@/demo", maybe: nil, role: :other, entries: {{feature: true}}
file "/tmp/feature", content: template("params.erb")
"#
        ),
    );
    put(
        root,
        "modules/demo.rb",
        format!(
            r#"{params}
param :entries, merge: :by_key, default: {{}}, values: [{{feature: true, host: true}}]
raise "entries were not provided" unless param_provided?(:entries)
systemd do
  raise "maybe was not provided" unless param_provided?(:maybe)
  service "demo.service" do
    description validate.hostname(params[:role].to_s, "role")
    exec_start ["/bin/true"]
  end
end
file "/tmp/module", content: template("params.erb")
"#
        ),
    );
    for kind in ["features", "modules"] {
        put(
            root,
            &format!("{kind}/demo/params.erb"),
            r#"<%= json_content({role: params[:role].to_s, provided: [
  param_provided?(:role), param_provided?(:maybe), param_provided?(:omitted)
], maybe: params[:maybe], port: validate.port(22, "port")}) %>"#,
        );
    }

    let result = evaluation(root, "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    for (kind, role, supplied) in [("feature", "client", false), ("module", "server", true)] {
        let file = result["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["arguments"][0] == format!("/tmp/{kind}"))
            .unwrap();
        let bytes = STANDARD
            .decode(file["content"]["bytes"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            serde_json::json!({"role": role, "provided": [supplied, true, false], "maybe": null, "port": 22})
        );
    }

    for (kind, host_call) in [
        ("features", "use_feature 'demo'"),
        ("modules", "use_module '@/demo'"),
    ] {
        for (parameters, script, expected) in [
            ("", "param :role, values: []", "nonempty array"),
            ("", "param :role, values: :client", "nonempty array"),
            ("", "param :role, values: nil", "nonempty array"),
            (
                "",
                "param :role, default: :other, values: [:server, :client]",
                "[:server, :client]",
            ),
            (
                ", role: :other",
                "param :role, values: [:server, :client]",
                "[:server, :client]",
            ),
            (", role: 1.0", "param :role, values: [1]", "[1]"),
            ("", "param_provided?(:role)", "declared parameter"),
            (
                "",
                "param :role; param_provided?('role')",
                "declared parameter",
            ),
        ] {
            put(root, "hosts/lab.rb", format!("{host_call}{parameters}\n"));
            put(root, &format!("{kind}/demo.rb"), script);
            let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
            assert!(
                error.contains("role") && error.contains(expected),
                "{error}"
            );
        }
    }
}

#[test]
fn core_dsl_validates_values_with_entry_labels() {
    let workspace = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r##"v = validate
%w[192.0.2.1 2001:db8::1].each { |addr| raise unless v.ip(addr, "ip") == addr }
%w[example.org localhost 192.0.2.1 2001:db8::1].each { |name| raise unless v.hostname(name, "host") == name }
raise unless v.domain("A-1.example.org", "domain") == "A-1.example.org"
raise unless v.unix_name("_daemon-1$", "user") == "_daemon-1$"
name = +"nested/app.token.age"
raise unless v.secret_name(name, "secret").equal?(name)
raise unless v.bool(true, "enabled") && v.bool(false, "enabled") == false
raise unless v.enum(:server, [:server, :client], "role") == :server
raise unless v.enum(1, [1], "count") == 1 && v.enum(1.0, [1.0], "ratio") == 1.0
raise unless v.list(65535, "ports", allow_single: true) { |n, label| v.port(n, label) } == [65535]
raise unless v.list([65535, 1, 65535], "ports") == [65535, 1]
raise unless v.list([1, 1], "ports", uniq: false) == [1, 1]
raise unless v.list([], "ports", allow_empty: true) == []
raise unless v.mapping({"a" => nil, b: 1}, [:a, :b], "map", required: [:a]) == {a: nil, b: 1}
raise unless v.keyed_entries({Host: nil, "Other" => 1}, "hosts") == {"host" => nil, "other" => 1}
raise unless v.keyed_entries({Host: nil, "host" => 1}, "hosts", case_insensitive: false) == {"Host" => nil, "host" => 1}
raise unless v.extra_lines(nil) == [] && v.extra_lines("") == []
raise unless v.extra_lines("one\n\n") == ["one", ""] && v.extra_lines("\n") == [""]
raise unless v.extra_lines(["one\ttwo", ""]) == ["one\ttwo", ""]
raise unless v.extra_json({removed: nil, children: [{b: [nil, true, false, 1, 1.5, "ok"]}]}) ==
  {"children" => [{"b" => [nil, true, false, 1, 1.5, "ok"]}]}

reject = lambda do |label, &check|
  begin
    check.call
  rescue Dotm::EvaluationError => error
    raise unless error.message.include?(label)
    next
  end
  raise "accepted invalid #{label}"
end
[0, 65_536, 1.0, "22"].each { |port| reject.call("listen port") { v.port(port, "listen port") } }
["", " 192.0.2.1", "192.0.2.1/24", "fe80::1%eth0", "300.0.2.1", "[::1]", nil].each do |addr|
  reject.call("listen IP") { v.ip(addr, "listen IP") }
end
["", "a b", "a\tb", "a\0b", "a/b", "a\\b", "[::1]", "a%b", "example.org:443", "#abc", 1].each do |host|
  reject.call("peer host") { v.hostname(host, "peer host") }
end
["-a.example", "a-.example", "a..example", "example.", "例子.org", 1].each do |domain|
  reject.call("peer domain") { v.domain(domain, "peer domain") }
end
["Root", "9user", "user$$", "user.name", :user].each do |user|
  reject.call("account name") { v.unix_name(user, "account name") }
end
["", ".", "..", "a/b", "a\0", "@//x.age", "a\n.age", "a\r.age", :secret].each do |name|
  reject.call("secret entry") { v.secret_name(name, "secret entry") }
end
reject.call("enabled flag") { v.bool(1, "enabled flag") }
reject.call("enabled flag") { v.bool(nil, "enabled flag") }
reject.call("service role") { v.enum("server", [:server], "service role") }
reject.call("service role") { v.enum(:server, [], "service role") }
reject.call("service role") { v.enum(:server, :server, "service role") }
reject.call("count") { v.enum(1.0, [1], "count") }
reject.call("port list") { v.list(nil, "port list", allow_single: true) }
reject.call("port list") { v.list(22, "port list") }
reject.call("port list") { v.list([], "port list") }
reject.call("ports entry 2") { v.list([1, 0], "ports") { |n, label| v.port(n, label) } }
[{a: 1, "a" => 2}, {"c" => 1}, {1 => 2}, [], {b: 1}].each do |map|
  reject.call("settings map") { v.mapping(map, [:a, :b], "settings map", required: [:a]) }
end
[{Host: 1, "host" => 2}, {host: 1, "host" => nil}, {1 => 2}, []].each do |map|
  reject.call("host entries") { v.keyed_entries(map, "host entries") }
end
["bad\r\n", "bad\0", "bad\u0085", ["two\nlines"], ["bad\x7f"], ["bad\u0085"], [1], 1].each do |lines|
  reject.call("extra_config") { v.extra_lines(lines) }
end
[nil, {a: nil, "a" => 1}, {a: [{b: 1, "b" => 2}]}, {a: {1 => 2}}, {1 => 2}, {a: "\xff".b},
 {a: Float::INFINITY}, {a: Float::NAN}, {a: Object.new}, {a: secret("@/secrets/token.age", format: :json_string)}].each do |json|
  reject.call("extra settings") { v.extra_json(json, "extra settings") }
end
cycle = []
cycle << cycle
reject.call("extra settings") { v.extra_json({cycle: cycle}, "extra settings") }
"##,
    );
    let result = evaluation(workspace.path(), "lab");
    assert_eq!(result["inputs"]["reusable"], true);
}

#[test]
fn core_dsl_checks_openssh_wire_keys_with_or_without_ssh_keygen() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn wire(fields: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in fields {
            bytes.extend_from_slice(&u32::try_from(field.len()).unwrap().to_be_bytes());
            bytes.extend_from_slice(field);
        }
        bytes
    }

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let bin = TempDir::new().unwrap();
    let path = bin.path();
    let ruby = Command::new("ruby")
        .args(["--disable-gems", "-rrbconfig", "-e", "puts RbConfig.ruby"])
        .env_remove("RUBYOPT")
        .output()
        .unwrap();
    assert!(ruby.status.success(), "{:?}", ruby.stderr);
    symlink(
        String::from_utf8(ruby.stdout).unwrap().trim(),
        path.join("ruby"),
    )
    .unwrap();
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);

    let build_in_path = || {
        Command::new(env!("CARGO_BIN_EXE_dotm"))
            .current_dir(root)
            .env("PATH", path)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .args(["build", "--host", "lab"])
            .output()
            .unwrap()
    };
    let write_key = |key: &str| {
        put(
            root,
            "hosts/lab.rb",
            format!(
                "key = {key:?}\nraise unless validate.openssh_public_key(key, 'host key').equal?(key)\n"
            ),
        );
    };
    let check = |key: &str| {
        write_key(key);
        build_in_path()
    };
    let cache_index = || -> Value {
        serde_json::from_slice(&fs::read(root.join("cache/dotm/bundles/index.json")).unwrap())
            .unwrap()
    };

    let edwards_point = STANDARD
        .decode("oxPHwVvGPdfiAQwwlgE7MGQXNxj42mQie6ZKOVCDYgg=")
        .unwrap();
    let ed25519 = wire(&[b"ssh-ed25519", &edwards_point]);
    let rsa_modulus = STANDARD.decode(concat!(
        "AL2l7vj059LNfOMwQqnTaqK2mmaBuxZqfHr3rW7+x9tMN+SWRtFcze9x/uVgCWVOVfuwf4EjLN8M1G53",
        "B9UubWnlvM7w8vXQ6M5UeoaAxW0lq76PZwAc3vBy/2aDH0HEzSVhAeu3wIjCqzuVJomGWx3TLxCeKyfoTLrl5Uth721z"
    )).unwrap();
    let mut modulus = [0xff; 65];
    modulus[0] = 0;
    let rsa = wire(&[b"ssh-rsa", &[1, 0, 1], &rsa_modulus]);
    let point = STANDARD
        .decode("BGsX0fLhLEJH+Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT+NC4v4af5uO5+tKfA+eFivOM1drMV7Oy7ZAaDe/UfU=")
        .unwrap();
    let point384 = STANDARD
        .decode(concat!(
            "BKqHyiK+iwU3jrHHHvMgrXRuHTtii6ebmFn3QeCCVCo4VQLyXb9VKWw6VF44cnYK",
            "tzYX3kqWJixvXZ6Yv5KS3Cn49B29KJoUfOnaMRO18LjACmCxzh1+gZ16Qx18kOoOXw=="
        ))
        .unwrap();
    let point521 = STANDARD.decode(concat!(
        "BADGhY4GtwQE6c2ePstmI5W0QpxkgTkFP7Uh+CivYGtNPbqhS1537+dZKP4dwSei/",
        "6jeM0izwYVqQpv5fn4xwuW9ZgEYOSlqeJo7wARcil+0LH0b2Zj1RElXm0RoF6+9Fyc+ZiyX7nKZXvQmQMVQuQE/rQdhNTxwhqJywkCIvpR2n9FmUA=="
    )).unwrap();
    let curves = [
        ("ecdsa-sha2-nistp256", "nistp256", &point),
        ("ecdsa-sha2-nistp384", "nistp384", &point384),
        ("ecdsa-sha2-nistp521", "nistp521", &point521),
    ];
    let mut valid = vec![
        ("ssh-ed25519", ed25519.clone()),
        ("ssh-rsa", rsa),
        ("ssh-rsa", wire(&[b"ssh-rsa", &[1, 0, 1], &modulus])),
        ("ssh-dss", wire(&[b"ssh-dss", &[1], &[2], &[3], &[4]])),
        (
            "sk-ssh-ed25519@openssh.com",
            wire(&[b"sk-ssh-ed25519@openssh.com", &edwards_point, b"ssh:"]),
        ),
        (
            "sk-ecdsa-sha2-nistp256@openssh.com",
            wire(&[
                b"sk-ecdsa-sha2-nistp256@openssh.com",
                b"nistp256",
                &point,
                b"ssh:",
            ]),
        ),
    ];
    for (kind, curve, point) in curves {
        valid.push((kind, wire(&[kind.as_bytes(), curve.as_bytes(), point])));
    }
    let mut script = String::new();
    for (kind, bytes) in valid {
        let key = format!("{kind} {}\tpublic key", STANDARD.encode(bytes));
        script.push_str(&format!(
            "key = {key:?}\nraise unless validate.openssh_public_key(key, {kind:?}).equal?(key)\n"
        ));
    }
    put(root, "hosts/lab.rb", script);
    let output = build_in_path();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(cache_index()["entries"][0]["inputs"]["reusable"], false);
    let mut trailing = ed25519.clone();
    trailing.push(0);
    let mut oversized = ed25519.clone();
    oversized[15..19].fill(0xff);
    let mut malformed = vec![
        ("ssh-ed25519", ed25519[..ed25519.len() - 1].to_vec()),
        ("ssh-ed25519", oversized),
        ("ssh-ed25519", trailing),
        ("ssh-ed25519-cert-v01@openssh.com", ed25519.clone()),
        ("ssh-rsa", ed25519.clone()),
        ("ssh-rsa", wire(&[b"ssh-rsa", &[0, 1], &modulus])),
        ("ssh-rsa", wire(&[b"ssh-rsa", &[0x80], &modulus])),
        ("ssh-rsa", wire(&[b"ssh-rsa", &[0], &modulus])),
        ("ssh-rsa", wire(&[b"ssh-rsa", &[1], &[0x7f; 64]])),
        ("ssh-dss", wire(&[b"ssh-dss", &[1], &[2], &[3], &[]])),
        (
            "ecdsa-sha2-nistp256",
            wire(&[b"ecdsa-sha2-nistp256", b"nistp384", &point]),
        ),
        (
            "ecdsa-sha2-nistp256",
            wire(&[b"ecdsa-sha2-nistp256", b"nistp256", &point[..64]]),
        ),
        (
            "ecdsa-sha2-nistp256",
            wire(&[b"ecdsa-sha2-nistp256", b"nistp256", &[2; 65]]),
        ),
        (
            "sk-ssh-ed25519@openssh.com",
            wire(&[b"sk-ssh-ed25519@openssh.com", &[7; 32], b""]),
        ),
        (
            "sk-ssh-ed25519@openssh.com",
            wire(&[b"sk-ssh-ed25519@openssh.com", &edwards_point, b"ssh:\0abc"]),
        ),
    ];
    for (kind, curve, point) in curves {
        let mut off_curve = point.to_vec();
        *off_curve.last_mut().unwrap() ^= 1;
        let mut out_of_range = point.to_vec();
        let coordinate_size = (point.len() - 1) / 2;
        out_of_range[1..=coordinate_size].fill(0xff);
        malformed.push((kind, wire(&[kind.as_bytes(), curve.as_bytes(), &off_curve])));
        malformed.push((
            kind,
            wire(&[kind.as_bytes(), curve.as_bytes(), &out_of_range]),
        ));
    }
    for (kind, bytes) in malformed {
        let key = format!("{kind} {}", STANDARD.encode(bytes));
        let output = check(&key);
        assert!(!output.status.success(), "accepted {key}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("host key"),
            "{output:?}"
        );
    }
    let encoded = STANDARD.encode(ed25519);
    let invalid_lines = [
        format!("ssh-ed25519 {encoded}="),
        format!("ssh-ed25519 {}!", &encoded[..encoded.len() - 1]),
        format!("ssh-ed25519 {encoded}\n"),
        format!("ssh-ed25519 {encoded}\r"),
        format!("ssh-ed25519 {encoded} \0"),
        format!("ssh-ed25519-cert-v01@openssh.com {encoded}"),
        format!("ssh-mldsa44-ed25519-cert {encoded}"),
        "ssh-dss AAAAB3NzaC1kc3MAAAABAQAAAAECAAAAAQMAAAABBB==".into(),
    ];
    for key in &invalid_lines {
        let output = check(key);
        assert!(!output.status.success(), "accepted {key:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("host key"),
            "{output:?}"
        );
    }

    let key = format!("ssh-ed25519 {encoded}");
    write_key(&key);
    assert_eq!(evaluation(root, "lab")["inputs"]["reusable"], true);
    let output = build_in_path();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        cache_index()["entries"].as_array().unwrap().last().unwrap()["inputs"]["reusable"],
        false
    );

    put(path, "ssh-keygen", "#!/bin/sh\nexit 1\n");
    fs::set_permissions(path.join("ssh-keygen"), fs::Permissions::from_mode(0o755)).unwrap();
    let output = build_in_path();
    assert!(
        !output.status.success(),
        "reused the fallback build: {output:?}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("host key"),
        "{output:?}"
    );

    let hybrid_type = "ssh-mldsa44-ed25519";
    let hybrid_key = format!(
        "{hybrid_type} {}",
        STANDARD.encode(wire(&[hybrid_type.as_bytes()]))
    );
    put(
        path,
        "ssh-keygen",
        format!(
            "#!/bin/sh\n[ \"$*\" = '-l -f -' ] && IFS= read -r key && [ \"$key\" = '{hybrid_key}' ]\n"
        ),
    );
    let output = check(&hybrid_key);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        cache_index()["entries"].as_array().unwrap().last().unwrap()["inputs"]["reusable"],
        true
    );

    put(path, "ssh-keygen", "#!/bin/sh\nexit 0\n");
    for key in &invalid_lines {
        let output = check(key);
        assert!(!output.status.success(), "accepted {key:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("host key"),
            "{output:?}"
        );
    }

    put(
        root,
        "hosts/lab.rb",
        format!("validate.openssh_public_key({key:?}, 'host key')\nENV['DOTM_TEST_INPUT']\n"),
    );
    assert_eq!(evaluation(root, "lab")["inputs"]["reusable"], false);
}

#[test]
fn core_dsl_renders_sorted_json_and_preserves_json_string_secrets() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"object = {z: {}, a: {c: [1, true], b: []}, t: false, n: "old"}
overlay = {"a" => {"c" => [2], d: "x\n\""}, t: {b: 8.5}, n: nil}
rendered = json_content(object, merge: overlay)
raise unless rendered == json_content(object.to_a.reverse.to_h, merge: overlay.to_a.reverse.to_h)
raise unless json_content([{}, []]) == "[\n  {},\n  []\n]\n"
raise unless json_content({"é".encode("ISO-8859-1") => 1}, merge: {"é" => 2}) == "{\n  \"é\": 2\n}\n"
file "/tmp/plain", content: rendered
file "/tmp/sensitive", mode: 0o600, content: json_content({z: []}, merge: {
  a: [secret("@/secrets/token.age", format: :json_string)]
})
"#,
    );
    let result = evaluation(root, "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    let plain = &result["declarations"][0]["content"];
    assert_eq!(
        STANDARD.decode(plain["bytes"].as_str().unwrap()).unwrap(),
        b"{\n  \"a\": {\n    \"b\": [],\n    \"c\": [\n      2\n    ],\n    \"d\": \"x\\n\\\"\"\n  },\n  \"n\": null,\n  \"t\": {\n    \"b\": 8.5\n  },\n  \"z\": {}\n}\n"
    );
    let fragments = result["declarations"][1]["content"]["fragments"]
        .as_array()
        .unwrap();
    assert_eq!(fragments.len(), 3);
    assert_eq!(
        STANDARD
            .decode(fragments[0]["bytes"].as_str().unwrap())
            .unwrap(),
        b"{\n  \"a\": [\n    "
    );
    assert_eq!(fragments[1]["kind"], "secret");
    assert_eq!(fragments[1]["item"]["name"], "secrets/token.age");
    assert_eq!(fragments[1]["format"], "json_string");
    assert_eq!(
        STANDARD
            .decode(fragments[2]["bytes"].as_str().unwrap())
            .unwrap(),
        b"\n  ],\n  \"z\": []\n}\n"
    );

    for (expression, expected) in [
        (
            "json_content({token: secret('@/secrets/token.age')})",
            "format: :json_string",
        ),
        (
            "json_content([concat(secret('@/secrets/token.age', format: :json_string))])",
            "opaque",
        ),
        ("json_content({}, merge: [])", "Hash"),
        ("json_content([], merge: {})", "Hash"),
        ("json_content({a: 1, 'a' => 2})", "duplicate"),
        (
            r#"json_content({"é" => 1, "é".encode("ISO-8859-1") => 2})"#,
            "duplicate",
        ),
        ("json_content({a: Float::NAN})", "finite"),
        (
            "cycle = {}; cycle[:link] = cycle; json_content(cycle)",
            "circular",
        ),
    ] {
        put(root, "hosts/lab.rb", expression);
        let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{expression}: {error}");
    }
}

#[test]
fn core_dsl_limits_json_to_64_container_levels() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let nested = "nested = 64.times.reduce(nil) { |value| [value] }\n";
    put(
        root,
        "hosts/lab.rb",
        format!("{nested}json_content(nested)\nvalidate.extra_json({{a: nested.first}})\n"),
    );
    let output = build(root, &["lab"]);
    assert!(output.status.success(), "{output:?}");
    for (expression, label) in [
        ("json_content([nested])", "json_content"),
        ("json_content({}, merge: {a: nested})", "json_content merge"),
        ("validate.extra_json({a: nested}, 'overlay')", "overlay"),
    ] {
        put(root, "hosts/lab.rb", format!("{nested}{expression}\n"));
        let output = build(root, &["lab"]);
        assert!(!output.status.success(), "{expression}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(&format!("{label} exceeds maximum nesting depth (64)"))
                && !stderr.contains("SystemStackError"),
            "{stderr}"
        );
    }
}

#[test]
fn marks_untracked_ruby_reads_as_uncacheable() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "file '/tmp/demo', content: File.read('value')\n",
    );
    put(root, "value", "first");
    let first = evaluation(root, "lab");
    put(root, "value", "second");
    let second = evaluation(root, "lab");

    assert_ne!(
        first["declarations"][0]["content"],
        second["declarations"][0]["content"]
    );
    assert_eq!(first["inputs"]["reusable"], false);
    assert_eq!(second["inputs"]["reusable"], false);

    for script in [
        "file '/tmp/demo', content: IO.binread('value')",
        "file '/tmp/demo', content: File.open('value', &:read)",
        "require 'time'; file '/tmp/demo', content: 'hi'",
        "system('true', exception: true); file '/tmp/demo', content: 'hi'",
        "file '/tmp/demo', content: template('config.erb')",
    ] {
        put(root, "hosts/lab.rb", script);
        put(root, "hosts/lab/config.erb", "<%= File.read('value') %>");
        let result = evaluation(root, "lab");
        assert_eq!(result["inputs"]["reusable"], false, "{script}");
    }
}

#[test]
fn snapshots_feature_names_at_each_call() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "name = +'demo'; use_feature name; name.replace('other')\n",
    );
    put(root, "features/demo.rb", "packages 'git'\n");

    let result = evaluation(root, "lab");
    let declaration = &result["declarations"][0];
    assert_eq!(declaration["source"]["path"], "features/demo.rb");
    assert_eq!(declaration["feature_calls"][0]["name"], "demo");
}

#[test]
fn split_sources_follow_the_declaration_across_callers() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "use_feature 'first'\nuse_feature 'second'\n",
    );
    put(
        root,
        "features/first.rb",
        "instance_eval(File.read('common/shared.rb'), 'common/shared.rb', 1)\n",
    );
    put(
        root,
        "features/second/feature.rb",
        "path = File.expand_path('common/shared.rb')\ninstance_eval(File.read(path), path, 1)\n",
    );
    put(
        root,
        "common/shared.rb",
        "file '/etc/demo', source: 'value.bin'\n",
    );
    put(root, "common/value.bin", b"shared");
    let result = evaluation(root, "lab");
    let declarations = result["declarations"].as_array().unwrap();
    assert_eq!(declarations.len(), 2);
    for decl in declarations {
        assert_eq!(decl["content"]["origin"]["path"], "common/value.bin");
        assert_eq!(decl["source"]["path"], "common/shared.rb");
    }
}

#[test]
fn recursive_directory_expands_deterministic_candidates_with_context() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "for_user('alice') { use_feature 'demo' }",
    );
    put(
        root,
        "features/demo.rb",
        "directory force('~/app'), source: default('tree'), mode: 0o701, owner: force('alice'), group: 'users'",
    );
    let tree = root.join("features/demo/tree");
    put(&tree, ".bytes", [0, 255, 0]);
    fs::set_permissions(tree.join(".bytes"), fs::Permissions::from_mode(0o630)).unwrap();
    fs::create_dir(tree.join("empty")).unwrap();
    fs::set_permissions(tree.join("empty"), fs::Permissions::from_mode(0o710)).unwrap();
    symlink("../missing", tree.join("link")).unwrap();
    let result = evaluation(root, "lab");
    let decls = result["declarations"].as_array().unwrap();
    assert_eq!(decls.len(), 4);
    for (decl, suffix) in decls.iter().zip(["", "/.bytes", "/empty", "/link"]) {
        assert_eq!(
            decl["arguments"][0],
            serde_json::json!({"$dotm":"force", "value": format!("~/app{suffix}")})
        );
        assert_eq!(decl["target_user"], "alice");
        assert_eq!(decl["attributes"]["owner"]["$dotm"], "force");
        assert_eq!(decl["attributes"]["group"]["value"], "users");
        assert_eq!(decl["feature_calls"][0]["name"], "demo");
        assert_eq!(
            decl["source"],
            serde_json::json!({"path":"features/demo.rb","line":1})
        );
    }
    assert_eq!(decls[0]["attributes"]["mode"]["value"], 0o701);
    assert_eq!(decls[1]["content"]["bytes"], "AP8A");
    assert_eq!(decls[1]["content"]["priority"], "default");
    assert_eq!(
        decls[1]["content"]["origin"]["path"],
        "features/demo/tree/.bytes"
    );
    assert_eq!(decls[1]["attributes"]["mode"]["value"], 0o644);
    assert_eq!(decls[2]["attributes"]["mode"]["value"], 0o755);
    assert_eq!(decls[3]["attributes"]["to"]["value"], "../missing");
    assert_eq!(decls[3]["attributes"]["to"]["$dotm"], "default");
    assert!(decls[3]["attributes"].get("mode").is_none());
}

#[test]
fn recursive_directory_skips_only_empty_keep_files_and_normalizes_modes() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "directory '/etc/demo', source: 'tree', file_mode: 0o640",
    );
    let tree = root.join("hosts/lab/tree");
    put(&tree, "empty/.keep", "");
    put(&tree, "content/.keep", "actual content");
    put(&tree, "executable", "script");
    fs::set_permissions(tree.join("executable"), fs::Permissions::from_mode(0o751)).unwrap();
    fs::create_dir(tree.join("links")).unwrap();
    symlink("../executable", tree.join("links/.keep")).unwrap();

    let result = evaluation(root, "lab");
    let declarations = result["declarations"].as_array().unwrap();
    let at = |suffix: &str| {
        declarations
            .iter()
            .find(|declaration| declaration["arguments"][0] == format!("/etc/demo{suffix}"))
            .unwrap()
    };
    assert_eq!(at("/empty")["attributes"]["mode"]["value"], 0o755);
    assert_eq!(at("/executable")["attributes"]["mode"]["value"], 0o640);
    assert_eq!(at("/content/.keep")["kind"], "file");
    assert_eq!(at("/links/.keep")["kind"], "symlink");
    assert!(
        declarations
            .iter()
            .all(|item| item["arguments"][0] != "/etc/demo/empty/.keep")
    );
    assert!(
        declarations
            .iter()
            .all(|item| item["attributes"].get("file_mode").is_none())
    );

    let inspected = dotm::build::evaluate_for_import(root, "lab").unwrap();
    assert!(inspected.inputs.matches_workspace(root));
    for declaration in inspected.declarations {
        if let Some(content) = declaration.content {
            assert!(
                matches!(content.data, dotm::build::FileData::Plain { bytes } if bytes.is_empty())
            );
        }
    }
}

#[test]
fn recursive_directory_rejects_legacy_metadata_with_migration_path() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab/tree/file", "content");
    for (options, legacy) in [
        ("", "tree.dotm-tree.json"),
        (", metadata: 'old.json'", "old.json"),
    ] {
        put(
            root,
            "hosts/lab.rb",
            format!("directory '/etc/demo', source: 'tree'{options}"),
        );
        put(root, &format!("hosts/lab/{legacy}"), "{}");
        let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(
            error.contains(legacy) && error.contains("migrate"),
            "{error}"
        );
    }
}

#[test]
fn recursive_directory_rejects_symlink_roots_ancestors_and_special_entries() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let outside = TempDir::new().unwrap();
    fs::create_dir(outside.path().join("child")).unwrap();
    fs::create_dir_all(root.join("hosts/lab")).unwrap();
    symlink(outside.path(), root.join("hosts/lab/link")).unwrap();
    for source in ["link", "link/child"] {
        put(
            root,
            "hosts/lab.rb",
            format!("directory '/demo', source: '{source}'"),
        );
        assert!(dotm::build::evaluate(root, "lab").is_err(), "{source}");
    }
    put(root, "hosts/lab.rb", "directory '/demo', source: 'tree'");
    fs::create_dir(root.join("hosts/lab/tree")).unwrap();
    let _socket = UnixListener::bind(root.join("hosts/lab/tree/socket")).unwrap();
    let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    assert!(
        error.contains("socket") && error.contains("hosts/lab.rb:1"),
        "{error}"
    );
}

#[test]
fn import_inspects_a_tree_before_its_first_copy_and_never_reads_payloads() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "directory '/etc/demo', source: 'tree'",
    );
    let inspected = dotm::build::evaluate_for_import(root, "lab").unwrap();
    assert_eq!(inspected.declarations[0].kind, "directory");
    assert!(dotm::build::evaluate(root, "lab").is_err());
    put(root, "hosts/lab/tree/unreadable", "opaque");
    fs::set_permissions(
        root.join("hosts/lab/tree/unreadable"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let inspected = dotm::build::evaluate_for_import(root, "lab").unwrap();
    assert_eq!(inspected.declarations.len(), 2);
    assert!(inspected.inputs.matches_workspace(root));
}

#[test]
fn modules_merge_diamond_calls_once_per_host_and_user() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let host = "default_user 'alice'\nuse_feature 'dev'\nuse_feature 'ops'\nuse_module '@/leaf', editor: 'hx', aliases: {st: 'host'}\nfor_user('bob') { use_module '@/leaf', email: 'bob' }";
    put(root, "hosts/one.rb", host);
    put(
        root,
        "hosts/two.rb",
        "default_user 'alice'\nuse_module '@/leaf', email: 'other'",
    );
    put(
        root,
        "features/dev.rb",
        "use_module '@/left', email: 'alice'",
    );
    put(root, "features/ops.rb", "use_module '@/right'");
    put(
        root,
        "modules/left.rb",
        "param :email, required: true\nuse_module '@/leaf', email: params[:email], editor: 'vim', aliases: {st: 'dev'}",
    );
    put(
        root,
        "modules/right/module.rb",
        "use_module('@/leaf', editor: 'nvim', aliases: {lg: 'ops', st: 'ops'})",
    );
    put(
        root,
        "modules/leaf.rb",
        "param :email, required: true\nparam :editor, default: 'ed'\nparam :aliases, merge: :by_key, default: {}\nfile '~/.demo', content: template('config.erb')",
    );
    put(
        root,
        "modules/leaf/config.erb",
        "<%= params[:email] %> <%= params[:editor] %> <%= params[:aliases].keys.join(',') %> <%= params[:aliases][:st] %>",
    );
    let first = evaluation(root, "one");
    let declarations: Vec<_> = first["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "file")
        .collect();
    assert_eq!(declarations.len(), 2);
    let alice = declarations
        .iter()
        .find(|row| row["kind"] == "file" && row["target_user"] == "alice")
        .unwrap();
    assert_eq!(alice["content"]["bytes"], "YWxpY2UgaHggbGcsc3QgaG9zdA==");
    assert_eq!(alice["module_origin"]["calls"].as_array().unwrap().len(), 3);
    assert_eq!(
        first["inputs"]["missing_paths"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| *p == "modules/leaf/module.rb")
            .count(),
        1
    );
    put(
        root,
        "hosts/one.rb",
        host.replace(
            "use_feature 'dev'\nuse_feature 'ops'",
            "use_feature 'ops'\nuse_feature 'dev'",
        ),
    );
    let reordered = evaluation(root, "one");
    let reordered_alice = reordered["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "file" && row["target_user"] == "alice")
        .unwrap();
    assert_eq!(alice["content"], reordered_alice["content"]);
    let second = evaluation(root, "two");
    let second_files: Vec<_> = second["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "file")
        .collect();
    assert_eq!(second_files.len(), 1);
    assert_eq!(second_files[0]["content"]["bytes"], "b3RoZXIgZWQgIA==");
}

#[test]
fn module_diagnostics_locate_conflicts_and_cycles() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "use_feature 'a'\nuse_feature 'b'");
    put(root, "features/a.rb", "use_module '@/leaf', value: 'a'");
    put(root, "features/b.rb", "use_module '@/leaf', value: 'b'");
    put(root, "modules/leaf.rb", "param :value");
    let problem = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    for expected in ["value", "features/a.rb:1", "features/b.rb:1"] {
        assert!(problem.contains(expected), "{problem}");
    }
    put(root, "modules/leaf.rb", "use_module '@/back'");
    put(root, "modules/back.rb", "use_module '@/leaf'");
    let problem = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    for expected in ["cycle", "modules/leaf.rb:1", "modules/back.rb:1"] {
        assert!(problem.contains(expected), "{problem}");
    }
}

#[test]
fn rejects_ambiguous_module_entries_and_invalid_dependency_declarations() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "use_module '@/one'");
    put(root, "modules/other.rb", "");
    for (source, message) in [
        ("use_module '@/other' if false", "top-level call"),
        ("name = 'other'\nuse_module(name)", "literal module name"),
        (
            "param :required, required: true",
            "missing required parameter",
        ),
        ("use_feature 'example'", "cannot enable features"),
    ] {
        put(root, "modules/one.rb", source);
        let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(
            error.contains(message) && error.contains("modules/one.rb:"),
            "{error}"
        );
    }
    put(root, "modules/one/module.rb", "");
    let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    for fragment in [
        "two entries",
        "modules/one.rb",
        "modules/one/module.rb",
        "hosts/lab.rb:1",
    ] {
        assert!(error.contains(fragment), "{error}");
    }
}

#[test]
fn nested_modules_resolve_fixed_ruby_string_literals() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "use_module '@/one'");
    put(root, "modules/leaf.rb", "packages 'test'");
    for source in [
        r#"self.use_module("@/le\x61f")"#,
        r#"use_module(("@/le" "af"))"#,
    ] {
        put(root, "modules/one.rb", source);
        assert_eq!(
            evaluation(root, "lab")["declarations"][0]["arguments"][0],
            "test"
        );
    }
}

#[test]
fn for_system_and_for_user_nest_and_restore_context() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"
default_user "alice"
file "~/before", content: "1"
for_system do
  file "/etc/sys.conf", content: "2"
  for_user "bob" do
    file "~/bob.conf", content: "3"
  end
  file "/etc/sys-after.conf", content: "4"
end
file "~/after", content: "5"
"#,
    );
    let result = evaluation(root, "lab");
    let users: Vec<_> = result["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|decl| decl["kind"] == "file")
        .map(|decl| decl["target_user"].as_str())
        .collect();
    assert_eq!(
        users,
        vec![Some("alice"), None, Some("bob"), None, Some("alice")]
    );

    for (code, expected) in [
        ("for_system\n", "for_system requires a block"),
        ("for_user 'alice'\n", "for_user requires a block"),
        (
            "for_system { default_user 'alice' }\n",
            "default_user is only available at the top level",
        ),
    ] {
        put(root, "hosts/lab.rb", code);
        let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{code} => {error}");
    }
}

#[test]
fn include_file_tracks_inputs_shares_source_and_template_base_and_rejects_cycles() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice'\ninclude_file 'common/shared.rb'\n",
    );
    put(
        root,
        "common/shared.rb",
        "file '~/a', source: 'raw.txt'\nfile '~/b', content: template('note.erb', who: 'world')\n",
    );
    put(root, "common/raw.txt", "raw");
    put(
        root,
        "common/note.erb",
        "hello <%= who %> on <%= host_id %> as <%= target_user %>",
    );

    let result = evaluation(root, "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    let read_files = result["inputs"]["read_files"].as_object().unwrap();
    assert!(read_files.contains_key("common/shared.rb"));
    assert!(read_files.contains_key("common/raw.txt"));
    assert!(read_files.contains_key("common/note.erb"));

    let decls = result["declarations"].as_array().unwrap();
    assert_eq!(decls[0]["content"]["origin"]["path"], "common/raw.txt");
    assert_eq!(decls[1]["content"]["origin"]["path"], "common/note.erb");
    use base64::{Engine, engine::general_purpose::STANDARD};
    let rendered = STANDARD
        .decode(decls[1]["content"]["bytes"].as_str().unwrap())
        .unwrap();
    assert_eq!(rendered, b"hello world on lab as alice");

    // Cycle detection
    put(root, "hosts/lab.rb", "include_file 'common/a.rb'\n");
    put(root, "common/a.rb", "include_file 'common/b.rb'\n");
    put(root, "common/b.rb", "include_file 'common/a.rb'\n");
    let err = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    assert!(err.contains("include_file cycle"), "{err}");

    // Escape workspace detection
    put(root, "hosts/lab.rb", "include_file '../outside.rb'\n");
    let err = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    assert!(err.contains("leaves workspace"), "{err}");
}

#[test]
fn resource_text_reads_from_each_caller_and_tracks_verbatim_module_arguments() {
    use dotm::build::{ContentOrigin, FileData, evaluate, evaluate_for_import};

    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "use_feature 'work'\nuse_feature 'home'",
    );
    put(
        root,
        "modules/scripts.rb",
        "param :scripts, merge: :by_key\nparams[:scripts].each { |key, value| file \"/tmp/#{key}\", content: value }",
    );
    let work = "<% raise 'kept as text' %>\n";
    let home = "echo 家";
    // Exercise a feature entry and a split declaration with the same resource name.
    put(
        root,
        "features/work.rb",
        "use_module '@/scripts', scripts: {work: resource_text('snippet.fish')}",
    );
    put(root, "features/work/snippet.fish", work);
    put(
        root,
        "features/home.rb",
        "include_file 'shared/settings.rb'",
    );
    put(
        root,
        "shared/settings.rb",
        "use_module '@/scripts', scripts: {home: resource_text('snippet.fish')}",
    );
    put(root, "shared/snippet.fish", home);

    let built = evaluate(root, "lab").unwrap();
    assert!(built.inputs.reusable);
    for result in [built, evaluate_for_import(root, "lab").unwrap()] {
        assert!(result.inputs.matches_workspace(root), "{:?}", result.inputs);
        for (key, expected) in [("work", work), ("home", home)] {
            let path = format!("/tmp/{key}");
            let file = result
                .declarations
                .iter()
                .find(|d| d.arguments[0] == path)
                .unwrap()
                .content
                .as_ref()
                .unwrap();
            assert!(matches!(file.origin, ContentOrigin::Literal));
            assert!(
                matches!(&file.data, FileData::Plain { bytes } if bytes == expected.as_bytes())
            );
        }
    }

    let cache = dotm::bundle::Cache::at(root.join(".cache"));
    let first = cache.build(root, "lab").unwrap();
    assert_eq!(
        first.info.sha256,
        cache.build(root, "lab").unwrap().info.sha256
    );
    put(root, "shared/snippet.fish", "echo changed");
    let next = cache.build(root, "lab").unwrap();
    assert_ne!(
        first.info.workspace_fingerprint,
        next.info.workspace_fingerprint
    );
}

#[test]
fn resource_text_rejects_invalid_inputs_with_the_resource_path() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab/invalid", [0xff]);
    for (input, expected) in [
        ("invalid", "UTF-8"),
        ("missing", "hosts/lab/missing"),
        ("../escaped", "leaves hosts/lab"),
        ("/absolute", "relative to hosts/lab"),
    ] {
        put(
            root,
            "hosts/lab.rb",
            format!("file '/tmp/script', content: resource_text({input:?})"),
        );
        let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(expected), "{input}: {error}");
    }
}

#[test]
fn template_locals_and_early_validation_reject_invalid_inputs() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"
default_user "alice"
packages ["git", "ripgrep"], "fd"
action "reload", watch: "/etc/app.conf", command: ["systemctl", "reload", "app.service"], scope: :system
file "~/vhost.conf", content: template("vhost.erb", domain: "a.example", port: 8080)
"#,
    );
    put(
        root,
        "hosts/lab/vhost.erb",
        "server=<%= domain %>:<%= port %> (<%= host_id %>)\n",
    );

    let result = evaluation(root, "lab");
    let decls = result["declarations"].as_array().unwrap();
    assert_eq!(
        decls[0]["arguments"],
        serde_json::json!(["git", "ripgrep", "fd"])
    );
    assert_eq!(decls[1]["target_user"], serde_json::Value::Null);
    assert_eq!(
        decls[1]["attributes"]["watch"],
        serde_json::json!(["/etc/app.conf"])
    );
    use base64::{Engine, engine::general_purpose::STANDARD};
    let rendered = STANDARD
        .decode(decls[2]["content"]["bytes"].as_str().unwrap())
        .unwrap();
    assert_eq!(rendered, b"server=a.example:8080 (lab)\n");

    for (code, expected) in [
        (
            "file '/tmp/x', content: template('vhost.erb', host_id: 'bad')\n",
            "invalid template local name",
        ),
        (
            "default_user 'alice'\naction 'bad', watch: '~/x', command: ['true'], scope: :system\n",
            "requires a target user",
        ),
        ("file '/tmp/x', mod: 0o600\n", "unknown keyword"),
        ("account 'bob', bad: true\n", "unknown keyword"),
        (
            "packages\n",
            "packages requires one or more nonempty strings",
        ),
        (
            "file '/tmp/x', mode: 'bad'\n",
            "file mode must be an integer",
        ),
        (
            "file '/tmp/x', owner: ''\n",
            "file owner must be a nonempty string or nonnegative integer",
        ),
    ] {
        put(root, "hosts/lab.rb", code);
        let err = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(err.contains(expected), "{code} => {err}");
    }

    put(
        root,
        "hosts/lab.rb",
        r#"
default_user "alice"
file "~/opaque.conf", content: template("opaque.erb", template_binding: "ok", define_singleton_method: "safe", auth: concat("Bearer ", secret("@/secrets/tok.age")))
file "~/nested.conf", content: concat("pre:", concat("mid:", secret("@/secrets/tok.age")), ":post")
"#,
    );
    put(
        root,
        "hosts/lab/opaque.erb",
        "<%= template_binding %>|<%= define_singleton_method %>|<%= auth %>|<%= concat('x=', secret('@/secrets/tok.age')) %>\n",
    );
    let result = evaluation(root, "lab");
    let opaque = &result["declarations"][0]["content"]["fragments"];
    assert_eq!(opaque.as_array().unwrap().len(), 5);
    assert_eq!(opaque[1]["kind"], "secret");
    assert_eq!(opaque[3]["kind"], "secret");
    let nested = &result["declarations"][1]["content"]["fragments"];
    assert_eq!(nested.as_array().unwrap().len(), 3);
    assert_eq!(
        STANDARD
            .decode(nested[0]["bytes"].as_str().unwrap())
            .unwrap(),
        b"pre:mid:"
    );
    assert_eq!(nested[1]["kind"], "secret");
    assert_eq!(
        STANDARD
            .decode(nested[2]["bytes"].as_str().unwrap())
            .unwrap(),
        b":post"
    );
}

#[test]
fn unit_scope_normalizes_system_modules_and_features_and_warns_inside_for_user() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();

    // 1. builtin/sshd works directly under default_user without for_system and without warnings.
    put(
        root,
        "hosts/direct.rb",
        "default_user \"alice\"\nuse_module \"network/sshd\", ports: [22, 2222]\n",
    );
    let direct = dotm::build::evaluate(root, "direct").unwrap();
    assert!(
        direct.logs.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&direct.logs)
    );
    assert!(direct.inputs.reusable);
    let sshd_config = direct
        .declarations
        .iter()
        .find(|decl| decl.kind == "file" && decl.arguments[0] == "/etc/ssh/sshd_config")
        .unwrap();
    assert_eq!(sshd_config.target_user, None);
    let sshd_unit = direct
        .declarations
        .iter()
        .find(|decl| decl.kind == "systemd_unit" && decl.arguments[0] == "sshd.service")
        .unwrap();
    assert_eq!(sshd_unit.attributes["scope"], "system");
    assert_eq!(sshd_unit.target_user, None);

    // 2. System-scoped module merges calls from default_user, for_system, feature, and user-scoped module into one system instance.
    put(
        root,
        "modules/sys-daemon.rb",
        r#"
scope :system
param :port, default: 80
param :tags, merge: :by_key, default: {}
file "/etc/sys-daemon.conf", content: "port=#{params[:port]} tags=#{params[:tags].keys.sort.join(',')}\n"
systemd.enable "sys-daemon.service"
"#,
    );
    put(
        root,
        "modules/user-client.rb",
        r#"
scope :user
param :tag, required: true
use_module "@/sys-daemon", tags: { params[:tag] => true }
file "~/.config/client.conf", content: "user=#{target_user}\n"
"#,
    );
    put(
        root,
        "features/sys-feature.rb",
        r#"
scope :system
file "/etc/sys-feature.conf", content: "user=#{target_user.inspect}\n"
systemd.enable "sys-feature.service"
"#,
    );
    put(
        root,
        "features/user-wrapper.rb",
        r#"
use_module "@/sys-daemon", port: 8080, tags: { wrapper: true }
use_feature "sys-feature"
"#,
    );
    put(
        root,
        "hosts/merged.rb",
        r#"
default_user "alice"
use_feature "user-wrapper"
use_module "@/user-client", tag: :alice
for_user "bob" do
  use_module "@/user-client", tag: :bob
end
use_module "@/sys-daemon", port: 8443, tags: { host: true }
"#,
    );
    let merged = dotm::build::evaluate(root, "merged").unwrap();
    assert!(
        merged.logs.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&merged.logs)
    );
    let daemon_files: Vec<_> = merged
        .declarations
        .iter()
        .filter(|decl| decl.kind == "file" && decl.arguments[0] == "/etc/sys-daemon.conf")
        .collect();
    assert_eq!(
        daemon_files.len(),
        1,
        "expected one merged system module instance"
    );
    assert_eq!(daemon_files[0].target_user, None);
    let origin = daemon_files[0].module_origin.as_ref().unwrap();
    assert_eq!(origin.user, None);
    assert_eq!(origin.module_ancestors, vec!["user-client"]);
    assert_eq!(origin.feature_ancestors, vec!["user-wrapper"]);
    match &daemon_files[0].content.as_ref().unwrap().data {
        dotm::build::FileData::Plain { bytes } => {
            assert_eq!(bytes, b"port=8443 tags=alice,bob,host,wrapper\n");
        }
        other => panic!("unexpected content: {other:?}"),
    }
    let sys_feature_file = merged
        .declarations
        .iter()
        .find(|decl| decl.kind == "file" && decl.arguments[0] == "/etc/sys-feature.conf")
        .unwrap();
    assert_eq!(sys_feature_file.target_user, None);
    let sys_feature_unit = merged
        .declarations
        .iter()
        .find(|decl| decl.kind == "systemd_unit" && decl.arguments[0] == "sys-feature.service")
        .unwrap();
    assert_eq!(sys_feature_unit.attributes["scope"], "system");
    assert_eq!(sys_feature_unit.target_user, None);

    // 3. Direct calls inside explicit for_user warn on stderr, still normalize to system scope, and preserve reusable cacheability.
    put(
        root,
        "hosts/warn.rb",
        r#"
default_user "alice"
for_user "bob" do
  use_module "@/sys-daemon", port: 9090
  use_feature "sys-feature"
  for_system do
    use_module "@/sys-daemon", port: 9090
  end
end
"#,
    );
    let warned = dotm::build::evaluate(root, "warn").unwrap();
    assert!(warned.inputs.reusable);
    let logs = String::from_utf8(warned.logs).unwrap();
    assert!(
        logs.contains(
            "warning: hosts/warn.rb:4: module \"sys-daemon\" declares scope :system (at modules/sys-daemon.rb:2); ignoring for_user \"bob\" and evaluating in system scope"
        ),
        "{logs}"
    );
    assert!(
        logs.contains(
            "warning: hosts/warn.rb:5: feature \"sys-feature\" declares scope :system (at features/sys-feature.rb:2); ignoring for_user \"bob\" and evaluating in system scope"
        ),
        "{logs}"
    );
    // Nested for_system inside for_user should NOT warn for line 7.
    assert!(!logs.contains("hosts/warn.rb:7"), "{logs}");
    let warned_daemon = warned
        .declarations
        .iter()
        .find(|decl| decl.kind == "file" && decl.arguments[0] == "/etc/sys-daemon.conf")
        .unwrap();
    assert_eq!(warned_daemon.target_user, None);
}

#[test]
fn unit_scope_rejects_invalid_declarations_and_incompatible_dependencies() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();

    put(
        root,
        "modules/user-only.rb",
        "scope :user\nfile '~/.u', content: 'ok'\n",
    );
    put(
        root,
        "features/user-feat.rb",
        "scope :user\nfile '~/.f', content: 'ok'\n",
    );
    put(
        root,
        "modules/sys-calls-user.rb",
        "scope :system\nuse_module '@/user-only'\n",
    );
    put(root, "common/part.rb", "scope :system\n");

    for (host, files, expected_fragments) in [
        (
            "user-module-in-system",
            vec![(
                "hosts/user-module-in-system.rb",
                "use_module '@/user-only'\n",
            )],
            vec!["requires a target user", "modules/user-only.rb:1"],
        ),
        (
            "user-feature-in-system",
            vec![(
                "hosts/user-feature-in-system.rb",
                "use_feature 'user-feat'\n",
            )],
            vec!["requires a target user", "features/user-feat.rb:1"],
        ),
        (
            "user-feature-in-for-system",
            vec![(
                "hosts/user-feature-in-for-system.rb",
                "default_user 'alice'\nfor_system { use_feature 'user-feat' }\n",
            )],
            vec![
                "requires a target user",
                "hosts/user-feature-in-for-system.rb:2",
                "features/user-feat.rb:1",
            ],
        ),
        (
            "sys-module-depends-on-user",
            vec![(
                "hosts/sys-module-depends-on-user.rb",
                "default_user 'alice'\nuse_module '@/sys-calls-user'\n",
            )],
            vec![
                "modules/sys-calls-user.rb:2",
                "requires a target user",
                "modules/user-only.rb:1",
            ],
        ),
        (
            "scope-in-host",
            vec![("hosts/scope-in-host.rb", "scope :system\n")],
            vec!["top-level call in a module or feature entry"],
        ),
        (
            "scope-in-include",
            vec![
                ("hosts/scope-in-include.rb", "use_feature 'inc'\n"),
                ("features/inc.rb", "include_file 'common/part.rb'\n"),
            ],
            vec!["top-level call in a module or feature entry"],
        ),
        (
            "scope-conditional-module",
            vec![
                ("hosts/scope-conditional-module.rb", "use_module '@/bad1'\n"),
                ("modules/bad1.rb", "scope :system if false\n"),
            ],
            vec!["modules/bad1.rb:1", "top-level call in a module entry"],
        ),
        (
            "scope-conditional-feature",
            vec![
                (
                    "hosts/scope-conditional-feature.rb",
                    "use_feature 'badf1'\n",
                ),
                ("features/badf1.rb", "scope :system if false\n"),
            ],
            vec!["features/badf1.rb:1", "top-level call in a feature entry"],
        ),
        (
            "scope-duplicate",
            vec![
                ("hosts/scope-duplicate.rb", "use_module '@/bad2'\n"),
                ("modules/bad2.rb", "scope :system\nscope :system\n"),
            ],
            vec!["modules/bad2.rb:2", "duplicate scope declaration"],
        ),
        (
            "scope-bad-value",
            vec![
                ("hosts/scope-bad-value.rb", "use_module '@/bad3'\n"),
                ("modules/bad3.rb", "scope :invalid\n"),
            ],
            vec!["modules/bad3.rb:1", "literal :system or :user"],
        ),
        (
            "scope-string-value",
            vec![
                ("hosts/scope-string-value.rb", "use_feature 'badf2'\n"),
                ("features/badf2.rb", "scope 'system'\n"),
            ],
            vec!["features/badf2.rb:1", "literal :system or :user"],
        ),
        (
            "scope-dynamic-value",
            vec![
                ("hosts/scope-dynamic-value.rb", "use_module '@/bad4'\n"),
                ("modules/bad4.rb", "s = :system\nscope s\n"),
            ],
            vec!["modules/bad4.rb:2", "literal :system or :user"],
        ),
        (
            "scope-with-block",
            vec![
                ("hosts/scope-with-block.rb", "use_module '@/bad5'\n"),
                ("modules/bad5.rb", "scope(:system) {}\n"),
            ],
            vec!["modules/bad5.rb:1", "top-level call in a module entry"],
        ),
    ] {
        for (path, content) in files {
            put(root, path, content);
        }
        let error = dotm::build::evaluate(root, host).unwrap_err().to_string();
        for fragment in expected_fragments {
            assert!(
                error.contains(fragment),
                "{host}: expected {fragment:?} in {error}"
            );
        }
    }
}

#[test]
fn module_names_select_one_source_and_accept_namespaces() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"default_user "alice"
use_module "network/ssh", extra_config: ["Host *", "ServerAliveInterval 60"]
use_module "@/network/ssh"
use_module "@/team/tools""#,
    );
    put(
        root,
        "modules/network/ssh.rb",
        r#"file "~/.ssh/local", source: "local.txt""#,
    );
    put(root, "modules/network/ssh/local.txt", "workspace");
    put(
        root,
        "modules/team/tools/module.rb",
        r#"file "~/tool", content: "tools""#,
    );
    let result = evaluation(root, "lab");
    let declarations = result["declarations"].as_array().unwrap();
    for (target, path, name) in [
        (
            "/etc/ssh/ssh_config.d/50-dotm.conf",
            "builtin/modules/network/ssh/module.rb",
            "builtin/network/ssh",
        ),
        ("~/.ssh/local", "modules/network/ssh.rb", "network/ssh"),
        ("~/tool", "modules/team/tools/module.rb", "team/tools"),
    ] {
        let declaration = declarations
            .iter()
            .find(|decl| decl["arguments"][0] == target)
            .unwrap();
        assert_eq!(declaration["source"]["path"], path);
        assert_eq!(declaration["module_origin"]["name"], name);
    }
    for (name, message) in [
        (
            "network/ssh/local",
            "builtin/modules/network/ssh/local/module.rb",
        ),
        ("@/network/sshd", "modules/network/sshd.rb"),
        ("team/tools", "builtin/modules/team/tools/module.rb"),
        ("builtin/ssh", "invalid module name"),
        ("@ssh", "invalid module name"),
        ("@/a//b", "invalid module name"),
        ("@/a/../b", "invalid module name"),
        ("@/a/.", "invalid module name"),
        ("@/a/", "invalid module name"),
    ] {
        put(root, "hosts/lab.rb", format!("use_module {name:?}"));
        let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
        assert!(error.contains(message), "{error}");
    }
    put(root, "hosts/lab.rb", r#"use_module "@/network/ssh""#);
    put(root, "modules/network/ssh/module.rb", "");
    let error = dotm::build::evaluate(root, "lab").unwrap_err().to_string();
    assert!(
        error.contains("modules/network/ssh.rb and modules/network/ssh/module.rb"),
        "{error}"
    );
}

#[test]
fn dynamic_inputs_disable_reuse_and_static_literals_remain_cacheable() {
    let dir = TempDir::new().unwrap();
    for expr in [
        "Time.now",
        "Time.new",
        "Random.rand",
        "Random.new.rand",
        "rand",
        "disable_cache!",
    ] {
        put(
            dir.path(),
            "hosts/lab.rb",
            format!("{expr}\nfile '/x', content: 'ok'"),
        );
        assert_eq!(
            evaluation(dir.path(), "lab")["inputs"]["reusable"],
            false,
            "{expr}"
        );
    }
    put(
        dir.path(),
        "hosts/lab.rb",
        "file '/x', content: ''\nfile '/x', mode: 0o600, validate: nil\nsymlink '/y', to: '../x'",
    );
    assert_eq!(evaluation(dir.path(), "lab")["inputs"]["reusable"], true);
}

#[test]
fn build_rejects_nil_content_and_invalid_static_attributes() {
    let dir = TempDir::new().unwrap();
    for (script, expected) in [
        ("file '/x', content: nil", "content cannot be nil"),
        ("file '/x', content: default(nil)", "content cannot be nil"),
        ("file '/x', content: force(nil)", "content cannot be nil"),
        ("file 'x', content: 'x'", "target path"),
        ("directory '/a/../b'", "target path"),
        ("file '/x', owner: 4294967295", "file owner"),
        ("file '/x', group: 4294967296", "file group"),
    ] {
        put(dir.path(), "hosts/lab.rb", script);
        let output = build(dir.path(), &["lab"]);
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && err.contains(expected) && err.contains("hosts/lab.rb:1"),
            "{script}: {err}"
        );
    }
}

#[test]
fn disks_evaluation_tracks_sources_and_projects_the_layout() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"disks do
  disk :system, device: "/dev/vda", preset: :gpt_btrfs, snapper: true
  include_file "storage/data.rb"
end
"#,
    );
    put(
        root,
        "storage/data.rb",
        r#"disk :storage, device: :runtime do
  gpt do
    partition :data, size: :remaining, label: "DATA-PART" do
      filesystem :ext4, label: "DATA", mountpoint: "/data space", mount_options: ["noatime"]
    end
  end
end
"#,
    );

    let result = evaluation(root, "lab");
    assert_eq!(result["inputs"]["reusable"], true);
    let declaration = &result["declarations"][0];
    assert_eq!(declaration["kind"], "disks");
    assert_eq!(
        declaration["source"],
        serde_json::json!({"path": "hosts/lab.rb", "line": 1})
    );
    let disks = &declaration["attributes"]["disks"];
    assert_eq!(disks[0]["name"], "system");
    assert_eq!(disks[0]["is_system_disk"], true);
    assert!(disks[0].get("device").is_none());
    assert!(
        disks[0]["partitions"][1]["mounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mount| mount["path"] == "/.snapshots" && mount["subvol"] == "@root_snapshots")
    );
    assert_eq!(disks[1]["is_system_disk"], false);
    assert_eq!(
        disks[1]["partitions"][0],
        serde_json::json!({
            "name": "data",
            "fs": "ext4",
            "label": "DATA-PART",
            "fslabel": "DATA",
            "mounts": [{"path": "/data space", "subvol": null, "options": ["noatime"]}]
        })
    );
    for path in ["hosts/lab.rb", "storage/data.rb"] {
        assert!(result["inputs"]["read_files"][path].is_string());
        assert!(
            result["inputs"]["ruby_files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item == path)
        );
    }
    assert!(
        result["inputs"]["missing_paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "hosts/lab/disks.rb")
    );
}

#[test]
fn disks_build_rejects_competing_declarations_with_both_sources() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let inline = "disks do\n  disk :system, device: :runtime, preset: :gpt_btrfs\nend\n";
    for (path, contents, expected) in [
        (
            "hosts/lab/disks.rb",
            "disk :other, device: :runtime, preset: :mbr_xfs\n",
            "hosts/lab/disks.rb",
        ),
        (
            "hosts/lab.rb",
            "file '/etc/fstab', content: '# manual'\n",
            "/etc/fstab",
        ),
        (
            "hosts/lab.rb",
            "systemd do\n  mount '/home' do\n    what '/dev/test'\n  end\nend\n",
            "home.mount",
        ),
        (
            "hosts/lab.rb",
            "systemd do\n  automount '/home' do\n  end\nend\n",
            "home.automount",
        ),
    ] {
        put(root, "hosts/lab.rb", inline);
        if path == "hosts/lab.rb" {
            put(root, path, format!("{inline}{contents}"));
        } else {
            put(root, path, contents);
        }
        let result = build(root, &["lab"]);
        assert!(!result.status.success(), "accepted {expected}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("hosts/lab.rb:1") && error.contains(expected),
            "{error}"
        );
        if path != "hosts/lab.rb" {
            fs::remove_file(root.join(path)).unwrap();
        } else {
            assert!(
                error.contains("hosts/lab.rb:4") || error.contains("hosts/lab.rb:5"),
                "{error}"
            );
        }
    }
}

#[test]
fn disks_manifest_fallback_uses_declared_identity_without_volume_defaults() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        r#"disks do
  disk :system, device: :runtime, preset: :gpt_btrfs
  disk :archive, device: :runtime do
    gpt do
      partition :archive, size: :remaining, label: "ARCHIVE" do
        filesystem :ext4, mountpoint: "/archive"
      end
    end
  end
  disk :paging, device: :runtime do
    mbr do
      partition :swap, size: :remaining, label: "PAGING" do
        swap
      end
    end
  end
end
"#,
    );

    let result = dotm::bundle::encode_sync(root, "lab").unwrap();
    let config = result.verified.manifest.disks_config().unwrap().unwrap();
    let root_partition = &config.disks[0].partitions[1];
    assert_eq!(root_partition.label, None);
    assert_eq!(root_partition.fslabel, None);
    let archive = &config.disks[1].partitions[0];
    assert_eq!(archive.label.as_deref(), Some("ARCHIVE"));
    assert_eq!(archive.fslabel, None);
    let paging = &config.disks[2].partitions[0];
    assert_eq!(paging.label, None);
    assert_eq!(paging.fslabel.as_deref(), Some("PAGING"));
    assert_eq!(paging.mounts[0].path, None);
}

#[test]
fn ordinary_build_preserves_unicode_disk_layout_in_the_c_locale() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let host = "实验室";
    put(root, "hosts/实验室.rb", "# host configuration\n");
    put(
        root,
        "hosts/实验室/disks.rb",
        "include_file '布局/数据.rb'\n",
    );
    put(
        root,
        "布局/数据.rb",
        r#"disk :storage, device: :runtime do
  gpt do
    partition :data, size: :remaining, label: "项目分区" do
      filesystem :ext4, label: "项目数据", mountpoint: "/项目 数据"
    end
  end
end
"#,
    );

    let output = Command::new(env!("CARGO_BIN_EXE_dotm"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join(".test-cache"))
        .env("LC_ALL", "C")
        .args(["build", "--json", "--host", host])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let info: dotm::bundle::BundleInfo = build_report::single_bundle(&output);
    let bytes = fs::read(info.path).unwrap();
    let bundle = dotm::bundle::read_verified(&bytes, &info.sha256).unwrap();
    let disks = bundle.manifest.disks_config().unwrap().unwrap();
    assert_eq!(bundle.manifest.host, host);
    assert_eq!(disks.source.path, "hosts/实验室/disks.rb");
    let data = &disks.disks[0].partitions[0];
    assert_eq!(data.label.as_deref(), Some("项目分区"));
    assert_eq!(data.fslabel.as_deref(), Some("项目数据"));
    assert_eq!(data.mounts[0].path.as_deref(), Some("/项目 数据"));
}
