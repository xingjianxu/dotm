use std::fs;
use std::io::Read;
use std::path::Path;

use dotm::build::{ContentOrigin, FileData, FileFragment, Priority, SecretFormat, evaluate};
use dotm::bundle::{BlobData, BlobFragment, Cache, VerifiedBundle, read_verified};
use dotm::secrets::workspace::{SecretItem, SecretWrite, encrypt_into, encryptor, write_secret};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";

fn put(root: &Path, name: &str, contents: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn build(root: &Path) -> VerifiedBundle {
    let built = Cache::at(root.join("cache")).build(root, "lab").unwrap();
    read_verified(&fs::read(built.info.path).unwrap(), &built.info.sha256).unwrap()
}

fn rejects(root: &Path, code: &str, expected: &str) {
    put(root, HOST, code);
    let error = evaluate(root, "lab").unwrap_err().to_string();
    assert!(error.contains(expected), "{code}: {error}");
}

#[test]
fn legacy_accounts_keep_their_declarations_and_v1_bundle() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        HOST,
        "account 'alice'\naccount 'bob', linger: true\naccount 'carol', linger: default(false)\n",
    );
    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 1);
    assert!(bundle.manifest.required_capabilities.is_empty());
    assert!(bundle.blobs.is_empty());
    assert_eq!(bundle.manifest.declarations.len(), 3);
    for (item, (name, attributes)) in bundle.manifest.declarations.iter().zip([
        ("alice", json!({})),
        ("bob", json!({"linger": true})),
        (
            "carol",
            json!({"linger": {"$dotm": "default", "value": false}}),
        ),
    ]) {
        assert_eq!(item.kind, "ensure_user");
        assert_eq!(item.arguments, [json!(name)]);
        assert_eq!(json!(item.attributes), attributes);
        assert!(item.content.is_none());
        assert!(item.target_user.is_none());
    }
}

#[test]
fn account_preserves_priorities_and_normalizes_groups() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        HOST,
        r#"account "alice", system: default(false), uid: force(4294967294),
  primary_group: default(4294967294), home: force("/"), create_home: default(true),
  move_home: force(false), comment: default(""), groups: force(["wheel", "staff", "wheel"]),
  groups_mode: default(:append), remove_groups: default(["video", "audio", "audio"]),
  nologin: force(true), locked: default(false),
  password_hash: force(secret("alice-hash", scope: :system))
account "alice", move_home: true
account "bob", uid: 1, groups_mode: :exact, groups: []
account "root", comment: "管理员", groups: "wheel", groups_mode: :append
"#,
    );
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    let items = &result.declarations;
    assert_eq!(items.len(), 4);
    assert_eq!(
        json!(items[0].attributes),
        json!({
            "system": {"$dotm": "default", "value": false},
            "uid": {"$dotm": "force", "value": 4294967294_u32},
            "primary_group": {"$dotm": "default", "value": 4294967294_u32},
            "home": {"$dotm": "force", "value": "/"},
            "create_home": {"$dotm": "default", "value": true},
            "move_home": {"$dotm": "force", "value": false},
            "comment": {"$dotm": "default", "value": ""},
            "groups": {"$dotm": "force", "value": ["staff", "wheel"]},
            "groups_mode": {"$dotm": "default", "value": "append"},
            "remove_groups": {"$dotm": "default", "value": ["audio", "video"]},
            "nologin": {"$dotm": "force", "value": true},
            "locked": {"$dotm": "default", "value": false}
        })
    );
    let content = items[0].content.as_ref().unwrap();
    assert!(matches!(content.priority, Priority::Force));
    assert!(matches!(content.origin, ContentOrigin::Literal));
    assert!(matches!(
        &content.data,
        FileData::Sensitive { fragments } if matches!(
            fragments.as_slice(),
            [FileFragment::Secret { item, format: SecretFormat::Raw, .. }]
                if item.name == "alice-hash" && item.user.is_none()
        )
    ));
    assert_eq!(json!(items[1].attributes), json!({"move_home": true}));
    assert_eq!(
        json!(items[2].attributes),
        json!({"uid": 1, "groups_mode": "exact", "groups": []})
    );
    assert_eq!(
        json!(items[3].attributes),
        json!({"comment": "管理员", "groups": ["wheel"], "groups_mode": "append"})
    );
}

