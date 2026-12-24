#[path = "support/workspace.rs"]
mod test_workspace;

use std::fs;

use dotm::bundle::{Cache, VerifiedBundle, read_verified};
use dotm::target;
use serde_json::json;
use tempfile::TempDir;

fn build(cache: &Cache, root: &std::path::Path) -> VerifiedBundle {
    let built = cache.build(root, "lab").unwrap();
    read_verified(&fs::read(&built.info.path).unwrap(), &built.info.sha256).unwrap()
}

#[test]
fn evaluates_environment_and_resolves_path_order_in_target_plan() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::create_dir(root.join("features")).unwrap();
    fs::write(
        root.join("features/child.rb"),
        "env 'EDITOR', default('fallback')\n\
         env 'EMPTY', ''\n\
         env 'PATH', prepend: ['/same', last('/tail'), '/ordinary']\n",
    )
    .unwrap();
    fs::write(
        root.join("features/parent.rb"),
        "use_feature 'child'\n\
         env 'EDITOR', 'nested'\n\
         env 'PATH', prepend: [first('/first'), '/same'], append: ['/ordinary', '/post']\n",
    )
    .unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "use_feature 'parent'\nenv 'EDITOR', '$HOME \"literal\" # \\ path 中文'\n",
    )
    .unwrap();
    let cache = Cache::at(root.join("cache"));
    let verified = build(&cache, root);
    assert_eq!(verified.manifest.format_version, 2);
    assert_eq!(verified.manifest.required_capabilities, ["env"]);
    let plan = target::plan(&verified, None);
    assert!(plan.errors.is_empty(), "{:?}", plan.errors);
    let file = plan
        .resources
        .iter()
        .find(|resource| {
            resource.desired.path == std::path::Path::new("/var/lib/dotm/environment.json")
        })
        .expect("expected an environment snapshot");
    let target::DesiredKind::File {
        content: Some(bytes),
    } = &file.desired.kind
    else {
        panic!("expected published environment file");
    };
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        snapshot,
        json!({
            "version": 1,
            "vars": {"EDITOR": "$HOME \"literal\" # \\ path 中文", "EMPTY": ""},
            "path": {"prepend": ["/first", "/same", "/ordinary", "/tail"], "append": ["/post"]},
        })
    );
    assert_eq!(file.desired.uid, Some(0));
    assert_eq!(file.desired.mode, Some(0o644));
    assert_eq!(file.desired.sources["content"][0].path, "hosts/lab.rb");
}

#[test]
fn expands_user_path_fragments_before_deduplication_using_the_target_account() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    let account = nix::unistd::User::from_uid(nix::unistd::geteuid())
        .unwrap()
        .unwrap();
    let bin = account.dir.join(".local/bin");
    let tools = account.dir.join("tools");
    fs::write(
        root.join("hosts/lab.rb"),
        format!(
            "default_user {:?}, nopasswd: false\n\
             env 'PATH', prepend: ['/opt/bin', first('~/.local/bin')], append: [{:?}, last('~/tools')]\n",
            account.name, bin,
        ),
    )
    .unwrap();
    let mut verified = build(&Cache::at(root.join("cache")), root);
    assert_eq!(
        verified.manifest.required_capabilities,
        ["env", "env_user_home"]
    );
    let plan = target::plan(&verified, None);
    let snapshot = plan
        .environment
        .iter()
        .find(|entry| entry.account.as_deref() == Some(&account.name) && entry.entry.is_none())
        .unwrap();
    assert_eq!(
        snapshot.variables[0].after,
        Some(json!({"prepend": [bin, "/opt/bin"], "append": [tools]}))
    );

    for invalid in ["~/../bin", "~//bin", "~/./bin", "~/bin/", "~/bin:bad", "~/"] {
        verified.manifest.declarations[0]
            .attributes
            .insert("prepend".to_owned(), json!([invalid]));
        let plan = target::plan(&verified, None);
        assert!(
            plan.errors
                .iter()
                .any(|issue| issue.message.contains("PATH")),
            "{invalid}: {:?}",
            plan.errors
        );
    }
}

