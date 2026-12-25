#[path = "support/workspace.rs"]
mod test_workspace;

#[path = "support/build_report.rs"]
mod build_report;

#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;
use std::path::Path;
use std::process::Output;

use dotm::bundle::{BundleInfo, BundleSelector, Cache, read_verified};
use tempfile::TempDir;

#[path = "support/bundle_assertions.rs"]
mod bundle_assertions;

#[path = "bundle/service_identity.rs"]
mod service_identity;

use test_workspace::put;

fn build(root: &Path, home: &Path, fail_if_ruby_runs: bool) -> Output {
    let mut command = test_workspace::dotm(root);
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("XDG_CACHE_HOME")
        .args(["build", "--json", "--host", "lab"]);
    if fail_if_ruby_runs {
        command.env("PATH", "");
    }
    command.output().unwrap()
}

fn info(output: Output) -> BundleInfo {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    build_report::single_bundle(&output)
}

#[test]
fn builds_and_reuses_content_addressed_bundles_until_tracked_inputs_change() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice', nopasswd: false\nuse_feature 'demo'\n",
    );
    put(
        root,
        "features/demo.rb",
        "file '~/one', content: default(template('value.erb')), mode: force(0o600)\nfile '~/two', source: 'value.bin'\n",
    );
    put(root, "features/demo/value.erb", "first");
    put(root, "features/demo/value.bin", b"first");
    let cache_path = home.path().join(".cache/dotm/bundles");
    let cache = Cache::at(cache_path.clone());

    let first = info(build(root, home.path(), false));
    assert_eq!(
        first.path,
        cache_path.join(format!("{}.tar.zst", first.sha256))
    );
    let compressed = fs::read(&first.path).unwrap();
    let verified = read_verified(&compressed, &first.sha256).unwrap();
    assert_eq!(verified.manifest.format_version, 1);
    assert_eq!(verified.manifest.host, "lab");
    assert_eq!(
        verified.manifest.workspace_fingerprint,
        first.workspace_fingerprint
    );
    assert_eq!(verified.blobs.len(), 1);
    assert_eq!(verified.blobs.values().next().unwrap(), b"first");
    let file = &verified.manifest.declarations[0];
    assert_eq!(file.source.path, "features/demo.rb");
    assert_eq!(file.target_user.as_deref(), Some("alice"));
    assert_eq!(file.feature_calls[0].name, "demo");
    assert_eq!(file.attributes["mode"]["$dotm"], "force");
    assert_eq!(
        file.content.as_ref().unwrap().data,
        verified.manifest.declarations[1]
            .content
            .as_ref()
            .unwrap()
            .data
    );
    assert!(read_verified(&compressed[..compressed.len() / 2], &first.sha256).is_err());
    assert!(read_verified(&compressed, &"0".repeat(64)).is_err());

    for selector in [
        BundleSelector::Digest(&first.sha256),
        BundleSelector::Path(&first.path),
    ] {
        let located = cache.find_current(root, "lab", selector).unwrap().unwrap();
        assert_eq!(located.info.sha256, first.sha256);
        assert_eq!(located.bytes, compressed);
    }
    assert_eq!(info(build(root, home.path(), true)).sha256, first.sha256);

    // Old indices predate recursive input tracking or the new module source rules.
    let index_path = cache_path.join("index.json");
    put(
        root,
        "hosts/other.rb",
        "file '/tmp/other', content: 'unused'\n",
    );
    for version in [2, 5, 6, 7, 8, 9] {
        let other = cache.build(root, "other").unwrap();
        let mut old_index: serde_json::Value =
            serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
        old_index["version"] = version.into();
        fs::write(&index_path, serde_json::to_vec(&old_index).unwrap()).unwrap();
        assert!(
            cache
                .find_current(root, "lab", BundleSelector::Digest(&first.sha256))
                .unwrap()
                .is_none(),
            "old cache version {version} was reused"
        );
        assert!(!build(root, home.path(), true).status.success());
        assert_eq!(info(build(root, home.path(), false)).sha256, first.sha256);
        assert!(first.path.is_file());
        assert!(!other.info.path.exists());
        assert_eq!(info(build(root, home.path(), true)).sha256, first.sha256);
    }

    let mut previous = first;
    for latest in ["other", "third"] {
        put(root, "features/demo/value.erb", latest);
        assert!(
            cache
                .find_current(root, "lab", BundleSelector::Digest(&previous.sha256))
                .unwrap()
                .is_none()
        );
        let current = info(build(root, home.path(), false));
        assert_ne!(current.sha256, previous.sha256);
        assert_ne!(
            current.workspace_fingerprint,
            previous.workspace_fingerprint
        );
        let bytes = fs::read(&current.path).unwrap();
        let verified = read_verified(&bytes, &current.sha256).unwrap();
        let content = verified.manifest.declarations[0].content.as_ref().unwrap();
        let dotm::bundle::BlobData::Plain { blob } = &content.data else {
            panic!("expected ordinary file content");
        };
        assert_eq!(verified.blobs[blob], latest.as_bytes());
        previous = current;
    }

    put(
        root,
        "features/demo/imports.rb",
        "symlink '~/alias', to: 'one'\n",
    );
    // Files outside the declared inputs do not invalidate the cache.
    assert_eq!(info(build(root, home.path(), true)).sha256, previous.sha256);

    for path in ["hosts/lab/host.rb", "features/demo/feature.rb"] {
        put(root, path, "");
        assert!(
            cache
                .find_current(root, "lab", BundleSelector::Path(&previous.path))
                .unwrap()
                .is_none()
        );
        assert!(!build(root, home.path(), false).status.success());
        fs::remove_file(root.join(path)).unwrap();
    }
    fs::remove_file(root.join("features/demo/value.bin")).unwrap();
    assert!(
        cache
            .find_current(root, "lab", BundleSelector::Digest(&previous.sha256))
            .unwrap()
            .is_none()
    );
    assert!(!build(root, home.path(), false).status.success());
}

#[test]
fn reevaluates_ruby_io_that_was_not_captured_by_the_dsl() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "file '/tmp/demo', content: File.read(File.join('.', 'value'))\n",
    );
    put(root, "value", "first");
    let first = info(build(root, home.path(), false));
    assert!(!build(root, home.path(), true).status.success());
    put(root, "value", "second");
    let second = info(build(root, home.path(), false));
    assert_ne!(first.sha256, second.sha256);
    assert_ne!(first.workspace_fingerprint, second.workspace_fingerprint);
    let bytes = fs::read(second.path).unwrap();
    assert_eq!(
        read_verified(&bytes, &second.sha256)
            .unwrap()
            .blobs
            .values()
            .next()
            .unwrap(),
        b"second"
    );
}

#[test]
fn repairs_damaged_cache_and_keeps_only_recent_packages_per_host() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "file '/tmp/demo', source: 'value'\n");
    put(root, "hosts/other.rb", "packages 'git'\n");
    put(root, "hosts/lab/value", "zero");

    let cache = Cache::at(home.path().join(".cache/dotm/bundles"));
    let other = cache.build(root, "other").unwrap().info;
    let first = info(build(root, home.path(), false));
    fs::write(&first.path, b"damaged").unwrap();
    let rejected = cache.find_current(root, "lab", BundleSelector::Digest(&first.sha256));
    assert!(
        rejected
            .unwrap_err()
            .to_string()
            .contains("SHA-256 mismatch")
    );
    let repaired = info(build(root, home.path(), false));
    assert_eq!(repaired.sha256, first.sha256);
    let mut retained = Vec::new();
    for latest in ["one", "two", "three", "four", "five"] {
        put(root, "hosts/lab/value", latest);
        retained.push(info(build(root, home.path(), false)));
    }
    assert!(!first.path.exists());
    assert!(other.path.exists());
    assert!(retained.iter().all(|bundle| bundle.path.exists()));
}