#[test]
fn account_rejects_invalid_attributes() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (options, expected) in [
        ("linger: 0", "linger"),
        ("system: force(1)", "system"),
        ("create_home: 'yes'", "create_home"),
        ("move_home: default(nil)", "move_home"),
        ("nologin: :yes", "nologin"),
        ("locked: []", "locked"),
        ("uid: 0", "uid"),
        ("uid: -1", "uid"),
        ("uid: 4294967295", "uid"),
        ("uid: 1000.0", "uid"),
        ("uid: default(force(1000))", "one default or force"),
        ("primary_group: 0", "primary_group"),
        ("primary_group: -1", "primary_group"),
        ("primary_group: 4294967295", "primary_group"),
        ("primary_group: 'bad:group'", "primary_group"),
        ("primary_group: :wheel", "primary_group"),
        ("comment: 'alice:'", "comment"),
        (r#"comment: "alice\n""#, "comment"),
        (r#"comment: "\xff""#, "comment"),
        (r#"comment: "\u0085""#, "comment"),
        ("comment: 10", "comment"),
        ("groups_mode: 'exact'", "groups_mode"),
        ("groups_mode: :replace", "groups_mode"),
        ("groups: ['bad group']", "groups"),
        ("groups: [:wheel]", "groups"),
        ("remove_groups: []", "remove_groups"),
        ("remove_groups: 'bad:group'", "remove_groups"),
        (
            "groups_mode: default(:exact), remove_groups: 'wheel'",
            "remove_groups",
        ),
        (
            "groups: force(['wheel']), remove_groups: default('wheel')",
            "overlap",
        ),
    ] {
        rejects(root, &format!("account 'alice', {options}"), expected);
    }
    for home in [
        r#""relative""#,
        r#""//""#,
        r#""/home/""#,
        r#""/home//alice""#,
        r#""/./alice""#,
        r#""/home/../alice""#,
        r#""/home/a:b""#,
        r#""/home/a b""#,
        r#""/home/a\n""#,
        r#""/home/\xff""#,
    ] {
        rejects(root, &format!("account 'alice', home: {home}"), "home");
    }
    rejects(root, "account ''", "target user");
}

#[test]
fn account_rejects_password_contents_other_than_a_system_raw_secret() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab/one.erb",
        "<%= secret('hash', scope: :system) %>",
    );
    put(root, "hosts/lab/plain.erb", "synthetic-plaintext");
    for expression in [
        "'synthetic-plaintext'",
        "template('plain.erb')",
        "template('one.erb')",
        "concat(secret('hash', scope: :system))",
        "secret('hash', scope: :user)",
        "secret('hash', scope: :system, format: :json_string)",
        "secret('hash', scope: :system, format: :toml_string)",
        "secret('hash', scope: :system, format: :url_userinfo)",
        "Dotm::Secret.new(secret('hash', scope: :system).dotm_parts * 2)",
    ] {
        rejects(
            root,
            &format!("default_user 'alice'\naccount 'alice', password_hash: default({expression})"),
            "account password_hash must be a single system-level :raw secret",
        );
    }
}

