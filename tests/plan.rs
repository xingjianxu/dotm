use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::process::Command;

use dotm::bundle::{Cache, read_verified};
use dotm::state::{HOST_BINDING_SCHEMA, MANAGED_RESOURCES_SCHEMA, StatePaths};
use dotm::target::{Change, Plan, plan};
use nix::unistd::{User, geteuid};
use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;

fn workspace() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    fs::create_dir(root.path().join("features")).unwrap();
    root
}

fn preview(root: &TempDir) -> Plan {
    let cache = Cache::at(root.path().join("cache"));
    let output = cache.build(root.path(), "preview").unwrap();
    let bundle = read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
    let state = state_paths(root.path());
    plan(&bundle, Some(&state.read_managed_resources().unwrap()))
}

fn state_paths(root: &Path) -> StatePaths {
    StatePaths {
        database: root.join("state.db"),
        apply_lock: root.join("apply.lock"),
    }
}

#[test]
fn plan_merges_sources_and_leaves_live_files_untouched() {
    let root = workspace();
    let user = User::from_uid(geteuid()).unwrap().unwrap();
    let path = root.path().join("existing");
    let missing = root.path().join("missing");
    fs::write(&path, b"old\n").unwrap();
    fs::write(
        root.path().join("features/mode.rb"),
        format!(
            "file {:?}, content: \"feature\\n\", mode: force(0o755)\nfile {:?}, mode: force(0o755)\n",
            path, path,
        ),
    ).unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "default_user {:?}, nopasswd: false\nuse_feature 'mode'\nfile {:?}, content: \"host\\n\"\nfile {:?}, content: 'new'\n",
            user.name, path, missing,
        ),
    ).unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert_eq!(report.resources[0].change, Change::Update);
    let update = &report.resources[0];
    assert_eq!(update.desired.sources["mode"].len(), 2);
    assert_eq!(
        update.desired.sources["content"][0].path,
        "hosts/preview.rb"
    );
    assert_eq!(update.diff[0].before, "old\n");
    assert_eq!(update.diff[0].after, "host\n");
    assert_eq!(update.backup_path, Some(path.with_extension("bak")));
    assert_eq!(report.resources[1].change, Change::Add);
    assert_eq!(fs::read(path).unwrap(), b"old\n");
    assert!(!missing.exists());
    assert!(!state_paths(root.path()).database.exists());
}

#[test]
fn recursive_directory_defaults_yield_to_path_attributes_in_both_orders() {
    let root = workspace();
    let live = root.path().join("app");
    let tree = root.path().join("hosts/preview/tree");
    fs::create_dir_all(tree.join("subdir")).unwrap();
    fs::write(tree.join("secret"), "from the companion tree").unwrap();
    fs::write(tree.join("ordinary"), "default mode").unwrap();

    let user = User::from_uid(geteuid()).unwrap().unwrap();
    let inherited = format!(
        "directory {live:?}, source: 'tree', mode: 0o750, file_mode: 0o640, owner: {}, group: {}",
        user.uid.as_raw(),
        user.gid.as_raw()
    );
    let overrides = format!(
        "directory {live:?}, mode: 0o755\ndirectory {:?}, mode: 0o700\nfile {:?}, mode: 0o600",
        live.join("subdir"),
        live.join("secret")
    );
    for ruby in [
        format!("{overrides}\n{inherited}"),
        format!("{inherited}\n{overrides}"),
    ] {
        fs::write(root.path().join("hosts/preview.rb"), ruby).unwrap();
        let report = preview(&root);
        assert!(report.errors.is_empty(), "{report:?}");
        let at = |path: &Path| {
            report
                .resources
                .iter()
                .find(|r| r.desired.path == path)
                .unwrap()
        };
        assert_eq!(at(&live).desired.mode, Some(0o755));
        assert_eq!(at(&live.join("subdir")).desired.mode, Some(0o700));
        assert_eq!(at(&live.join("ordinary")).desired.mode, Some(0o640));
        let secret = at(&live.join("secret"));
        assert_eq!(secret.desired.mode, Some(0o600));
        assert_eq!(secret.desired.uid, Some(user.uid.as_raw()));
        assert_eq!(secret.desired.gid, Some(user.gid.as_raw()));
        assert!(
            matches!(&secret.desired.kind, dotm::target::DesiredKind::File { content: Some(bytes) } if bytes == b"from the companion tree")
        );
    }
}