#[test]
fn located_builds_keep_the_verified_bundle_during_concurrent_eviction() {
    let home = TempDir::new().unwrap();
    let cache = Cache::at(home.path().join("bundles"));
    let start = std::sync::Barrier::new(4);
    let paths = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                let (cache, start) = (&cache, &start);
                scope.spawn(move || {
                    let workspace = TempDir::new().unwrap();
                    start.wait();
                    (0..10)
                        .map(|round| {
                            let value = format!("{worker}-{round}");
                            put(
                                workspace.path(),
                                "hosts/lab.rb",
                                format!("file '/tmp/demo', content: '{value}'\n"),
                            );
                            let located =
                                cache.build_located(workspace.path(), "lab").unwrap().bundle;
                            assert_eq!(located.verified.sha256(), located.info.sha256);
                            assert_eq!(
                                located.verified.blobs.values().next().unwrap(),
                                value.as_bytes()
                            );
                            located.info.path
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(paths.iter().filter(|path| path.exists()).count(), 5);
}

#[test]
fn validates_archive_members_and_format_after_verifying_the_outer_digest() {
    use sha2::{Digest, Sha256};
    use tar::{Builder, Header};

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "file '/tmp/demo', content: 'original'\n",
    );
    let built = info(build(root, home.path(), false));
    let bytes = fs::read(built.path).unwrap();
    let verified = read_verified(&bytes, &built.sha256).unwrap();
    let manifest = serde_json::to_vec(&verified.manifest).unwrap();
    let digest = verified.blobs.keys().next().unwrap();
    let blob = format!("blobs/{digest}");

    let verify = |entries: &[(&str, &[u8])]| {
        let compressor = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
        let mut archive = Builder::new(compressor);
        for (path, data) in entries {
            let mut header = Header::new_ustar();
            header.set_size(data.len() as u64);
            archive.append_data(&mut header, path, *data).unwrap();
        }
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        read_verified(&bytes, &digest).unwrap_err().to_string()
    };
    assert!(
        verify(&[("manifest.json", &manifest), (&blob, b"altered")])
            .contains("SHA-256 mismatch for blob")
    );
    assert!(verify(&[("manifest.json", &manifest)]).contains("missing blob"));
    assert!(
        verify(&[("manifest.json", &manifest), ("manifest.json", &manifest)])
            .contains("duplicate manifest")
    );
    assert!(
        verify(&[("manifest.json", br#"{"format_version":93}"#)])
            .contains("unsupported manifest format version 93")
    );
}

#[test]
fn commits_packages_and_retries_pruning_when_an_expired_path_is_blocked() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "file '/tmp/demo', source: 'value'\n");
    put(root, "hosts/lab/value", "zero");
    let first = info(build(root, home.path(), false));
    let first_bytes = fs::read(&first.path).unwrap();
    fs::remove_file(&first.path).unwrap();
    fs::create_dir(&first.path).unwrap();
    fs::write(first.path.join("keep"), b"third-party content").unwrap();

    let mut latest = first.sha256.clone();
    for value in ["one", "two", "three", "four", "five"] {
        put(root, "hosts/lab/value", value);
        latest = info(build(root, home.path(), false)).sha256;
    }
    assert!(first.path.join("keep").exists());

    let index_path = first.path.parent().unwrap().join("index.json");
    let index =
        || serde_json::from_slice::<serde_json::Value>(&fs::read(&index_path).unwrap()).unwrap();
    assert_eq!(index()["pending_prune"][0], first.sha256);
    fs::remove_file(first.path.join("keep")).unwrap();
    fs::remove_dir(&first.path).unwrap();
    fs::write(&first.path, first_bytes).unwrap();

    assert_eq!(info(build(root, home.path(), true)).sha256, latest);
    assert!(!first.path.exists());
    assert_eq!(index()["pending_prune"], serde_json::json!([]));
}

#[test]
fn reuses_bundles_whose_ruby_only_joins_path_components() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "file '/tmp/demo', content: File.join('a', 'b')\n",
    );

    let first = info(build(root, home.path(), false));
    assert_eq!(info(build(root, home.path(), true)).sha256, first.sha256);
}

#[test]
fn package_sources_must_not_disagree_across_feature_expansions() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "use_feature 'one'\nuse_feature 'two'\n",
    );
    put(root, "features/one.rb", "packages 'cowsay'\n");
    put(root, "features/two.rb", "aur_packages 'cowsay'\n");
    let output = build(root, home.path(), false);
    assert_eq!(output.status.code(), Some(4));
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("cowsay"), "{message}");
    assert!(message.contains("features/one.rb:1"), "{message}");
    assert!(message.contains("features/two.rb:1"), "{message}");
}

#[test]
fn package_bundle_requires_package_support_and_preserves_host_default_user() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice', nopasswd: false\naur_packages 'hello'\n",
    );
    let result = info(build(root, home.path(), false));
    let verified = read_verified(&fs::read(result.path).unwrap(), &result.sha256).unwrap();
    let manifest = serde_json::to_value(&verified.manifest).unwrap();
    assert_eq!(manifest["format_version"], 2);
    assert_eq!(
        manifest["required_capabilities"],
        serde_json::json!(["packages"])
    );
    assert_eq!(manifest["default_user"], "alice");
}

#[test]
fn package_config_requires_builtin_provenance_and_target_capability() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "use_module 'network/dnsmasq'\nfile '/etc/dnsmasq.conf', mode: 0o600\n",
    );
    let built = info(build(root, home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    bundle_assertions::assert_capability_is_required(&bundle, "package_config_attributes");
    let native = bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| entry.attributes.contains_key("package_config"))
        .unwrap();
    assert_eq!(native.kind, "file");
    assert_eq!(native.arguments, ["/etc/dnsmasq.conf"]);
    assert_eq!(
        native.attributes["package_config"],
        serde_json::json!({"package": "dnsmasq", "service": "dnsmasq.service"})
    );
    let mode_override = bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| entry.attributes.contains_key("mode"))
        .unwrap();
    assert_eq!(mode_override.kind, "file");
    assert_eq!(mode_override.arguments, native.arguments);
    assert_eq!(mode_override.attributes["mode"], 0o600);
    assert!(!mode_override.attributes.contains_key("package_config"));

    let original = serde_json::to_value(&bundle.manifest).unwrap();
    let native_index = bundle
        .manifest
        .declarations
        .iter()
        .position(|entry| entry.attributes.contains_key("package_config"))
        .unwrap();
    for path in ["relative.conf", "/etc/../native.conf", "/"] {
        let mut manifest = original.clone();
        manifest["declarations"][native_index]["arguments"][0] = path.into();
        let error = bundle_assertions::read_with_manifest(&bundle, &manifest).unwrap_err();
        assert!(
            error.contains("absolute file path in system scope"),
            "{error}"
        );
    }

    for declaration in [
        "package_config '/etc/dnsmasq.conf', package: 'dnsmasq', content: 'workspace'",
        "package_config 'relative.conf', package: nil, content: 'workspace'",
        "for_user('alice') { package_config '/etc/dnsmasq.conf', package: nil, content: 'workspace' }",
    ] {
        put(root, "hosts/lab.rb", declaration);
        let output = build(root, home.path(), false);
        assert_eq!(output.status.code(), Some(2), "{declaration}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("package_config is only available in built-in modules and features"),
            "{stderr}"
        );
    }
}