#[test]
fn users_defaults_and_full_entries_expand_in_account_order() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, HOST, "use_module 'system/users'");
    let result = evaluate(root, "lab").unwrap();
    assert!(result.declarations.is_empty());
    assert!(result.inputs.reusable);

    put(
        root,
        HOST,
        r#"default_user "operator"
use_module "system/users", users: {
  "service" => {system: true, create_home: false, shell: :nologin},
  "bob" => {shell: nil, groups_mode: :exact, groups: []},
  "alice" => {
    comment: "Alice", system: false, uid: 1050, primary_group: "staff",
    home: "/srv/alice", create_home: true, move_home: true, groups: ["wheel", "audio", "wheel"],
    groups_mode: :append, remove_groups: "video", shell: "/usr/bin/fish",
    shell_on_withdrawal: "/usr/bin/bash", linger: true, locked: false
  },
  "guest" => {groups_mode: nil, groups: nil, remove_groups: nil, comment: nil},
  "deleted" => nil
}"#,
    );
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    let bundle = build(root);
    assert_eq!(
        bundle.manifest.required_capabilities,
        [
            "account_attributes",
            "login_shell",
            "module_resource_resolution"
        ]
    );
    let items = &bundle.manifest.declarations;
    let accounts: Vec<_> = items
        .iter()
        .filter(|item| item.kind == "ensure_user")
        .collect();
    assert_eq!(
        accounts
            .iter()
            .map(|item| &item.arguments[0])
            .collect::<Vec<_>>(),
        ["alice", "bob", "guest", "service"]
    );
    assert!(accounts.iter().all(|item| item.target_user.is_none()));
    assert_eq!(
        json!(accounts[0].attributes),
        json!({
            "comment": "Alice", "system": false, "uid": 1050, "primary_group": "staff",
            "home": "/srv/alice", "create_home": true, "move_home": true, "groups": ["audio", "wheel"],
            "groups_mode": "append", "remove_groups": ["video"], "linger": true, "locked": false
        })
    );
    assert_eq!(
        json!(accounts[1].attributes),
        json!({"groups_mode": "exact", "groups": []})
    );
    assert!(accounts[2].attributes.is_empty());
    assert_eq!(
        json!(accounts[3].attributes),
        json!({"system": true, "create_home": false, "nologin": true})
    );
    let shells: Vec<_> = items
        .iter()
        .filter(|item| item.kind == "login_shell")
        .collect();
    assert_eq!(shells.len(), 2);
    assert_eq!(shells[0].target_user.as_deref(), Some("alice"));
    assert_eq!(
        shells[0].attributes["shell"],
        json!({"path": "/usr/bin/fish", "on_withdrawal": "/usr/bin/bash"})
    );
    assert_eq!(shells[1].target_user.as_deref(), Some("bob"));
    assert!(shells[1].attributes["shell"].is_null());
}

#[test]
fn users_merge_feature_entries_and_host_tombstones_by_key() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/first.rb",
        r#"use_module "system/users", users: {"zoe" => {}, "old" => {shell: "/usr/bin/bash"}, "alice" => {comment: "first"}}"#,
    );
    put(
        root,
        "features/second.rb",
        r#"use_module "system/users", users: {"bob" => {groups: "wheel"}, "alice" => {comment: "second"}}"#,
    );
    let host_override =
        r#"use_module "system/users", users: {"old" => nil, "alice" => {comment: "host"}}"#;
    for features in [["first", "second"], ["second", "first"]] {
        put(
            root,
            HOST,
            &format!(
                "use_feature '{}'\nuse_feature '{}'\n{host_override}",
                features[0], features[1]
            ),
        );
        let result = evaluate(root, "lab").unwrap();
        assert!(result.inputs.reusable);
        assert_eq!(result.declarations.len(), 3);
        for (item, (name, attributes)) in result.declarations.iter().zip([
            ("alice", json!({"comment": "host"})),
            ("bob", json!({"groups": ["wheel"]})),
            ("zoe", json!({})),
        ]) {
            assert_eq!(item.kind, "ensure_user");
            assert_eq!(item.arguments, [json!(name)]);
            assert_eq!(json!(item.attributes), attributes);
            let origin = item.module_origin.as_ref().unwrap();
            assert_eq!(origin.name, "builtin/system/users");
            assert!(origin.user.is_none());
            assert_eq!(origin.calls.len(), 3);
        }
    }
}

