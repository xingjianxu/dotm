#[path = "support/bundle_assertions.rs"]
mod bundle_assertions;

#[path = "support/ssh_keys.rs"]
mod ssh_keys;

use ssh_keys::public_key;

#[path = "support/workspace.rs"]
mod workspace;

use workspace::{host, put};

use std::fs;
use std::path::Path;

use dotm::build::{ContentOrigin, FileData, FileFragment, Priority, SecretFormat, evaluate};
use dotm::bundle::{BlobData, Cache, VerifiedBundle, read_verified};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const HOST: &str = "hosts/lab.rb";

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
  password_hash: force('$6$fixture$synthetic-password-hash-for-packaging')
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
        FileData::Plain { bytes } if bytes == b"$6$fixture$synthetic-password-hash-for-packaging"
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
fn account_rejects_invalid_and_secret_password_hashes() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab/one.erb",
        "<%= secret('@/secrets/hash.age') %>",
    );
    put(root, "hosts/lab/plain.erb", "synthetic-plaintext");
    for expression in [
        "'synthetic-plaintext'",
        "'$12345678901'",
        "'!$6$salt$longhash'",
        "'*$6$salt$longhash'",
        "'$6$salt$bad hash'",
        "'$6$salt$bad:hash'",
        r#""$6$salt$badhash\n""#,
        r#""$6$salt$badhash\r\n""#,
        r#""$6$salt$非ascii""#,
        "nil",
        "123",
        "template('plain.erb')",
        "template('one.erb')",
        "secret('@/secrets/hash.age')",
        "concat(secret('@/secrets/hash.age'))",
        "secret('@/secrets/hash.age', format: :json_string)",
    ] {
        rejects(
            root,
            &format!("default_user 'alice'\naccount 'alice', password_hash: default({expression})"),
            "account password_hash must be a valid crypt(3) password hash",
        );
    }
}

fn authorized_keys<'a>(bundle: &'a VerifiedBundle, user: &str) -> &'a str {
    let file = bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| {
            entry.kind == "file"
                && entry.arguments == [json!("~/.ssh/authorized_keys")]
                && entry.target_user.as_deref() == Some(user)
        })
        .unwrap_or_else(|| panic!("missing authorized_keys for {user}"));
    assert_eq!(file.attributes["mode"], 0o600);
    let BlobData::Plain { blob } = &file.content.as_ref().unwrap().data else {
        panic!("authorized_keys must contain plain public keys");
    };
    std::str::from_utf8(&bundle.blobs[blob]).unwrap()
}

#[test]
fn users_forward_ssh_fields_to_each_account() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("keys")).unwrap();
    let inline_key = public_key(&root.join("keys/inline.pub"));
    let key_from_file = public_key(&root.join("keys/from-file.pub"));
    host(
        root,
        format!(
            r#"
use_module "system/users", users: {{
  alice: {{identity_secret: "@/secrets/alice.age", identity_file: "~/.ssh/id_work", authorized_keys: {inline_key:?}}},
  bob: {{authorized_keys_files: "keys/from-file.pub"}}
}}
"#
        ),
    );
    let result = evaluate(root, "lab").unwrap();
    assert!(result.inputs.reusable);
    assert!(result.inputs.read_files.contains_key("keys/from-file.pub"));
    let identity = result
        .declarations
        .iter()
        .find(|entry| entry.kind == "file" && entry.arguments == [json!("~/.ssh/id_work")])
        .expect("missing SSH identity");
    assert_eq!(identity.target_user.as_deref(), Some("alice"));
    assert_eq!(identity.attributes["mode"], 0o600);
    let FileData::Sensitive { fragments } = &identity.content.as_ref().unwrap().data else {
        panic!("identity must contain an encrypted reference");
    };
    let [FileFragment::Secret { item, format, .. }] = fragments.as_slice() else {
        panic!("expected exactly one identity reference");
    };
    assert_eq!(item.name, "secrets/alice.age");
    assert_eq!(*format, SecretFormat::Raw);

    for (user, key) in [("alice", inline_key), ("bob", key_from_file)] {
        let file = result
            .declarations
            .iter()
            .find(|entry| {
                entry.kind == "file"
                    && entry.arguments == [json!("~/.ssh/authorized_keys")]
                    && entry.target_user.as_deref() == Some(user)
            })
            .unwrap_or_else(|| panic!("missing authorized_keys for {user}"));
        assert_eq!(file.attributes["mode"], 0o600);
        let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
            panic!("authorized_keys must contain plain public keys");
        };
        assert_eq!(bytes, format!("{key}\n").as_bytes());
    }
}