#[test]
fn bundle_requires_actions_environment_and_packages_in_one_manifest() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice', nopasswd: false\naur_packages 'hello'\nenv 'EDITOR', 'vim'\naction 'refresh', watch: ['/tmp/dotm-capability'], command: ['/bin/true']\n",
    );
    let result = info(build(root, home.path(), false));
    let verified = read_verified(&fs::read(result.path).unwrap(), &result.sha256).unwrap();
    assert_eq!(verified.manifest.format_version, 2);
    assert_eq!(
        verified.manifest.required_capabilities,
        ["action", "env", "packages"]
    );
    assert_eq!(verified.manifest.default_user.as_deref(), Some("alice"));
}

#[test]
fn systemd_units_require_the_systemd_capability() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let units = "systemd.enable 'backup.timer', priority: :force\nfor_user('alice') { systemd.enable 'backup.timer' }\n";
    put(workspace.path(), "hosts/lab.rb", units);
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.required_capabilities, ["systemd_unit"]);
    assert_eq!(
        bundle.manifest.declarations[1].target_user.as_deref(),
        Some("alice")
    );
    put(
        workspace.path(),
        "hosts/lab.rb",
        format!(
            "{units}env 'DOTM_SYSTEMD_CAP', 'value'\npackages 'hello'\naction 'service', watch: ['/tmp/probe'], command: ['/usr/bin/true']\n"
        ),
    );
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(
        bundle.manifest.required_capabilities,
        ["action", "env", "packages", "systemd_unit"]
    );
}

#[test]
fn recursive_directory_cache_checks_membership_modes_bytes_links_and_legacy_rejection() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let home = TempDir::new().unwrap();
    put(root, "hosts/lab.rb", "directory '/demo', source: 'tree'");
    put(root, "hosts/lab/tree/first", "x");
    let tree = root.join("hosts/lab/tree");
    symlink("first", tree.join("link")).unwrap();
    let mut previous = info(build(root, home.path(), false));
    assert_eq!(info(build(root, home.path(), true)).sha256, previous.sha256);
    let mut changed = || {
        assert!(!build(root, home.path(), true).status.success());
        let next = info(build(root, home.path(), false));
        assert_ne!(previous.sha256, next.sha256);
        previous = next;
    };
    put(&tree, "new", "y");
    changed();
    fs::set_permissions(tree.join("first"), fs::Permissions::from_mode(0o711)).unwrap();
    changed();
    put(&tree, "first", "z");
    changed();
    fs::remove_file(tree.join("link")).unwrap();
    symlink("../other", tree.join("link")).unwrap();
    changed();
    fs::remove_file(tree.join("new")).unwrap();
    changed();
    put(&tree, "new-empty/.keep", "");
    changed();
    put(root, "hosts/lab/tree.dotm-tree.json", "{}");
    for cached in [false, true] {
        let rejected = build(root, home.path(), cached);
        assert!(!rejected.status.success());
        if !cached {
            assert!(String::from_utf8_lossy(&rejected.stderr).contains("migrate"));
        }
    }
}

#[test]
fn builds_wait_until_running_imports_have_published_their_tree() {
    use std::sync::mpsc;
    use std::time::Duration;

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        "directory '/demo', source: 'tree'",
    );
    put(
        workspace.path(),
        "hosts/lab/tree/pending",
        "uncommitted import bytes",
    );
    let lock = fs::File::open(workspace.path()).unwrap();
    lock.lock().unwrap();
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        let root = workspace.path();
        let cache_home = home.path();
        let thread = scope.spawn(move || {
            let result = build(root, cache_home, false);
            sender.send(()).unwrap();
            result
        });
        let premature = receiver.recv_timeout(Duration::from_millis(300)).is_ok();
        fs::remove_file(root.join("hosts/lab/tree/pending")).unwrap();
        put(root, "hosts/lab/tree/final", "published bytes");
        lock.unlock().unwrap();
        let built = info(thread.join().unwrap());
        assert!(!premature, "packed a directory during import publication");
        let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
        assert_eq!(bundle.blobs.values().next().unwrap(), b"published bytes");
    });
}

#[test]
fn upgrading_cache_prunes_superseded_artifacts_and_preserves_the_rebuilt_digest() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab.rb", "file '/demo', source: 'value'");
    put(root, "hosts/lab/value", "old");
    let old = info(build(root, home.path(), false));
    put(root, "hosts/lab/value", "current");
    let current = info(build(root, home.path(), false));
    let dir = current.path.parent().unwrap();
    let index_path = dir.join("index.json");
    let mut index: serde_json::Value =
        serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
    let pending_digest = "a".repeat(64);
    let pending = dir.join(format!("{pending_digest}.tar.zst"));
    fs::write(&pending, "previously pending").unwrap();
    let unrelated = dir.parent().unwrap().join("unrelated.tar.zst");
    fs::write(&unrelated, "keep").unwrap();
    index["version"] = 2.into();
    index["pending_prune"] = serde_json::json!([pending_digest, "../unrelated"]);
    fs::write(&index_path, serde_json::to_vec(&index).unwrap()).unwrap();
    assert!(!build(root, home.path(), true).status.success());
    assert_eq!(info(build(root, home.path(), false)).sha256, current.sha256);
    assert!(current.path.exists());
    assert!(unrelated.exists());
    assert!(!old.path.exists());
    assert!(!pending.exists());
    let index: serde_json::Value = serde_json::from_slice(&fs::read(index_path).unwrap()).unwrap();
    assert_eq!(index["pending_prune"], serde_json::json!([]));
}

#[test]
fn systemd_service_dsl_bundles_native_unit_files() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
systemd.service "worker.service" do
  description "后台任务 100%"
  exec_start ["/opt/worker bin", "", "a b", "$HOME", "%n", 'a"b', 'c\\d', ";"]
  restart "on-failure"
  restart_sec "5s"
  wanted_by "multi-user.target"
end
for_user "alice" do
  systemd.dropin "worker.service", "50-local.conf" do
    exec_start ["/usr/bin/sleep", "infinity"]
  end
  systemd.dropin "worker.service", "70-restart.conf" do
    restart "no"
  end