#[test]
fn plan_reports_conflicts_with_sources_and_retains_other_results() {
    let root = workspace();
    let protected = root.path().join("protected");
    fs::create_dir(&protected).unwrap();
    fs::write(protected.join("keep"), b"untouched").unwrap();
    let other = root.path().join("other");
    let forced = root.path().join("forced");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "file {:?}, content: 'replace'\nfile {:?}, content: 'new'\nfile {:?}, content: force('a')\nfile {:?}, content: force('b')\n",
            protected, other, forced, forced,
        ),
    ).unwrap();

    let result = preview(&root);
    assert_eq!(result.resources[0].desired.path, other);
    assert_eq!(result.errors.len(), 2);
    assert_eq!(result.errors[0].attribute, Some("content"));
    assert_eq!(result.errors[0].sources[0].line, 3);
    assert_eq!(result.errors[0].sources[1].line, 4);
    assert_eq!(result.errors[1].attribute, Some("type"));
    assert_eq!(fs::read(protected.join("keep")).unwrap(), b"untouched");
}

#[test]
fn plan_compares_children_against_the_directory_it_will_create() {
    let root = workspace();
    let existing = root.path().join("existing-target");
    let link = root.path().join("replaced-link");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("child"), "desired").unwrap();
    symlink(&existing, &link).unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "directory {:?}\nfile {:?}, content: 'desired'\n",
            link,
            link.join("child")
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert_eq!(report.resources[0].change, Change::Update);
    assert_eq!(report.resources[1].change, Change::Add);
    assert_eq!(fs::read_link(&link).unwrap(), existing);
}

#[test]
fn symlink_attributes_merge_independently_and_compare_the_link_inode() {
    let root = workspace();
    let link = root.path().join("alias");
    symlink("./missing", &link).unwrap();
    let current = fs::symlink_metadata(&link).unwrap();
    let uid = current.uid() + 1;
    let gid = current.gid() + 1;
    fs::write(
        root.path().join("features/defaults.rb"),
        format!("symlink {link:?}, to: 'other', owner: force({uid}), group: default(0)"),
    )
    .unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!("use_feature 'defaults'\nsymlink {link:?}, to: './missing', group: {gid}"),
    )
    .unwrap();
    let result = preview(&root);
    assert!(result.errors.is_empty(), "{result:?}");
    assert!(result.incomplete_reasons.is_empty(), "{result:?}");
    let planned = &result.resources[0];
    assert_eq!(planned.change, Change::Update);
    assert_eq!(
        planned.desired.sources["owner"][0].path,
        "features/defaults.rb"
    );
    assert_eq!(planned.desired.sources["group"][0].path, "hosts/preview.rb");
    assert_eq!(planned.diff[0].before, current.uid());
    assert_eq!(planned.diff[0].after, uid);
    assert_eq!(planned.diff[1].before, current.gid());
    assert_eq!(planned.diff[1].after, gid);
    assert_eq!(planned.diff.len(), 2);
}

#[test]
fn plan_previews_backup_for_unmanaged_file_replaced_by_symlink() {
    let root = workspace();
    let original = root.path().join("original");
    let declared_backup = root.path().join("original.bak.1");
    fs::write(&original, "original data").unwrap();
    symlink("absent", root.path().join("original.bak")).unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "symlink {:?}, to: './new'\nfile {:?}, content: 'reserved'\n",
            original, declared_backup
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    let resource = &report.resources[0];
    assert_eq!(resource.diff[1].after, "./new");
    assert_eq!(
        resource.backup_path,
        Some(root.path().join("original.bak.2"))
    );
    assert_eq!(fs::read_to_string(original).unwrap(), "original data");
}

#[test]
fn plan_uses_managed_kind_and_real_disk_contents_without_writing_the_database() {
    let root = workspace();
    let state = state_paths(root.path());
    let matching = root.path().join("matching");
    let wrong_type = root.path().join("wrong-type");
    fs::write(&matching, "same").unwrap();
    fs::write(&wrong_type, "unexpected replacement").unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "file {:?}, content: 'same'\nfile {:?}, content: 'desired'\n",
            matching, wrong_type
        ),
    )
    .unwrap();
    let connection = Connection::open(&state.database).unwrap();
    connection.execute_batch(HOST_BINDING_SCHEMA).unwrap();
    assert_eq!(preview(&root).resources[0].change, Change::TakeOver);
    connection.execute_batch(MANAGED_RESOURCES_SCHEMA).unwrap();
    connection
        .execute(
            "INSERT INTO managed_resources VALUES (?1, 'file')",
            [matching.to_str().unwrap()],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO managed_resources VALUES (?1, 'symlink')",
            [wrong_type.to_str().unwrap()],
        )
        .unwrap();
    let before = fs::read(&state.database).unwrap();

    let report = preview(&root);
    assert_eq!(report.resources[0].change, Change::Unchanged);
    assert_eq!(report.resources[1].change, Change::Update);
    assert_eq!(
        report.resources[1].backup_path,
        Some(wrong_type.with_extension("bak"))
    );
    assert_eq!(fs::read(&state.database).unwrap(), before);
    assert!(!state.apply_lock.exists());
}