#[test]
fn users_reject_bad_entries_and_protect_root() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (entries, expected) in [
        ("nil", "requires a map"),
        ("{1 => {}}", "requires a map"),
        ("{'alice' => {}, alice: {}}", "duplicate key"),
        ("{'bad/name' => {}}", "Unix account name"),
        ("{'UPPER' => {}}", "Unix account name"),
        ("{alice: false}", "must be a Hash"),
        ("{alice: {unknown: true}}", "unknown keys"),
        ("{alice: {groups: []}}", "groups must not be empty"),
        ("{alice: {groups: ['bad:group']}}", "Unix account name"),
        ("{alice: {groups_mode: 'append'}}", "groups_mode"),
        (
            "{alice: {remove_groups: []}}",
            "remove_groups must not be empty",
        ),
        (
            "{alice: {groups_mode: :exact, remove_groups: 'wheel'}}",
            "remove_groups",
        ),
        (
            "{alice: {groups: 'wheel', remove_groups: ['wheel']}}",
            "overlap",
        ),
        ("{alice: {move_home: true}}", "move_home"),
        ("{alice: {move_home: false, home: nil}}", "move_home"),
        (
            "{alice: {password_hash_secret: '../hash'}}",
            "invalid secret",
        ),
        ("{alice: {shell: :bash}}", "shell"),
        ("{alice: {shell: 'fish'}}", "absolute executable path"),
        (
            "{alice: {shell: '/usr/bin/fish', shell_on_withdrawal: :bash}}",
            "absolute executable path",
        ),
        (
            "{alice: {shell: :nologin, shell_on_withdrawal: '/usr/bin/bash'}}",
            "shell_on_withdrawal",
        ),
        (
            "{alice: {shell: nil, shell_on_withdrawal: '/usr/bin/bash'}}",
            "shell_on_withdrawal",
        ),
        (
            "{alice: {shell_on_withdrawal: '/usr/bin/bash'}}",
            "shell_on_withdrawal",
        ),
    ] {
        rejects(
            root,
            &format!("use_module 'system/users', users: {entries}"),
            expected,
        );
    }
    for (options, field) in [
        ("system: false", "system"),
        ("uid: 1000", "uid"),
        ("primary_group: 'wheel'", "primary_group"),
        ("home: '/root'", "home"),
        ("create_home: false", "create_home"),
        ("move_home: false", "move_home"),
        ("groups_mode: :exact", "groups_mode"),
    ] {
        rejects(
            root,
            &format!("account 'root', {options}"),
            &format!("account {field}"),
        );
        let options = if field == "move_home" {
            format!("{options}, home: '/root'")
        } else {
            options.to_owned()
        };
        rejects(
            root,
            &format!("use_module 'system/users', users: {{root: {{{options}}}}}"),
            "cannot be set for root",
        );
    }
}

fn reject_manifest(bundle: &VerifiedBundle, manifest: &Value, expected: &str) {
    let compressor = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
    let mut archive = tar::Builder::new(compressor);
    let mut append = |path: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        archive.append_data(&mut header, path, bytes).unwrap();
    };
    append("manifest.json", &serde_json::to_vec(manifest).unwrap());
    for (digest, bytes) in &bundle.blobs {
        append(&format!("blobs/{digest}"), bytes);
    }
    let bytes = archive.into_inner().unwrap().finish().unwrap();
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let error = read_verified(&bytes, &digest).unwrap_err();
    assert_eq!(error.exit_code(), 4, "{error}");
    assert!(error.to_string().contains(expected), "{error}");
}

#[test]
fn extended_accounts_require_an_ordered_v2_capability_list() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        HOST,
        r#"account "alice", locked: false