end
"#,
    );
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(bundle.manifest.required_capabilities, ["systemd_service"]);
    let declarations = &bundle.manifest.declarations;
    assert_eq!(declarations[0].attributes["scope"], "system");
    assert_eq!(declarations[1].attributes["scope"], "user");
    assert_eq!(declarations[1].target_user.as_deref(), Some("alice"));
    assert_eq!(declarations[1].source.line, 10);
    for (declaration, expected) in declarations.iter().zip([
        concat!(
            "[Unit]\nDescription=后台任务 100%%\n\n[Service]\n",
            "ExecStart=:\"/opt/worker bin\" \"\" \"a b\" \"$HOME\" \"%%n\" \"a\\\"b\" \"c\\\\d\" \";\"\n",
            "Restart=on-failure\nRestartSec=5s\n\n[Install]\nWantedBy=multi-user.target\n",
        ),
        "[Service]\nExecStart=\nExecStart=:\"/usr/bin/sleep\" \"infinity\"\n",
        "[Service]\nRestart=no\n",
    ]) {
        let dotm::bundle::BlobData::Plain { blob } = &declaration.content.as_ref().unwrap().data else {
            panic!("expected a plain unit file");
        };
        assert_eq!(bundle.blobs[blob], expected.as_bytes());
    }
}

#[test]
fn systemd_service_dsl_rejects_invalid_declarations_with_source() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    for (declaration, diagnostic) in [
        (
            "systemd.service('worker.service') { restart 'always' }",
            "requires exec_start",
        ),
        (
            "systemd.service('../worker.service') {}",
            "invalid service name",
        ),
        (
            "systemd.service('worker.service', scope: :user) {}",
            "requires a target user",
        ),
        (
            "systemd.dropin('worker.service', '../local.conf') {}",
            "invalid drop-in name",
        ),
        (
            "systemd.dropin('worker.service', 'local.conf') {}",
            "requires at least one field",
        ),
        (
            "systemd.dropin('worker.service', 'local.conf') { restart 'sometimes' }",
            "invalid restart",
        ),
        (
            "systemd.dropin('worker.service', 'local.conf') { exec_start 'sleep 1' }",
            "invalid exec_start",
        ),
        (
            "systemd.dropin('worker.service', 'local.conf') { restart_secs '5s' }",
            "restart_secs",
        ),
    ] {
        put(
            workspace.path(),
            "hosts/lab.rb",
            format!("\n{declaration}\n"),
        );
        let output = build(workspace.path(), home.path(), false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{declaration}");
        assert!(
            stderr.contains(diagnostic) && stderr.contains("hosts/lab.rb:2"),
            "{stderr}"
        );
    }
}

#[test]
fn systemd_timer_dropin_escape_hatches_and_unit_type_capabilities() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
systemd.service "worker.service", enabled: true do
  description "Worker"
  exec_start ["/usr/bin/sleep", "infinity"]
  unit "After" => ["network-online.target", "local-fs.target"]
  service "ProtectSystem" => "strict", "PrivateTmp" => true, "TimeoutStartSec" => 30
  install "Also" => "worker.socket"
end

systemd.timer "backup.timer", enabled: default(true) do
  description "Daily backup 100%"
  on_calendar ["daily", "*-*-* 12:00:00"]
  randomized_delay_sec "15m"
  accuracy_sec "1m"
  persistent true
  wake_system false
  target_unit "backup.service"
  timer "FixedRandomDelay" => true
  wanted_by "timers.target"
end

for_user "alice" do
  systemd.dropin "backup.timer", "50-schedule.conf" do
    on_calendar "hourly"
    timer "RandomizedDelaySec" => ["", "5m"]
  end
  systemd.dropin "app.socket", "50-listen.conf" do
    socket "ListenStream" => ["", "%t/app.sock"], "SocketMode" => "0600"
  end
  systemd.enable "app.socket"
  systemd.disable "obsolete.target"
end
"#,
    );
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        [
            "systemd_service",
            "systemd_unit",
            "systemd_unit_file",
            "systemd_unit_types"
        ]
    );
    let content_of = |decl: &dotm::build::Declaration<dotm::bundle::BlobContent>| {
        let dotm::bundle::BlobData::Plain { blob } = &decl.content.as_ref().unwrap().data else {
            panic!("expected plain unit content");
        };
        std::str::from_utf8(&bundle.blobs[blob]).unwrap().to_owned()
    };
    let declarations = &bundle.manifest.declarations;
    assert_eq!(declarations[0].kind, "systemd_service");
    assert_eq!(
        content_of(&declarations[0]),
        concat!(
            "[Unit]\nAfter=network-online.target\nAfter=local-fs.target\nDescription=Worker\n\n",
            "[Service]\nExecStart=:\"/usr/bin/sleep\" \"infinity\"\nPrivateTmp=yes\n",
            "ProtectSystem=strict\nTimeoutStartSec=30\n\n",
            "[Install]\nAlso=worker.socket\n"
        )
    );
    assert_eq!(declarations[1].kind, "systemd_unit");
    assert_eq!(declarations[1].arguments[0], "worker.service");
    assert_eq!(declarations[1].attributes["enabled"], true);
    assert_eq!(declarations[1].attributes["running"], true);

    assert_eq!(declarations[2].kind, "systemd_unit_file");
    assert_eq!(declarations[2].arguments[0], "backup.timer");
    assert_eq!(
        content_of(&declarations[2]),
        concat!(
            "[Unit]\nDescription=Daily backup 100%%\n\n",
            "[Timer]\nAccuracySec=1m\nFixedRandomDelay=yes\nOnCalendar=daily\n",
            "OnCalendar=*-*-* 12:00:00\nPersistent=yes\nRandomizedDelaySec=15m\n",
            "Unit=backup.service\nWakeSystem=no\n\n",
            "[Install]\nWantedBy=timers.target\n"
        )
    );
    assert_eq!(declarations[3].kind, "systemd_unit");
    assert_eq!(declarations[3].arguments[0], "backup.timer");

    assert_eq!(declarations[4].kind, "systemd_unit_file");
    assert_eq!(declarations[4].target_user.as_deref(), Some("alice"));
    assert_eq!(
        content_of(&declarations[4]),
        "[Timer]\nOnCalendar=\nOnCalendar=hourly\nRandomizedDelaySec=\nRandomizedDelaySec=5m\n"
    );

    assert_eq!(declarations[5].kind, "systemd_unit_file");
    assert_eq!(declarations[5].arguments, ["app.socket", "50-listen.conf"]);
    assert_eq!(
        content_of(&declarations[5]),
        "[Socket]\nListenStream=\nListenStream=%t/app.sock\nSocketMode=0600\n"
    );

    assert_eq!(declarations[6].kind, "systemd_unit");
    assert_eq!(declarations[6].arguments[0], "app.socket");
    assert_eq!(declarations[6].attributes["enabled"], true);
    assert_eq!(declarations[7].kind, "systemd_unit");
    assert_eq!(declarations[7].arguments[0], "obsolete.target");
    assert_eq!(declarations[7].attributes["enabled"], false);
    assert_eq!(declarations[7].attributes["running"], false);
}