#[test]
fn invalid_plan_arguments_keep_json_and_diagnostics_separate() {
    let output = Command::new(env!("CARGO_BIN_EXE_dotm"))
        .args(["plan", "--json", "--missing-option"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["command"], "plan");
    assert_eq!(report["hosts"].as_array().unwrap().len(), 0);
    assert!(!report["errors"].as_array().unwrap().is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn overridden_owner_and_group_do_not_require_account_lookups() {
    let root = workspace();
    let user = User::from_uid(geteuid()).unwrap().unwrap();
    let path = root.path().join("owned");
    let uid = user.uid.as_raw();
    let gid = user.gid.as_raw();
    fs::write(
        root.path().join("features/fallback.rb"),
        format!(
            "file {:?}, content: 'fallback', owner: default('dotm-absent-owner'), group: 'dotm-absent-group'\n",
            path,
        ),
    ).unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "use_feature 'fallback'\nfile {:?}, content: 'new', owner: {uid}, group: {gid}\n",
            path
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    let desired = &report.resources[0].desired;
    assert_eq!(desired.uid, Some(uid));
    assert_eq!(desired.gid, Some(gid));
    assert_eq!(desired.sources["owner"][0].path, "hosts/preview.rb");
    assert_eq!(desired.sources["group"][0].path, "hosts/preview.rb");
}

#[test]
fn absolute_path_types_are_compared_before_resolving_the_target_user() {
    let root = workspace();
    let path = root.path().join("target");
    let feature = root.path().join("features/other.rb");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "for_user('dotm-absent-target') {{ use_feature 'other' }}\nsymlink force({:?}), to: './new'\n",
            path,
        ),
    ).unwrap();
    fs::write(&feature, format!("file {:?}, content: 'data'\n", path)).unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert_eq!(report.resources[0].change, Change::Add);

    fs::write(
        &feature,
        format!("file force({:?}), content: 'data'\n", path),
    )
    .unwrap();
    let report = preview(&root);
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(report.resources.is_empty());
    assert_eq!(report.errors[0].attribute, Some("type"));
    assert_eq!(report.errors[0].sources.len(), 2);

    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "file {:?}, content: force('other')\nfor_user('dotm-absent-target') {{ file {:?}, content: force('data') }}\n",
            path, path,
        ),
    ).unwrap();
    let report = preview(&root);
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(report.resources.is_empty());
    assert_eq!(report.errors[0].attribute, Some("content"));
    assert_eq!(report.errors[0].sources.len(), 2);
}

#[test]
fn plan_defers_resources_for_a_missing_explicitly_ensured_account() {
    let root = workspace();
    let name = "dotm-preview-new-account";
    assert!(User::from_name(name).unwrap().is_none());
    let known = root.path().join("independent");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "for_user({name:?}) {{ file '~/.dotm-config', content: 'new' }}\naccount {name:?}\nfile {known:?}, content: 'independent'\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert_eq!(report.resources.len(), 1);
    assert_eq!(report.resources[0].desired.path, known);
    assert!(User::from_name(name).unwrap().is_none());
}

#[test]
fn plan_reports_a_missing_unensured_account_even_with_another_ensure() {
    let root = workspace();
    fs::write(
        root.path().join("hosts/preview.rb"),
        "account 'dotm-preview-ensured'\nfor_user('dotm-preview-missing') { file '~/.dotm-config', content: 'new' }\n",
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.incomplete_reasons.len(), 1, "{report:?}");
    let reason = &report.incomplete_reasons[0];
    assert!(reason.message.contains("dotm-preview-missing"));
    assert_eq!(reason.sources[0].line, 2);
}

#[test]
fn plan_rejects_invalid_linger_and_conflicting_forced_values() {
    let root = workspace();
    let host = root.path().join("hosts/preview.rb");
    fs::write(&host, "account 'dotm-preview-new-account', linger: 'yes'\n").unwrap();

    let err = dotm::build::evaluate(root.path(), "preview").unwrap_err();
    assert!(
        err.to_string()
            .contains("account linger must be true or false"),
        "{err}"
    );

    fs::write(
        host,
        "account 'dotm-preview-new-account', linger: force(true)\naccount 'dotm-preview-new-account', linger: force(false)\n",
    )
    .unwrap();
    let report = preview(&root);
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].attribute, Some("linger"));
    assert_eq!(report.errors[0].sources.len(), 2);
}