#[test]
fn authorized_keys_file_list_from_a_feature_preserves_order_and_deduplicates() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir_all(root.join("keys/ssh")).unwrap();
    let first = public_key(&root.join("keys/ssh/xingjian.pub"));
    let second = public_key(&root.join("keys/ssh/other.pub"));
    put(root, "keys/ssh/duplicate.pub", format!("{second}\n"));
    put(
        root,
        "features/access/feature.rb",
        r#"account target_user, authorized_keys_files: %w[
  keys/ssh/other.pub keys/ssh/xingjian.pub keys/ssh/other.pub keys/ssh/duplicate.pub
]"#,
    );
    host(
        root,
        r#"default_user "alice"
use_feature "access""#,
    );
    assert_eq!(
        authorized_keys(&build(root), "alice"),
        format!("{second}\n{first}\n")
    );
}

#[test]
fn rejects_invalid_authorized_keys_files_during_build() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir_all(root.join("keys/ssh")).unwrap();
    let key = public_key(&root.join("keys/ssh/xingjian.pub"));
    put(root, "keys/ssh/blank.pub", " \t\r\n");
    put(root, "keys/ssh/invalid.pub", "ssh-ed25519 AAAA\n");
    put(root, "keys/ssh/multiline.pub", format!("{key}\n{key}\n"));
    let absolute_path = root.join("keys/ssh/xingjian.pub");
    for (value, diagnostic) in [
        ("[]", "authorized_keys_files must not be empty"),
        ("0", "relative to the workspace"),
        (&format!("{absolute_path:?}"), "relative to the workspace"),
        ("'../outside.pub'", "leaves workspace"),
        ("'keys/ssh'", "not a regular input file"),
        ("'keys/missing.pub'", "cannot read keys/missing.pub"),
        ("'keys/ssh/blank.pub'", "valid OpenSSH public-key line"),
        ("'keys/ssh/invalid.pub'", "valid OpenSSH public-key line"),
        ("'keys/ssh/multiline.pub'", "valid OpenSSH public-key line"),
    ] {
        rejects(
            root,
            &format!("default_user 'alice', authorized_keys_files: {value}"),
            diagnostic,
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
        r#"default_user "operator", nopasswd: false
use_module "system/users", users: {
  "service" => {system: true, create_home: false, shell: :nologin},
  "bob" => {shell: nil, groups_mode: :exact, groups: []},
  "alice" => {
    comment: "Alice", system: false, uid: 1050, primary_group: "staff",
    home: "/srv/alice", create_home: true, move_home: true, groups: ["wheel", "audio", "wheel"],
    groups_mode: :append, remove_groups: "video", shell: "/usr/bin/fish",
    shell_on_withdrawal: "/usr/bin/bash", linger: true, locked: false
  },
  "guest" => {groups_mode: nil, groups: nil, remove_groups: nil, comment: nil, password_hash: nil},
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
        .filter(|item| item.kind == "ensure_user" && item.module_origin.is_some())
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
            format!(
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
        ("{alice: {nopasswd: 'yes'}}", "nopasswd"),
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
            "{alice: {password_hash_secret: '@/secrets/hash.age'}}",
            "unknown keys",
        ),
        (
            "{alice: {password_hash: 'plaintext-fixture'}}",
            "crypt(3) password hash",
        ),
        (
            "{alice: {password_hash: '$6$salt$bad:hash'}}",
            "crypt(3) password hash",
        ),
        (
            "{alice: {password_hash: secret('@/secrets/hash.age')}}",
            "ordinary Ruby values",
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
    let error = bundle_assertions::read_with_bundle_manifest(bundle, manifest).unwrap_err();
    assert_eq!(error.exit_code(), 4, "{error}");
    assert!(error.to_string().contains(expected), "{error}");
}

#[test]
fn default_and_explicit_accounts_share_one_sudoers_declaration() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        HOST,
        r#"default_user "earlier"
default_user "chris"
account target_user, uid: 2018
account "ada", nopasswd: true
account "ada", nopasswd: true
account "disabled", nopasswd: false
account "root", nopasswd: true
use_module "system/users", users: {
  "bo" => {nopasswd: true},
  "chris" => {groups: "wheel"},
  "dave" => {nopasswd: false},
  "eve" => {}
}
"#,
    );
    let bundle = build(root);
    assert_eq!(bundle.manifest.default_user.as_deref(), Some("chris"));
    assert_eq!(bundle.manifest.format_version, 2);
    assert!(
        bundle
            .manifest
            .required_capabilities
            .iter()
            .any(|capability| capability == "account_sudoers")
    );
    let declarations = &bundle.manifest.declarations;
    let account = |name| {
        declarations
            .iter()
            .filter(move |item| item.kind == "ensure_user" && item.arguments == [json!(name)])
    };
    assert_eq!(account("earlier").count(), 0);
    assert!(account("chris").any(|item| item.attributes.get("uid") == Some(&json!(2018))));
    assert!(account("chris").any(|item| item.attributes.get("groups") == Some(&json!(["wheel"]))));
    assert!(account("bo").next().is_some());
    assert!(account("dave").next().is_some());
    let sudoers: Vec<_> = declarations
        .iter()
        .filter(|item| item.kind == "account_sudoers")
        .collect();
    assert_eq!(sudoers.len(), 1);
    assert_eq!(
        sudoers[0].arguments,
        [json!("ada"), json!("bo"), json!("chris")]
    );
    assert!(sudoers[0].attributes.is_empty());
    assert!(sudoers[0].content.is_none());
    assert!(sudoers[0].target_user.is_none());
    assert_eq!(
        declarations
            .iter()
            .filter(|item| item.kind == "packages" && item.arguments == [json!("sudo")])
            .count(),
        1
    );
}

#[test]
fn default_user_creates_with_account_even_when_sudo_is_disabled() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    for (code, name) in [
        ("default_user 'alice', nopasswd: false", "alice"),
        (
            "default_user 'alice'\naccount target_user, nopasswd: false",
            "alice",
        ),
        ("default_user 'root'", "root"),
    ] {
        put(root, HOST, code);
        let bundle = build(root);
        let declarations = &bundle.manifest.declarations;
        let evaluated = json!(evaluate(root, "lab").unwrap());
        assert_eq!(evaluated["default_user"], name, "{code}");
        assert_eq!(bundle.manifest.format_version, 1, "{code}");
        assert!(
            declarations
                .iter()
                .any(|item| { item.kind == "ensure_user" && item.arguments == [json!(name)] }),
            "{code}"
        );
        assert!(
            declarations.iter().all(|item| item.kind == "ensure_user"),
            "{code}"
        );
    }
}