#[test]
fn systemd_extended_dsl_rejects_invalid_declarations() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    for (declaration, diagnostic) in [
        (
            "systemd_unit 'backup.timer', enabled: true",
            "undefined method",
        ),
        (
            "systemd.timer('backup.timer') { description 'missing trigger' }",
            "requires at least one trigger",
        ),
        (
            "systemd.timer('backup.service') { on_calendar 'daily' }",
            "invalid timer name",
        ),
        (
            "systemd.timer('backup.timer') { on_calendar 'daily'; target_unit 'backup.timer' }",
            "invalid target_unit",
        ),
        (
            "systemd.service('w.service') { exec_start ['/usr/bin/true']; service 'ExecStart' => '/bin/true' }",
            "duplicate systemd field ExecStart",
        ),
        (
            "systemd.service('w.service') { exec_start ['/usr/bin/true']; service 'Bad_Key' => 'x' }",
            "invalid systemd directive name",
        ),
        (
            "systemd.service('w.service') { exec_start ['/usr/bin/true']; service 'Note' => 'bad\\\\' }",
            "invalid systemd value",
        ),
        (
            "systemd.service('w.service') { exec_start ['/usr/bin/true']; service 'Note' => '' }",
            "invalid systemd value",
        ),
        (
            "systemd.dropin('a.slice', '10-x.conf') { socket 'ListenStream' => '/run/a' }",
            "only valid for .socket drop-ins",
        ),
        (
            "for_user('alice') { systemd.enable 'mnt-data.mount', scope: :user }",
            "require scope: :system",
        ),
        (
            "default_user('alice'); systemd(scope: :user) { enable 'swapfile.swap' }",
            "require scope: :system",
        ),
        (
            "for_user('alice') { systemd.dropin('mnt-data.mount', '10-x.conf', scope: :user) { mount 'Options' => 'ro' } }",
            "require scope: :system",
        ),
        (
            "default_user('alice'); systemd(scope: :user) { dropin('mnt-data.automount', '10-x.conf') { automount 'TimeoutIdleSec' => '5m' } }",
            "require scope: :system",
        ),
    ] {
        put(
            workspace.path(),
            "hosts/lab.rb",
            format!("\n{declaration}\n"),
        );
        let output = build(workspace.path(), home.path(), false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{declaration}");
        assert!(
            stderr.contains(diagnostic) && stderr.contains("hosts/lab.rb:2"),
            "{declaration} => {stderr}"
        );
    }
}

#[test]
fn systemd_mount_automount_and_tmpfiles_dsl_render_and_capabilities() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
default_user "alice", nopasswd: false

m = systemd.mount "/mnt/my-data", enabled: true do
  description "Data volume"
  what "/dev/disk/by-label/data"
  type "ext4"
  options ["noatime", "nofail"]
  directory_mode 0o755
  timeout_sec "30s"
  mount "LazyUnmount" => true
  wanted_by "local-fs.target"
end
systemd.dropin m, "50-extra.conf" do
  mount "SloppyOptions" => true
end

a = systemd.automount "/.hidden/dir@1", enabled: default(true) do
  directory_mode "0750"
  timeout_idle_sec "5m"
  wanted_by "local-fs.target"
end
systemd.enable a

systemd.tmpfiles "app.conf", scope: :system do
  entry "d", "/run/my app", mode: 0o755, owner: "alice", group: "alice"
  entry "d", "/run/bob's-dir", mode: 0o755
  entry "f", "/run/my app/ready", mode: "0644", owner: "alice", group: "alice", argument: "ok"
  entry "L+", "/run/my-link", argument: "/opt/app"
end

systemd.tmpfiles "user-cache.conf" do
  entry "d", "%h/.cache/demo", mode: "0700", age: "7d"
end
"#,
    );
    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(
        bundle.manifest.required_capabilities,
        [
            "systemd_tmpfiles",
            "systemd_unit",
            "systemd_unit_file",
            "systemd_unit_types"
        ]
    );
    let content_of = |decl: &dotm::build::Declaration<dotm::bundle::BlobContent>| {
        let dotm::bundle::BlobData::Plain { blob } = &decl.content.as_ref().unwrap().data else {
            panic!("expected plain content");
        };
        std::str::from_utf8(&bundle.blobs[blob]).unwrap().to_owned()
    };
    let decls = &bundle.manifest.declarations;
    assert_eq!(decls[0].kind, "systemd_unit_file");
    assert_eq!(decls[0].arguments, ["mnt-my\\x2ddata.mount"]);
    assert_eq!(decls[0].attributes["scope"], "system");
    assert!(decls[0].target_user.is_none());
    assert_eq!(
        content_of(&decls[0]),
        concat!(
            "[Unit]\nDescription=Data volume\n\n",
            "[Mount]\nDirectoryMode=0755\nLazyUnmount=yes\nOptions=noatime,nofail\n",
            "TimeoutSec=30s\nType=ext4\nWhat=/dev/disk/by-label/data\nWhere=/mnt/my-data\n\n",
            "[Install]\nWantedBy=local-fs.target\n"
        )
    );
    assert_eq!(decls[1].kind, "systemd_unit");
    assert_eq!(decls[1].arguments, ["mnt-my\\x2ddata.mount"]);
    assert_eq!(decls[2].kind, "systemd_unit_file");
    assert_eq!(
        decls[2].arguments,
        ["mnt-my\\x2ddata.mount", "50-extra.conf"]
    );

    assert_eq!(decls[3].kind, "systemd_unit_file");
    assert_eq!(decls[3].arguments, ["\\x2ehidden-dir\\x401.automount"]);
    assert_eq!(
        content_of(&decls[3]),
        concat!(
            "[Automount]\nDirectoryMode=0750\nTimeoutIdleSec=5m\nWhere=/.hidden/dir@1\n\n",
            "[Install]\nWantedBy=local-fs.target\n"
        )
    );

    assert_eq!(decls[6].kind, "systemd_tmpfiles");
    assert_eq!(decls[6].arguments, ["app.conf"]);
    assert_eq!(decls[6].attributes["scope"], "system");
    assert_eq!(
        content_of(&decls[6]),
        concat!(
            "d \"/run/my app\" 0755 alice alice -\n",
            "d \"/run/bob's-dir\" 0755 - - -\n",
            "f \"/run/my app/ready\" 0644 alice alice - ok\n",
            "L+ /run/my-link - - - - /opt/app\n"
        )
    );

    assert_eq!(decls[7].kind, "systemd_tmpfiles");
    assert_eq!(decls[7].arguments, ["user-cache.conf"]);
    assert_eq!(decls[7].attributes["scope"], "user");
    assert_eq!(decls[7].target_user.as_deref(), Some("alice"));
    assert_eq!(content_of(&decls[7]), "d %h/.cache/demo 0700 - - 7d\n");
}

#[test]
fn systemd_system_only_units_default_to_system_and_warn_inside_for_user() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
default_user "alice"
systemd.enable "mnt-data.mount", "swapfile.swap"
systemd.disable "mnt-old.automount"
systemd.dropin "swapfile.swap", "50-prio.conf" do
  swap "Priority" => 10
end
for_user "bob" do
  systemd.enable "mnt-warn.mount"
  systemd.dropin "mnt-warn.automount", "10-idle.conf" do
    automount "TimeoutIdleSec" => "1m"
  end
  systemd.mount "/mnt/warn-dir", enabled: true do
    what "/dev/sda2"
  end
  systemd.automount "/mnt/warn-auto" do
    timeout_idle_sec "2m"
  end
  systemd.disable "mnt-warn.swap"
  systemd.enable "mnt-explicit.mount", scope: :system
  systemd scope: :system do
    enable "mnt-block.mount"
  end