#[test]
fn rejects_invalid_literals_in_ruby_and_conflicting_forced_values_in_target() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    let host = root.join("hosts/lab.rb");
    let cache = Cache::at(root.join("cache"));
    for (declaration, name) in [
        ("env 'bad-name', 'literal'", "bad-name"),
        (r#"env 'BAD_TEXT', "bad\rvalue""#, "BAD_TEXT"),
        (r#"env 'BAD_TEXT', "bad\nvalue""#, "BAD_TEXT"),
        (r#"env 'BAD_TEXT', "bad\0value""#, "BAD_TEXT"),
        ("env 'PATH', prepend: ['relative/bin']", "PATH"),
        ("env 'PATH', ['/a:/b']", "PATH"),
        ("env 'PATH', prepend: '~/bin'", "PATH"),
        ("for_user('alice') { env 'PATH', append: '~/' }", "PATH"),
        ("for_user('alice') { env 'PATH', ['~/bin'] }", "PATH"),
        (
            "for_user('alice') { env 'PATH', append: '~/../bin' }",
            "PATH",
        ),
        (
            "for_user('alice') { env 'PATH', prepend: '~//bin' }",
            "PATH",
        ),
        ("for_user('alice') { env 'PATH', append: '~/bin/' }", "PATH"),
        (
            "for_user('alice') { env 'PATH', append: '~/bin:bad' }",
            "PATH",
        ),
        ("env 'TOKEN', secret('@/secrets/test.only.age')", "TOKEN"),
    ] {
        fs::write(&host, declaration).unwrap();
        let error = cache.build(root, "lab").unwrap_err().to_string();
        assert!(
            error.contains(name) && error.contains("hosts/lab.rb:1"),
            "{error}"
        );
    }
    fs::write(
        &host,
        "env 'EDITOR', force('one')\nenv 'EDITOR', force('two')\n",
    )
    .unwrap();
    let plan = target::plan(&build(&cache, root), None);
    assert!(plan.resources.is_empty());
    assert_eq!(plan.errors.len(), 1);
    assert!(plan.errors[0].message.contains("EDITOR"));
    assert_eq!(plan.errors[0].sources.len(), 2);
}

#[test]
fn selects_path_mode_and_rejects_malformed_target_candidates() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "env 'PATH', prepend: ['/fragment']\nenv 'PATH', force(['/replacement'])\n",
    )
    .unwrap();
    let cache = Cache::at(root.join("cache"));
    let mut package = build(&cache, root);
    let plan = target::plan(&package, None);
    assert_eq!(
        plan.environment[0].variables[0].after,
        Some(json!({"replace": ["/replacement"]}))
    );

    // Independently validate manifest data even when it did not come from Ruby.
    package.manifest.declarations[0]
        .attributes
        .insert("prepend".to_owned(), json!(["/unsafe:directory"]));
    let plan = target::plan(&package, None);
    assert_eq!(plan.errors.len(), 1);
    assert!(plan.errors[0].message.contains("PATH"));
    assert_eq!(plan.errors[0].sources[0].path, "hosts/lab.rb");
}

#[test]
fn publishes_systemd_environment_and_resolves_service_keys_independently() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::create_dir(root.join("features")).unwrap();
    fs::write(
        root.join("features/services.rb"),
        "systemd.env 'demo22.service', { 'SHARED' => default('fallback'), 'OTHER' => 'service' }\n",
    )
    .unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "use_feature 'services'\nenv 'SHARED', '$HOME # 中文'\nsystemd.env 'demo22.service', { 'SHARED' => 'explicit', 'PATH' => ['/bin', '/opt/custom'] }\n",
    )
    .unwrap();
    let verified = build(&Cache::at(root.join("cache")), root);
    assert_eq!(
        verified.manifest.required_capabilities,
        ["env", "systemd_environment", "systemd_unit"]
    );
    let plan = target::plan(&verified, None);
    // The development machine may place its unit directory behind a symlink.
    // Arch exercises publication of the actual drop-in in the dual-machine test.
    let drop_in_path = "/etc/systemd/system/demo22.service.d/60-dotm-environment.conf";
    let values_path = "/etc/systemd/system/demo22.service.d/60-dotm-environment.env";
    let unit_directory_is_symlink =
        fs::symlink_metadata("/etc/systemd/system").is_ok_and(|metadata| metadata.is_symlink());
    if unit_directory_is_symlink {
        assert_eq!(plan.errors.len(), 2, "{:?}", plan.errors);
        for path in [drop_in_path, values_path] {
            assert!(
                plan.errors.iter().any(|error| {
                    error.path.as_deref() == Some(std::path::Path::new(path))
                        && error.message.contains("symbolic link")
                }),
                "{path}: {:?}",
                plan.errors
            );
        }
    } else {
        assert!(plan.errors.is_empty(), "{:?}", plan.errors);
    }
    let files = plan
        .resources
        .iter()
        .map(|resource| {
            let target::DesiredKind::File {
                content: Some(bytes),
            } = &resource.desired.kind
            else {
                panic!("expected a generated file");
            };
            (
                resource.desired.path.to_str().unwrap(),
                std::str::from_utf8(bytes).unwrap(),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        files["/etc/environment.d/60-dotm-system.conf"],
        "SHARED=\"$$HOME # 中文\"\n"
    );
    if !unit_directory_is_symlink {
        assert_eq!(
            files[values_path],
            "OTHER=\"service\"\nPATH=\"/bin:/opt/custom\"\nSHARED=\"explicit\"\n"
        );
        assert_eq!(
            files[drop_in_path],
            format!("[Service]\nEnvironmentFile={values_path}\n")
        );
    }
}

#[test]
fn rejects_environment_for_timers_and_dynamic_service_path() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    let cache = Cache::at(root.join("cache"));
    for (declaration, message) in [
        (
            "systemd.env 'demo22.timer', { 'EDITOR' => 'vim' }",
            ".service",
        ),
        (
            "systemd.env 'demo22.service', { 'PATH' => { prepend: ['/opt/a'] } }",
            "PATH",
        ),
    ] {
        fs::write(root.join("hosts/lab.rb"), declaration).unwrap();
        let error = cache.build(root, "lab").unwrap_err().to_string();
        assert!(
            error.contains(message) && error.contains("hosts/lab.rb:1"),
            "{error}"
        );
    }
}