#[test]
fn default_user_forwards_and_validates_password_hash() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let first = "$6$fixture$first-default-user-password-hash";
    let second = "$6$fixture$second-default-user-password-hash";

    put(
        root,
        HOST,
        format!("default_user 'alice', password_hash: '{first}'"),
    );
    let bundle = build(root);
    let declaration = bundle
        .manifest
        .declarations
        .iter()
        .find(|item| item.kind == "ensure_user" && item.arguments == [json!("alice")])
        .unwrap();
    let content = declaration.content.as_ref().unwrap();
    assert!(matches!(content.priority, Priority::Normal));
    assert!(matches!(content.origin, ContentOrigin::Literal));
    let expected_digest = format!("{:x}", Sha256::digest(first.as_bytes()));
    let BlobData::Plain { blob } = &content.data else {
        panic!("expected plain password hash content");
    };
    assert_eq!(blob, &expected_digest);
    assert_eq!(bundle.blobs.get(blob).unwrap(), first.as_bytes());

    let conflict_name = format!("dotm-default-user-conflict-{}", std::process::id());
    put(
        root,
        HOST,
        format!(
            "default_user '{conflict_name}', password_hash: '{first}'\naccount '{conflict_name}', password_hash: '{second}'\n"
        ),
    );
    let conflict = dotm::target::plan(&build(root), None);
    assert!(
        conflict
            .errors
            .iter()
            .any(|issue| issue.message.contains("conflicting password hash")),
        "{conflict:?}"
    );

    put(
        root,
        HOST,
        format!(
            "default_user '{conflict_name}', password_hash: default('{first}')\naccount '{conflict_name}', password_hash: force('{second}')\n"
        ),
    );
    let forced = dotm::target::plan(&build(root), None);
    assert!(forced.errors.is_empty(), "{forced:?}");

    rejects(
        root,
        "default_user 'alice', password_hash: 'plaintext'\ndefault_user 'bob'",
        "account password_hash must be a valid crypt(3) password hash",
    );
    rejects(
        root,
        "default_user 'alice', password_hash: force('$6$salt$bad:hash')",
        "account password_hash must be a valid crypt(3) password hash",
    );
}