end
"#,
    );
    let output = build(workspace.path(), home.path(), false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    // default_user calls do not warn; explicit for_user calls without scope: warn once each.
    assert!(!stderr.contains("hosts/lab.rb:3"), "{stderr}");
    assert!(!stderr.contains("hosts/lab.rb:4"), "{stderr}");
    assert!(!stderr.contains("hosts/lab.rb:5"), "{stderr}");
    assert!(
        stderr.contains(
            "warning: hosts/lab.rb:9: systemd.enable \"mnt-warn.mount\" is system-only; ignoring for_user \"bob\" and using scope :system"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "warning: hosts/lab.rb:10: systemd.dropin \"mnt-warn.automount\" is system-only; ignoring for_user \"bob\" and using scope :system"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "warning: hosts/lab.rb:13: systemd.mount \"/mnt/warn-dir\" is system-only; ignoring for_user \"bob\" and using scope :system"
        ),
        "{stderr}"
    );
    assert_eq!(stderr.matches("hosts/lab.rb:13:").count(), 1, "{stderr}");
    assert!(
        stderr.contains(
            "warning: hosts/lab.rb:16: systemd.automount \"/mnt/warn-auto\" is system-only; ignoring for_user \"bob\" and using scope :system"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "warning: hosts/lab.rb:19: systemd.disable \"mnt-warn.swap\" is system-only; ignoring for_user \"bob\" and using scope :system"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("hosts/lab.rb:20"), "{stderr}");
    assert!(!stderr.contains("hosts/lab.rb:22"), "{stderr}");

    let built = info(output);
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    for decl in bundle
        .manifest
        .declarations
        .iter()
        .filter(|decl| decl.kind.starts_with("systemd_"))
    {
        assert_eq!(decl.attributes["scope"], "system", "{decl:?}");
        assert_eq!(decl.target_user, None, "{decl:?}");
    }
}

#[test]
fn systemd_mount_automount_and_tmpfiles_reject_invalid_declarations() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    for (declaration, diagnostic) in [
        (
            "systemd.mount('/mnt/data', scope: :user) { what '/dev/sda1' }",
            "requires scope: :system",
        ),
        (
            "systemd(scope: :user) { mount('/mnt/data') { what '/dev/sda1' } }",
            "requires scope: :system",
        ),
        (
            "systemd.automount('/mnt/data', scope: :user) {}",
            "requires scope: :system",
        ),
        (
            "systemd(scope: :user) { automount('/mnt/data') {} }",
            "requires scope: :system",
        ),
        (
            "systemd.mount('relative/path') { what '/dev/sda1' }",
            "invalid mount path",
        ),
        (
            "systemd.mount('/mnt/data/') { what '/dev/sda1' }",
            "invalid mount path",
        ),
        (
            "systemd.mount('/mnt/../data') { what '/dev/sda1' }",
            "invalid mount path",
        ),
        (
            "systemd.mount('/mnt/data\\\\') { what '/dev/sda1' }",
            "invalid mount path",
        ),
        (
            "systemd.mount('/mnt/data ') { what '/dev/sda1' }",
            "invalid mount path",
        ),
        (
            "systemd.mount('/mnt/data') { type 'ext4' }",
            "requires what",
        ),
        (
            "systemd.mount('/mnt/data') { what '/dev/sda1'; mount 'Where' => '/other' }",
            "duplicate systemd field Where",
        ),
        (
            "systemd.tmpfiles('../bad.conf') { entry 'd', '/run/x' }",
            "invalid tmpfiles name",
        ),
        (
            "systemd.tmpfiles('empty.conf') {}",
            "requires at least one entry",
        ),
        (
            "systemd.tmpfiles('bad.conf') { entry 'bad', '/run/x' }",
            "invalid tmpfiles entry type",
        ),
        (
            "systemd.tmpfiles('bad.conf') { entry 'd', '-' }",
            "invalid tmpfiles path",
        ),
        (
            "systemd.tmpfiles('bad.conf') { entry 'd', '/run/x', owner: \"foo'bar\" }",
            "invalid tmpfiles owner",
        ),
        (
            "systemd.tmpfiles('bad.conf') { entry 'f', '/run/x', argument: ' leading' }",
            "invalid tmpfiles argument",
        ),
        (
            "systemd.tmpfiles('bad.conf') { entry 'd', '/run/x', mode: '9999' }",
            "invalid tmpfiles mode",
        ),
        (
            "systemd.tmpfiles('bad.conf', scope: :user) { entry 'd', '%h/x' }",
            "requires :system or :user with a target account",
        ),
    ] {
        put(
            workspace.path(),
            "hosts/lab.rb",
            format!("\n{declaration}\n"),
        );
        let output = build(workspace.path(), home.path(), false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{declaration}");
        assert!(
            stderr.contains(diagnostic) && stderr.contains("hosts/lab.rb:2"),
            "{declaration} => {stderr}"
        );
    }
}

#[test]
fn ruby_directory_excludes_are_used_for_expansion_and_cache_lookup() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path();
    let home = TempDir::new().unwrap();
    put(
        root,
        "hosts/lab.rb",
        "directory '/demo', source: 'tree', exclude: ['.git', 'lua/**/*.tmp']\n",
    );
    put(root, "hosts/lab/tree/lua/one.tmp", "x");
    put(root, "hosts/lab/tree/lua/sub/two.tmp", "x");
    put(root, "hosts/lab/tree/other/one.tmp", "included");
    put(root, "hosts/lab/tree/.git/index", "x");
    let previous = info(build(root, home.path(), false));
    put(root, "hosts/lab/tree/lua/new.tmp", "new");
    put(root, "hosts/lab/tree/.git/index", "changed");
    assert_eq!(info(build(root, home.path(), true)).sha256, previous.sha256);
    put(root, "hosts/lab/tree/other/one.tmp", "changed");
    assert!(!build(root, home.path(), true).status.success());
}

#[test]
fn systemd_block_scope_first_class_fields_inline_env_and_multi_enable() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
default_user "alice"

systemd scope: :system do
  service "worker.service", enabled: true do
    description "Worker on #{host_id}"
    type "oneshot"
    after "network-online.target"
    wants ["local-fs.target", "nss-lookup.target"]
    requires "sysinit.target"
    working_directory "/opt/worker"
    user 1000
    group "worker"
    exec_start ["/opt/worker/bin/run", "--host", host_id]
    env "RUST_LOG" => "info", "MODE" => default("prod")
    wanted_by "multi-user.target"
  end

  enable "nginx.service", "sshd.service"
  disable "bluetooth.service", priority: :default
  enable "chronyd.service", priority: :force