#[test]
fn plan_detects_known_conflict_for_a_deferred_home_path() {
    let root = workspace();
    fs::write(
        root.path().join("hosts/preview.rb"),
        "account 'dotm-preview-new-account'\nfor_user('dotm-preview-new-account') do\n  file '~/.dotm-config', content: force('one')\n  file '~/./.dotm-config', content: force('two')\nend\n",
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(report.errors[0].attribute, Some("content"));
    assert_eq!(report.errors[0].sources.len(), 2);
}

#[test]
fn plan_reports_known_filesystem_conflict_before_creating_its_target_account() {
    let root = workspace();
    let directory = root.path().join("existing-directory");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("file"), "keep").unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\nfor_user('dotm-preview-new-account') {{ file {directory:?}, content: 'replacement' }}\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(report.errors[0].path.as_deref(), Some(directory.as_path()));
    assert_eq!(report.errors[0].attribute, Some("type"));
}

#[test]
fn plan_rejects_non_directory_parent_for_same_pending_account() {
    let root = workspace();
    fs::write(
        root.path().join("hosts/preview.rb"),
        "account 'dotm-preview-new-account'\nfor_user('dotm-preview-new-account') do\n  file '~/dir', content: 'file'\n  file '~/dir/child', content: 'child'\nend\n",
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(
        report.errors[0].path.as_deref(),
        Some(Path::new("~/dir/child"))
    );
    assert_eq!(report.errors[0].attribute, Some("type"));
    assert_eq!(report.errors[0].sources.len(), 2);
}

#[test]
fn plan_defers_merging_attributes_when_absolute_path_may_override_pending_type() {
    let root = workspace();
    let possible = root.path().join("config");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\nfor_user('dotm-preview-new-account') do\n  file '~/config', content: force('one')\n  file '~/config', content: force('two')\nend\nsymlink force({possible:?}), to: 'real'\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(
        report
            .deferred_resources
            .iter()
            .any(|item| item.account == "dotm-preview-new-account")
    );
}

#[test]
fn plan_defers_absolute_parent_when_pending_relative_directory_may_replace_it() {
    let root = workspace();
    let parent = root.path().join("settings");
    let child = parent.join("child");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\nfile {parent:?}, content: 'file'\nfile {child:?}, content: 'child'\nfor_user('dotm-preview-new-account') {{ directory force('~/settings') }}\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(report.resources.is_empty(), "{report:?}");
}

#[test]
fn plan_rejects_absolute_child_when_pending_alias_cannot_make_parent_a_directory() {
    let root = workspace();
    let parent = root.path().join("settings");
    let child = parent.join("child");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\nfile {parent:?}, content: 'file'\nfile {child:?}, content: 'child'\nfor_user('dotm-preview-new-account') {{ symlink force('~/settings'), to: 'elsewhere' }}\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(report.errors[0].path.as_deref(), Some(child.as_path()));
}

#[test]
fn plan_rejects_known_nonempty_directory_for_aliases_of_the_same_type() {
    let root = workspace();
    let directory = root.path().join("settings");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("keep"), "data").unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\nfile {directory:?}, content: 'absolute'\nfor_user('dotm-preview-new-account') {{ file '~/settings', content: 'relative' }}\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(report.errors[0].path.as_deref(), Some(directory.as_path()));
    assert!(report.errors[0].message.contains("nonempty directory"));
}

#[test]
fn plan_rejects_forced_content_conflict_when_alias_does_not_change_type() {
    let root = workspace();
    let file = root.path().join("settings");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\nfile {file:?}, content: 'absolute'\nfor_user('dotm-preview-new-account') do\n  file '~/settings', content: force('one')\n  file '~/settings', content: force('two')\nend\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(
        report.errors[0].path.as_deref(),
        Some(Path::new("~/settings"))
    );
    assert_eq!(report.errors[0].attribute, Some("content"));
}

#[test]
fn plan_rejects_child_of_forced_file_when_possible_directory_is_default() {
    let root = workspace();
    let directory = root.path().join("settings");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\ndirectory default({directory:?})\nfor_user('dotm-preview-new-account') do\n  file force('~/settings'), content: 'parent'\n  file '~/settings/child', content: 'child'\nend\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(
        report.errors[0].path.as_deref(),
        Some(Path::new("~/settings/child"))
    );
    assert_eq!(report.errors[0].attribute, Some("type"));
}