action "refresh", watch: "/etc/passwd", command: ["/usr/bin/true"]
for_user("alice") { login_shell "/usr/bin/bash" }
"#,
    );
    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["account_attributes", "action", "login_shell"]
    );
    for capabilities in [
        json!(["action", "login_shell"]),
        json!(["wrong", "action", "login_shell"]),
        json!(["action", "account_attributes", "login_shell"]),
    ] {
        let mut manifest = json!(bundle.manifest);
        manifest["required_capabilities"] = capabilities;
        reject_manifest(&bundle, &manifest, "manifest capabilities");
    }
    let mut manifest = json!(bundle.manifest);
    manifest
        .as_object_mut()
        .unwrap()
        .remove("required_capabilities");
    reject_manifest(&bundle, &manifest, "manifest capabilities");
    manifest["format_version"] = json!(1);
    reject_manifest(&bundle, &manifest, "manifest capabilities");
}

#[test]
fn users_package_password_hash_as_single_system_age_ciphertext() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let identity = age::pq::Identity::generate();
    let recipients = [identity.to_public().to_string()];
    put(
        root,
        HOST,
        &format!(
            "age_key key: '{}'\nuse_module 'system/users', users: {{alice: {{password_hash_secret: 'login-hash'}}}}",
            recipients[0],
        ),
    );
    let mut evaluation = evaluate(root, "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let item = SecretItem {
        name: "login-hash".into(),
        user: None,
    };
    let password_hash = b"$6$fixture$synthetic-password-hash-for-packaging";
    let mut ciphertext = Vec::new();
    encrypt_into(
        password_hash.as_slice(),
        &mut ciphertext,
        encryptor(&recipients).unwrap(),
    )
    .unwrap();
    write_secret(
        root,
        &mut evaluation,
        &item,
        SecretWrite::Ciphertext {
            bytes: &ciphertext,
            recipients: &recipients,
            replace: false,
        },
    )
    .unwrap();

    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["account_attributes", "module_resource_resolution"]
    );
    assert_eq!(bundle.blobs.len(), 1);
    let declaration = &bundle.manifest.declarations[0];
    assert_eq!(declaration.kind, "ensure_user");
    assert_eq!(declaration.arguments, [json!("alice")]);
    assert!(declaration.attributes.is_empty());
    let content = declaration.content.as_ref().unwrap();
    assert!(matches!(content.priority, Priority::Normal));
    assert!(matches!(content.origin, ContentOrigin::Literal));
    let BlobData::Sensitive { secret_parts } = &content.data else {
        panic!("expected sensitive password hash content");
    };
    assert_eq!(
        secret_parts,
        &[BlobFragment::Secret {
            blob: format!("{:x}", Sha256::digest(&ciphertext)),
            item,
            recipients: recipients.to_vec(),
            format: SecretFormat::Raw,
        }]
    );
    let (digest, bytes) = bundle.blobs.first_key_value().unwrap();
    assert_eq!(bytes, &ciphertext);
    let mut decrypted = Vec::new();
    age::Decryptor::new(bytes.as_slice())
        .unwrap()
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .unwrap()
        .read_to_end(&mut decrypted)
        .unwrap();
    assert_eq!(decrypted, password_hash);

    let original = json!(bundle.manifest);
    let secret = &original["declarations"][0]["content"]["secret_parts"][0];
    let mut user_secret = secret.clone();
    user_secret["item"]["user"] = json!("alice");
    let mut formatted_secret = secret.clone();
    formatted_secret["format"] = json!("json_string");
    for (parts, capabilities) in [
        (
            json!([]),
            json!(["account_attributes", "module_resource_resolution"]),
        ),
        (
            json!([secret, secret]),
            json!(["account_attributes", "module_resource_resolution"]),
        ),
        (
            json!([user_secret]),
            json!(["account_attributes", "module_resource_resolution"]),
        ),
        (
            json!([formatted_secret]),
            json!([
                "account_attributes",
                "module_resource_resolution",
                "secret_format"
            ]),
        ),
        (
            json!([{"kind": "literal", "blob": digest}]),
            json!(["account_attributes", "module_resource_resolution"]),
        ),
    ] {
        let mut manifest = original.clone();
        manifest["required_capabilities"] = capabilities;
        manifest["declarations"][0]["content"]["secret_parts"] = parts;
        reject_manifest(&bundle, &manifest, "ensure_user");
    }
    let mut manifest = original;
    manifest["declarations"][0]["content"] =
        json!({"blob": digest, "origin": {"kind": "literal"}, "priority": "normal"});
    reject_manifest(&bundle, &manifest, "ensure_user");
}