end
"#,
    );

    let built = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(built.path).unwrap(), &built.sha256).unwrap();
    let decls = &bundle.manifest.declarations;
    assert_eq!(decls[0].kind, "systemd_service");
    assert_eq!(decls[0].arguments, ["worker.service"]);
    assert_eq!(decls[0].attributes["scope"], "system");
    assert_eq!(decls[0].target_user, None);
    let dotm::bundle::BlobData::Plain { blob } = &decls[0].content.as_ref().unwrap().data else {
        panic!("expected plain service content");
    };
    let rendered = std::str::from_utf8(&bundle.blobs[blob]).unwrap();
    assert_eq!(
        rendered,
        concat!(
            "[Unit]\n",
            "After=network-online.target\n",
            "Description=Worker on lab\n",
            "Requires=sysinit.target\n",
            "Wants=local-fs.target\n",
            "Wants=nss-lookup.target\n\n",
            "[Service]\n",
            "ExecStart=:\"/opt/worker/bin/run\" \"--host\" \"lab\"\n",
            "Group=worker\n",
            "Type=oneshot\n",
            "User=1000\n",
            "WorkingDirectory=/opt/worker\n\n",
            "[Install]\n",
            "WantedBy=multi-user.target\n"
        )
    );

    // Inline env emitted right after service unit file
    assert_eq!(decls[1].kind, "systemd_unit");
    assert_eq!(decls[1].arguments, ["worker.service"]);
    assert_eq!(decls[1].attributes["environment"]["RUST_LOG"], "info");
    assert_eq!(
        decls[1].attributes["environment"]["MODE"],
        serde_json::json!({"$dotm": "default", "value": "prod"})
    );

    // enabled: true on worker.service
    assert_eq!(decls[2].kind, "systemd_unit");
    assert_eq!(decls[2].arguments, ["worker.service"]);
    assert_eq!(decls[2].attributes["enabled"], true);

    // multi-enable + priority enable/disable
    assert_eq!(decls[3].arguments, ["nginx.service"]);
    assert_eq!(decls[4].arguments, ["sshd.service"]);
    assert_eq!(decls[5].arguments, ["bluetooth.service"]);
    assert_eq!(
        decls[5].attributes["enabled"],
        serde_json::json!({"$dotm": "default", "value": false})
    );
    assert_eq!(decls[6].arguments, ["chronyd.service"]);
    assert_eq!(
        decls[6].attributes["enabled"],
        serde_json::json!({"$dotm": "force", "value": true})
    );

    // Reject invalid usages cleanly
    for (code, expected) in [
        (
            "systemd.enable default('nginx.service'), scope: :system\n",
            "use priority: :default or priority: :force",
        ),
        (
            "systemd.enable 'nginx.service', scope: :system, priority: :bogus\n",
            "invalid priority",
        ),
        ("systemd scope: :system\n", "requires a block"),
        (
            "default_user 'alice'\nsystemd.service('u.service') { user 'alice'; exec_start ['/bin/true'] }\n",
            "only valid for scope: :system",
        ),
        (
            "systemd.dropin('a.service', '50-env.conf', scope: :system) { env 'A' => '1' }\n",
            "not drop-ins",
        ),
    ] {
        put(workspace.path(), "hosts/lab.rb", code);
        let output = build(workspace.path(), home.path(), false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{code}");
        assert!(stderr.contains(expected), "{code} => {stderr}");
    }
}

#[test]
fn login_shell_is_user_scoped_and_requires_a_target_capability() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice', nopasswd: false\nlogin_shell default('/usr/bin/fish'), on_withdrawal: '/usr/bin/bash'\nfor_user('bob') { login_shell nil }\n",
    );
    let result = info(build(root, home.path(), false));
    let verified = read_verified(&fs::read(result.path).unwrap(), &result.sha256).unwrap();
    assert_eq!(verified.manifest.format_version, 2);
    assert_eq!(verified.manifest.required_capabilities, ["login_shell"]);
    let declarations: Vec<_> = verified
        .manifest
        .declarations
        .iter()
        .filter(|declaration| declaration.kind == "login_shell")
        .collect();
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0].target_user.as_deref(), Some("alice"));
    assert_eq!(declarations[1].target_user.as_deref(), Some("bob"));
    assert_eq!(
        declarations[0].attributes["shell"],
        serde_json::json!({"$dotm":"default", "value":{"path":"/usr/bin/fish", "on_withdrawal":"/usr/bin/bash"}})
    );
    assert!(declarations[1].attributes["shell"].is_null());
}

#[test]
fn verified_reader_requires_one_global_recipient() {
    use serde_json::json;

    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "file '/tmp/sample', content: secret('@/secrets/sample.age')",
    )
    .unwrap();
    age_fixture::workspace_identity(root, &root.join("host.id"));
    age_fixture::seal(root, "sample", b"synthesized fixture");
    let built = dotm::bundle::Cache::at(root.join("cache"))
        .build(root, "lab")
        .unwrap();
    let original = fs::read(built.info.path).unwrap();
    let bundle = dotm::bundle::read_verified(&original, &built.info.sha256).unwrap();
    let manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let recipient = manifest["age_recipient"].as_str().unwrap();
    let another = age::pq::Identity::generate().to_public().to_string();
    let mut variants = [
        json!(null),
        json!([recipient, another]),
        json!("invalid recipient"),
    ]
    .into_iter()
    .map(|replacement| {
        let mut manifest = manifest.clone();
        manifest["age_recipient"] = replacement;
        (manifest, false)
    })
    .collect::<Vec<_>>();
    let mut unnamed = manifest;
    unnamed["required_capabilities"] = json!(["workspace_age_key"]);
    variants.push((unnamed.clone(), false));
    unnamed["declarations"][0]["content"]["secret_parts"][0]["item"]["name"] = json!("sample");
    variants.push((unnamed, true));

    for (manifest, expected_legacy_compatibility) in variants {
        let verified = bundle_assertions::read_with_bundle_manifest(&bundle, &manifest);
        assert_eq!(
            verified.is_ok(),
            expected_legacy_compatibility,
            "{verified:?}"
        );
    }
}

#[test]
fn detects_an_added_independent_disks_file_and_rebuilds_when_it_changes() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(root, "hosts/lab/host.rb", "# ordinary host\n");

    let without = info(build(root, home.path(), false));
    let bundle = read_verified(&fs::read(&without.path).unwrap(), &without.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 1);
    assert!(bundle.manifest.required_capabilities.is_empty());

    for mountpoint in ["/archive", "/new archive"] {
        put(
            root,
            "hosts/lab/disks.rb",
            format!(
                "disk :storage, device: :runtime do\n  mbr do\n    partition :data, size: :remaining do\n      filesystem :ext4, label: 'DATA', mountpoint: '{mountpoint}'\n    end\n  end\nend\n"
            ),
        );
        let current = info(build(root, home.path(), false));
        assert_ne!(current.workspace_fingerprint, without.workspace_fingerprint);
        assert_eq!(info(build(root, home.path(), true)).sha256, current.sha256);
        let bundle = read_verified(&fs::read(current.path).unwrap(), &current.sha256).unwrap();
        assert_eq!(bundle.manifest.format_version, 2);
        assert_eq!(bundle.manifest.required_capabilities, ["disks_fstab"]);
        let declaration = &bundle.manifest.declarations[0];
        assert_eq!(declaration.source.path, "hosts/lab/disks.rb");
        assert_eq!(
            declaration.attributes["disks"][0]["partitions"][0]["mounts"][0]["path"],
            mountpoint
        );
    }

    fs::remove_file(root.join("hosts/lab/disks.rb")).unwrap();
    let removed = info(build(root, home.path(), false));
    assert_eq!(removed.workspace_fingerprint, without.workspace_fingerprint);
}