#[test]
fn account_sudo_defaults_can_be_overridden_by_explicit_host_settings() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "features/users.rb",
        r#"use_module "system/users", users: {alice: {nopasswd: true}, bob: {nopasswd: true}}"#,
    );
    put(
        root,
        HOST,
        r#"default_user "alice", nopasswd: false
use_feature "users"
account "bob", nopasswd: false
"#,
    );
    let bundle = build(root);
    assert!(
        bundle
            .manifest
            .declarations
            .iter()
            .all(|item| item.kind == "ensure_user")
    );
    assert!(
        !bundle
            .manifest
            .required_capabilities
            .iter()
            .any(|capability| capability == "account_sudoers")
    );

    for code in [
        "account 'alice', nopasswd: 'yes'",
        "account 'alice', nopasswd: force(1)",
        "default_user 'alice', nopasswd: nil",
    ] {
        rejects(root, code, "nopasswd");
    }
}

#[test]
fn account_sudoers_rejects_untrusted_bundle_names_and_missing_capability() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, HOST, "default_user 'alice'");
    let bundle = build(root);
    let mut manifest = json!(bundle.manifest);
    manifest["required_capabilities"]
        .as_array_mut()
        .unwrap()
        .retain(|capability| capability != "account_sudoers");
    reject_manifest(&bundle, &manifest, "manifest capabilities");

    let mut manifest = json!(bundle.manifest);
    let declaration = manifest["declarations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["kind"] == "account_sudoers")
        .unwrap();
    declaration["arguments"] = json!(["%wheel"]);
    reject_manifest(&bundle, &manifest, "account_sudoers");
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
fn users_package_password_hash_as_plain_blob_without_age_key() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let password_hash = b"$6$fixture$synthetic-password-hash-for-packaging";
    put(
        root,
        HOST,
        "use_module 'system/users', users: {alice: {password_hash: '$6$fixture$synthetic-password-hash-for-packaging'}}",
    );
    assert!(evaluate(root, "lab").unwrap().inputs.reusable);

    let bundle = build(root);
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["account_attributes", "module_resource_resolution"]
    );
    assert!(bundle.manifest.age_recipient.is_none());
    assert_eq!(bundle.blobs.len(), 1);
    let declaration = &bundle.manifest.declarations[0];
    assert_eq!(declaration.kind, "ensure_user");
    assert_eq!(declaration.arguments, [json!("alice")]);
    assert!(declaration.attributes.is_empty());
    let content = declaration.content.as_ref().unwrap();
    assert!(matches!(content.priority, Priority::Normal));
    assert!(matches!(content.origin, ContentOrigin::Literal));
    let expected_digest = format!("{:x}", Sha256::digest(password_hash));
    let BlobData::Plain { blob } = &content.data else {
        panic!("expected plain password hash content");
    };
    assert_eq!(blob, &expected_digest);
    assert_eq!(bundle.blobs.get(blob).unwrap(), password_hash);

    let identity = age::pq::Identity::generate();
    let public = identity.to_public().to_string();
    let mut sensitive_manifest = json!(bundle.manifest);
    sensitive_manifest["age_recipient"] = json!(public);
    sensitive_manifest["required_capabilities"] = json!([
        "account_attributes",
        "module_resource_resolution",
        "secret_paths",
        "workspace_age_key"
    ]);
    sensitive_manifest["declarations"][0]["content"] = json!({
        "secret_parts": [{
            "kind": "secret",
            "blob": expected_digest,
            "item": {"name": "secrets/login-hash.age"}
        }],
        "origin": {"kind": "literal"},
        "priority": "normal"
    });
    reject_manifest(
        &bundle,
        &sensitive_manifest,
        "ensure_user does not accept sensitive content",
    );

    for bad_bytes in [
        b"not-a-hash".as_slice(),
        b"$6$fixture$synthetic-password-hash\n",
    ] {
        let bad_digest = format!("{:x}", Sha256::digest(bad_bytes));
        let mut manifest = json!(bundle.manifest);
        manifest["declarations"][0]["content"]["blob"] = json!(bad_digest);
        let error =
            bundle_assertions::read_with_blobs(&manifest, [(bad_digest.as_str(), bad_bytes)])
                .unwrap_err();
        assert_eq!(error.exit_code(), 4, "{error}");
        assert!(
            error.to_string().contains("invalid crypt(3) password hash"),
            "{error}"
        );
    }
}