#[test]
fn target_checks_shell_membership_and_uid_conflicts() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let name = format!("dotm-users-test-{}", std::process::id());
    assert!(nix::unistd::User::from_name(&name).unwrap().is_none());
    let uid = nix::unistd::getuid().as_raw();
    let mut code = format!(
        "account {name:?}, nologin: true\nfor_user({name:?}) {{ login_shell '/usr/bin/bash' }}\n"
    );
    if uid != 0 {
        code.push_str(&format!("account {name:?}, uid: {uid}\n"));
    }
    put(root, HOST, &code);
    let plan = dotm::target::plan(&build(root), None);
    assert!(
        plan.errors.iter().any(|issue| issue.message.contains("login_shell")
            && issue.message.contains("nologin")),
        "{plan:?}"
    );
    if uid != 0 {
        assert!(
            plan.errors
                .iter()
                .any(|issue| issue.message.contains("already used")),
            "{plan:?}"
        );
    }

    put(
        root,
        HOST,
        &format!(
            "account {name:?}, primary_group: 'dotm_no_such_primary', groups: 'dotm_no_such_group'"
        ),
    );
    let bundle = build(root);
    let machine = dotm::config::MachineSettings::default();
    let mut plan = dotm::target::plan_with_snapshot(&bundle, &machine, None);
    plan.preview_packages(&bundle, &machine);
    let errors = format!("{:?}", plan.errors);
    assert!(errors.contains("dotm_no_such_primary"), "{errors}");
    assert!(errors.contains("dotm_no_such_group"), "{errors}");
}

#[test]
fn target_password_plan_redacts_hash_and_blocks_unprivileged_shadow_reads() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let identity = root.join("host.key");
    let recipient = dotm::secrets::init(&identity).unwrap();
    let name = format!("dotm-users-test-{}", std::process::id());
    put(
        root,
        HOST,
        &format!(
            "age_key key: {recipient:?}\nuse_module 'system/users', users: {{{name:?} => {{password_hash_secret: 'login-hash', locked: true}}}}"
        ),
    );
    let mut evaluation = evaluate(root, "lab").unwrap();
    let item = SecretItem {
        name: "login-hash".into(),
        user: None,
    };
    let hash = "$6$fixture$synthetic-password-hash-for-target-planning";
    let recipients = [recipient];
    let mut ciphertext = Vec::new();
    encrypt_into(
        format!("{hash}\r\n").as_bytes(),
        &mut ciphertext,
        encryptor(&recipients).unwrap(),
    )
    .unwrap();
    write_secret(
        root,
        &mut evaluation,
        &item,
        SecretWrite::Ciphertext {
            bytes: &ciphertext,
            recipients: &recipients,
            replace: false,
        },
    )
    .unwrap();
    let machine = dotm::config::MachineSettings {
        host_age_identity: Some(identity),
        ..Default::default()
    };
    let plan = dotm::target::plan_with_snapshot(&build(root), &machine, None);
    assert!(
        plan.errors.is_empty() && plan.incomplete_reasons.is_empty(),
        "{plan:?}"
    );
    let output = json!({
        "accounts": plan.accounts, "errors": plan.errors, "incomplete_reasons": plan.incomplete_reasons,
    });
    let password = output["accounts"][0]["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["attribute"] == "password")
        .unwrap();
    assert_eq!(password["before"], "<redacted>");
    assert_eq!(password["after"], "<redacted>");
    assert_eq!(password["needs_change"], true);
    assert!(!output.to_string().contains(hash));
    assert!(!format!("{plan:?}").contains(hash));

    if fs::File::open("/etc/shadow")
        .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
    {
        put(root, HOST, "account 'root', locked: true");
        let plan = dotm::target::plan_with_snapshot(&build(root), &machine, None);
        assert!(plan.errors.is_empty(), "{plan:?}");
        assert_eq!(plan.incomplete_reasons.len(), 1, "{plan:?}");
        assert!(
            plan.incomplete_reasons[0].message.contains("/etc/shadow"),
            "{plan:?}"
        );
        assert!(plan.needs_privilege());
    }
}