#[test]
fn verified_bundle_rejects_invalid_disks_metadata() {
    use serde_json::json;

    let manifest = json!({
        "format_version": 2,
        "host": "lab",
        "workspace_id": "0".repeat(64),
        "workspace_fingerprint": "1".repeat(64),
        "required_capabilities": ["disks_fstab"],
        "declarations": [{
            "kind": "disks",
            "arguments": [],
            "target_user": null,
            "source": {"path": "hosts/lab.rb", "line": 1},
            "feature_calls": [],
            "attributes": {"disks": [{
                "name": "storage",
                "is_system_disk": false,
                "partitions": [{
                    "name": "data", "fs": "ext4", "label": null, "fslabel": "DATA",
                    "mounts": [{"path": "/archive", "subvol": null, "options": ["defaults"]}]
                }]
            }]}
        }]
    });

    for (pointer, replacement, valid) in [
        ("/host", json!("lab"), true),
        ("/required_capabilities", json!([]), false),
        (
            "/declarations/0/source/path",
            json!("features/lab.rb"),
            false,
        ),
        (
            "/declarations/0/attributes/disks/0/is_system_disk",
            json!(true),
            false,
        ),
        (
            "/declarations/0/attributes/disks/0/partitions/0/fs",
            json!("nfs"),
            false,
        ),
        (
            "/declarations/0/attributes/disks/0/partitions/0/mounts/0/path",
            json!("/data/../archive"),
            false,
        ),
        (
            "/declarations/0/attributes/disks/0/partitions/0/mounts/0/options",
            json!(["defaults\n/dev/evil /data ext4 defaults 0 0"]),
            false,
        ),
        (
            "/declarations/0/attributes/disks/0/partitions/0/mounts",
            json!([
                {"path": "/archive", "subvol": null, "options": ["defaults"]},
                {"path": "/archive", "subvol": null, "options": ["defaults"]}
            ]),
            false,
        ),
    ] {
        let mut variant = manifest.clone();
        *variant.pointer_mut(pointer).unwrap() = replacement;
        let result = bundle_assertions::read_with_blobs(&variant, []);
        assert_eq!(result.is_ok(), valid, "{pointer}: {result:?}");
    }
}

#[test]
fn disks_cache_rejects_a_layout_link_retargeted_outside_the_workspace() {
    use std::os::unix::fs::symlink;

    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    let layout = "disk :system, device: :runtime, preset: :gpt_xfs\n";
    put(root, "hosts/lab/host.rb", "# ordinary host\n");
    put(root, "layout.rb", layout);
    put(outside.path(), "layout.rb", layout);
    let entry = root.join("hosts/lab/disks.rb");
    symlink(root.join("layout.rb"), &entry).unwrap();
    info(build(root, home.path(), false));

    fs::remove_file(&entry).unwrap();
    symlink(outside.path().join("layout.rb"), &entry).unwrap();
    let rejected = build(root, home.path(), false);
    assert!(
        !rejected.status.success(),
        "reused a package for an out-of-workspace source"
    );
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        diagnostic.contains("input link leaves workspace"),
        "{diagnostic}"
    );
}

#[test]
fn disk_directories_survive_ruby_evaluation_and_bundle_verification() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(workspace.path(), "hosts/lab/host.rb", "# lab\n");
    put(
        workspace.path(),
        "hosts/lab/disks.rb",
        r#"
disk :lab, device: :runtime do
  gpt do
    partition :archive, size: "512MiB" do
      filesystem :ext4, mountpoint: "/archive" do
        directory ".", owner: 12001, group: "users", mode: 0o2750
        directory "jobs/ready"
      end
    end
    partition :scratch, size: "512MiB" do
      filesystem :xfs, mountpoint: "/scratch" do
        directory "cache", group: 93
      end
    end
    partition :single, size: "512MiB" do
      filesystem :btrfs, mountpoint: "/single" do
        directory "build", mode: 0o700
      end
    end
    partition :multi, size: :remaining do
      filesystem :btrfs do
        subvolume "@documents", mountpoint: "/documents" do
          directory "notes", owner: "alice"
        end
        subvolume "@backup", mountpoint: "/backup" do
          directory "daily"
        end
        subvolume "@untouched", mountpoint: "/untouched"
      end
    end
  end
end
"#,
    );
    let result = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(result.path).unwrap(), &result.sha256).unwrap();
    assert_eq!(
        bundle
            .manifest
            .required_capabilities
            .iter()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        ["disks_directories", "disks_fstab"].into_iter().collect()
    );
    let declaration = bundle
        .manifest
        .declarations
        .iter()
        .find(|decl| decl.kind == "disks")
        .unwrap();
    let partitions = declaration.attributes["disks"][0]["partitions"]
        .as_array()
        .unwrap();
    let mount = |path: &str| {
        partitions
            .iter()
            .flat_map(|part| part["mounts"].as_array().unwrap())
            .find(|mount| mount["path"] == path)
            .unwrap()
    };
    let archive = mount("/archive")["directories"].as_array().unwrap();
    let root = archive.iter().find(|dir| dir["path"] == ".").unwrap();
    assert_eq!(root["owner"], 12001);
    assert_eq!(root["group"], "users");
    assert_eq!(root["mode"], 0o2750);
    let ready = archive
        .iter()
        .find(|dir| dir["path"] == "jobs/ready")
        .unwrap();
    assert!(ready["mode"].is_null() && ready["owner"].is_null() && ready["group"].is_null());
    assert_eq!(mount("/scratch")["directories"][0]["group"], 93);
    assert_eq!(mount("/single")["subvol"], "@single");
    assert_eq!(mount("/single")["directories"][0]["path"], "build");
    assert_eq!(mount("/documents")["directories"][0]["owner"], "alice");
    assert_eq!(mount("/backup")["directories"][0]["path"], "daily");
    assert!(mount("/untouched").get("directories").is_none());
}

#[test]
fn bundle_receiver_rejects_invalid_disk_directory_metadata() {
    use serde_json::json;

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/lab.rb",
        r#"
disks do
  disk :storage, device: :runtime do
    gpt do
      partition :data, size: :remaining do
        filesystem :ext4, mountpoint: "/data" do
          directory ".", mode: 0o750
          directory "jobs/ready", owner: "alice"
        end
      end
    end
  end
end
"#,
    );
    let result = info(build(workspace.path(), home.path(), false));
    let bundle = read_verified(&fs::read(result.path).unwrap(), &result.sha256).unwrap();
    let manifest = serde_json::to_value(bundle.manifest).unwrap();
    let mut altered = manifest.clone();
    altered["required_capabilities"] = json!(["disks_fstab"]);
    assert!(bundle_assertions::read_with_blobs(&altered, []).is_err());

    let mount = "/declarations/0/attributes/disks/0/partitions/0/mounts/0";
    for directories in [
        json!([{"path":"/absolute"}]),
        json!([{"path":"../escape"}]),
        json!([{"path":"a/./b"}]),
        json!([{"path":"."}, {"path":"."}]),
        json!([{"path":"a", "mode": 0o10000}]),
        json!([{"path":"a", "owner": 4294967295u32}]),
        json!([{"path":"a", "group": ""}]),
        json!([{"path":"a", "source":"unexpected"}]),
    ] {
        let mut altered = manifest.clone();
        altered.pointer_mut(mount).unwrap()["directories"] = directories.clone();
        assert!(
            bundle_assertions::read_with_blobs(&altered, []).is_err(),
            "receiver accepted {directories}"
        );
    }
    let mut read_only = manifest;
    read_only.pointer_mut(mount).unwrap()["options"] = json!(["ro"]);
    assert!(bundle_assertions::read_with_blobs(&read_only, []).is_err());
}