#[test]
fn plan_preserves_declaration_order_when_checking_a_possible_type_alias() {
    let root = workspace();
    let directory = root.path().join("settings");
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!(
            "account 'dotm-preview-new-account'\ndirectory {directory:?}\nfor_user('dotm-preview-new-account') do\n  file '~/settings', content: 'parent'\n  file '~/settings/child', content: 'child'\nend\n",
        ),
    )
    .unwrap();

    let report = preview(&root);
    assert_eq!(report.errors.len(), 1, "{report:?}");
    assert_eq!(
        report.errors[0].path.as_deref(),
        Some(Path::new("~/settings/child"))
    );
    assert_eq!(report.errors[0].attribute, Some("type"));
}

#[test]
fn module_resource_conflicts_require_host_values_and_keep_equal_sources() {
    let root = workspace();
    let path = root.path().join("live");
    fs::create_dir(root.path().join("modules")).unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        "use_module '@/a'\nuse_module '@/b'",
    )
    .unwrap();
    for (name, content) in [("a", "alice"), ("b", "bob")] {
        fs::write(
            root.path().join(format!("modules/{name}.rb")),
            format!("file {path:?}, content: {content:?}, mode: 0o600"),
        )
        .unwrap();
    }
    let report = preview(&root);
    assert!(report.resources.is_empty());
    assert_eq!(report.errors[0].attribute, Some("content"));
    assert_eq!(report.errors[0].sources.len(), 2);
    fs::write(
        root.path().join("hosts/preview.rb"),
        format!("use_module '@/a'\nuse_module '@/b'\nfile {path:?}, content: 'host'"),
    )
    .unwrap();
    let report = preview(&root);
    assert!(report.errors.is_empty(), "{report:?}");
    let file = &report.resources[0].desired;
    assert_eq!(file.mode, Some(0o600));
    assert_eq!(file.sources["mode"].len(), 2);
    assert_eq!(file.sources["content"][0].path, "hosts/preview.rb");
}

#[test]
fn defers_module_type_conflict_that_host_can_resolve_after_user_creation() {
    let root = workspace();
    fs::create_dir(root.path().join("modules")).unwrap();
    fs::write(
        root.path().join("hosts/preview.rb"),
        "account 'dotm-absent-target'\nfor_user('dotm-absent-target') { use_module '@/a'; use_module '@/b' }\nfile '/home/dotm-absent-target/.demo', content: 'chosen'",
    ).unwrap();
    fs::write(
        root.path().join("modules/a.rb"),
        "file '~/.demo', content: 'module'",
    )
    .unwrap();
    fs::write(root.path().join("modules/b.rb"), "directory '~/.demo'").unwrap();
    let plan = preview(&root);
    assert!(plan.errors.is_empty(), "{:?}", plan.errors);
    assert!(
        plan.deferred_resources
            .iter()
            .any(|r| r.account == "dotm-absent-target")
    );
}

#[test]
fn peer_defaults_require_resolution_independently_of_module_name() {
    let root = workspace();
    let p = root.path();
    let target = p.join("out");
    fs::create_dir(p.join("modules")).unwrap();
    for first in ["z", "a"] {
        let calls = format!("use_module '@/{first}'\nuse_module '@/n'\n");
        fs::write(p.join("hosts/preview.rb"), &calls).unwrap();
        for (name, content, mode) in [(first, "one", 0o600), ("n", "two", 0o644)] {
            fs::write(
                p.join(format!("modules/{name}.rb")),
                format!("file {target:?}, content: default({content:?}), mode: default({mode})"),
            )
            .unwrap();
        }
        let plan = preview(&root);
        for attr in ["mode", "content"] {
            assert!(
                plan.errors
                    .iter()
                    .any(|e| e.attribute == Some(attr) && e.sources.len() == 2),
                "{plan:?}"
            );
        }
        fs::write(
            p.join("hosts/preview.rb"),
            format!("{calls}file {target:?}, content: 'chosen', mode: 0o640"),
        )
        .unwrap();
        assert!(preview(&root).errors.is_empty());
        fs::write(p.join("hosts/preview.rb"), calls).unwrap();
        fs::copy(
            p.join(format!("modules/{first}.rb")),
            p.join("modules/n.rb"),
        )
        .unwrap();
        assert_eq!(
            preview(&root).resources[0].desired.sources["content"].len(),
            2
        );
    }
}