#[test]
fn target_merges_groups_and_rejects_cross_declaration_conflicts() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let name = format!("dotm-users-test-{}", std::process::id());
    let plan = |options: &str| {
        put(
            root,
            HOST,
            &format!("{options}\n").replace("ACCOUNT", &format!("{name:?}")),
        );
        dotm::target::plan(&build(root), None)
    };
    let groups = |plan: dotm::target::Plan| {
        assert!(
            plan.errors.is_empty() && plan.incomplete_reasons.is_empty(),
            "{plan:?}"
        );
        let row = plan.accounts[0]
            .attributes
            .iter()
            .find(|row| row.attribute == "groups")
            .unwrap();
        (row.after.clone(), row.sources.len())
    };
    assert_eq!(
        groups(plan(
            r#"
        account ACCOUNT, groups: default(["wheel", "audio"])
        account ACCOUNT, groups: force(["staff", "wheel"])
        account ACCOUNT, remove_groups: "video"
    "#
        )),
        (json!(["audio", "staff", "wheel"]), 3)
    );
    assert_eq!(
        groups(plan(
            r#"
        account ACCOUNT, groups: default("wheel"), groups_mode: :exact
        account ACCOUNT, groups: force([])
    "#
        )),
        (json!([]), 2)
    );
    for (options, expected) in [
        (
            "account ACCOUNT, groups: 'wheel'\naccount ACCOUNT, remove_groups: 'wheel'",
            "overlap",
        ),
        (
            "account ACCOUNT, groups_mode: :exact\naccount ACCOUNT, remove_groups: 'wheel'",
            "cannot be used",
        ),
        (
            "account ACCOUNT, locked: false",
            "without a usable password",
        ),
        ("account ACCOUNT, move_home: true", "requires home"),
    ] {
        let plan = plan(options);
        assert!(
            plan.errors
                .iter()
                .any(|issue| issue.message.contains(expected)),
            "{plan:?}"
        );
    }
    let plan = plan("account ACCOUNT, move_home: true\naccount ACCOUNT, home: '/srv/target'");
    assert!(plan.errors.is_empty(), "{plan:?}");
}

#[test]
fn target_rejects_root_and_unknown_attributes_in_a_verified_bundle() {
    let workspace = TempDir::new().unwrap();
    put(workspace.path(), HOST, "account 'root'");
    let mut bundle = build(workspace.path());
    let attributes = &mut bundle.manifest.declarations[0].attributes;
    attributes.insert("uid".into(), json!({"$dotm": "force", "value": 1200}));
    attributes.insert("groups_mode".into(), json!("exact"));
    attributes.insert("unknown".into(), json!(true));
    let plan = dotm::target::plan(&bundle, None);
    for expected in [
        "uid cannot be set for root",
        "groups_mode cannot be set for root",
        "unsupported account",
    ] {
        assert!(
            plan.errors
                .iter()
                .any(|issue| issue.message.contains(expected)),
            "{plan:?}"
        );
    }
}