#[test]
fn modules_can_contribute_to_the_same_path_list() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::create_dir(root.join("modules")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "use_module '@/tools'\nuse_module '@/custom'",
    )
    .unwrap();
    fs::write(
        root.join("modules/tools.rb"),
        "env 'PATH', append: ['/tools']\n",
    )
    .unwrap();
    fs::write(
        root.join("modules/custom.rb"),
        "env 'PATH', prepend: ['/custom']\n",
    )
    .unwrap();
    let verified = build(&Cache::at(root.join("cache")), root);
    let plan = target::plan(&verified, None);
    assert!(plan.errors.is_empty(), "{:?}", plan.errors);
    let file = plan
        .resources
        .iter()
        .find(|resource| {
            resource.desired.path == std::path::Path::new("/var/lib/dotm/environment.json")
        })
        .expect("expected an environment snapshot");
    let target::DesiredKind::File {
        content: Some(bytes),
    } = &file.desired.kind
    else {
        panic!("expected environment snapshot");
    };
    let snapshot: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        snapshot["path"],
        json!({"prepend": ["/custom"], "append": ["/tools"]})
    );
}

#[test]
fn login_env_works_after_default_user_and_path_accepts_scalar_entries() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::create_dir(root.join("features")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        r#"
default_user "alice"
login_env "login", "sshd"
env "PATH", prepend: "/opt/lab/bin", scope: :system
env "PATH", prepend: first("/home/alice/.local/bin"), append: "/opt/alice/tools"
"#,
    )
    .unwrap();

    let eval = dotm::build::evaluate(root, "lab").unwrap();
    assert_eq!(eval.declarations[0].kind, "login_env");
    assert_eq!(eval.declarations[0].target_user, None);
    assert_eq!(
        eval.declarations[0].arguments,
        vec![json!("login"), json!("sshd")]
    );
    assert_eq!(eval.declarations[1].target_user, None);
    assert_eq!(
        eval.declarations[1].attributes["prepend"],
        json!(["/opt/lab/bin"])
    );
    assert_eq!(eval.declarations[2].target_user.as_deref(), Some("alice"));

    // Still rejected inside for_user or features
    fs::write(
        root.join("hosts/lab.rb"),
        "for_user('alice') { login_env 'sshd' }\n",
    )
    .unwrap();
    assert!(dotm::build::evaluate(root, "lab").is_err());

    fs::write(root.join("hosts/lab.rb"), "use_feature 'bad'\n").unwrap();
    fs::write(root.join("features/bad.rb"), "login_env 'sshd'\n").unwrap();
    assert!(dotm::build::evaluate(root, "lab").is_err());
}

#[test]
fn login_environment_has_an_explicit_manifest_capability() {
    let work = test_workspace::new();
    test_workspace::host(work.path(), "login_env 'login', 'sshd'\n");
    let output = Cache::at(work.path().join("cache"))
        .build(work.path(), "lab")
        .unwrap();
    let bundle = read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(bundle.manifest.required_capabilities, ["login_env"]);
    assert_eq!(bundle.manifest.declarations[0].arguments, ["login", "sshd"]);
}