#[test]
fn target_resolves_password_hash_priorities_and_conflicts() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let name = format!("dotm-users-test-{}", std::process::id());
    let first = "$6$fixture$first-synthetic-password-hash";
    let second = "$6$fixture$second-synthetic-password-hash";
    let plan = |body: &str| {
        put(root, HOST, body.replace("ACCOUNT", &format!("{name:?}")));
        dotm::target::plan(&build(root), None)
    };

    let same = plan(&format!(
        "account ACCOUNT, password_hash: '{first}'\naccount ACCOUNT, password_hash: '{first}'\n"
    ));
    assert!(same.errors.is_empty(), "{same:?}");
    let row = same.accounts[0]
        .attributes
        .iter()
        .find(|row| row.attribute == "password")
        .unwrap();
    assert_eq!(row.before, "<redacted>");
    assert_eq!(row.after, "<redacted>");
    assert!(row.needs_change);

    let conflict = plan(&format!(
        "account ACCOUNT, password_hash: '{first}'\naccount ACCOUNT, password_hash: '{second}'\n"
    ));
    assert!(
        conflict
            .errors
            .iter()
            .any(|issue| issue.message.contains("conflicting password hash")),
        "{conflict:?}"
    );

    let forced = plan(&format!(
        "account ACCOUNT, password_hash: default('{first}')\naccount ACCOUNT, password_hash: '{first}'\naccount ACCOUNT, password_hash: force('{second}')\n"
    ));
    assert!(forced.errors.is_empty(), "{forced:?}");
    let row = forced.accounts[0]
        .attributes
        .iter()
        .find(|row| row.attribute == "password")
        .unwrap();
    assert_eq!(row.after, "<redacted>");
    assert!(row.needs_change);
    assert!(!format!("{forced:?}").contains(second));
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
        format!(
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
fn target_merges_groups_and_rejects_cross_declaration_conflicts() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let name = format!("dotm-users-test-{}", std::process::id());
    let plan = |options: &str| {
        put(
            root,
            HOST,
            format!("{options}\n").replace("ACCOUNT", &format!("{name:?}")),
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
