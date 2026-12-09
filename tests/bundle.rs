use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use dotm::bundle::{BundleInfo, BundleSelector, Cache, read_verified};
use tempfile::TempDir;

fn put(workspace: &Path, path: &str, content: impl AsRef<[u8]>) {
    let path = workspace.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn build(root: &Path, home: &Path, fail_if_ruby_runs: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root)
        .env("HOME", home)
        .env_remove("XDG_CACHE_HOME")
        .args(["build", "--host", "lab"]);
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
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn builds_and_reuses_content_addressed_bundles_until_tracked_inputs_change() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice'\nfeature 'demo'\n",
    );
    put(
        root,
        "features/demo.rb",
        "file '~/one', content: mkdefault(template('value.erb')), mode: mkforce(0o600)\nfile '~/two', source: 'value.bin'\n",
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

    // The previous evaluator automatically loaded imports.rb. Its input snapshot
    // must not authorize reuse after upgrading to explicit Ruby declarations.
    let index_path = cache_path.join("index.json");
    let mut old_index: serde_json::Value =
        serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
    old_index["version"] = 1.into();
    fs::write(&index_path, serde_json::to_vec(&old_index).unwrap()).unwrap();
    assert!(!build(root, home.path(), true).status.success());
    assert_eq!(info(build(root, home.path(), false)).sha256, first.sha256);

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
    put(root, "hosts/lab.rb", "feature 'one'\nfeature 'two'\n");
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
        "default_user 'alice'\naur_packages 'hello'\n",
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
fn bundle_requires_actions_environment_and_packages_in_one_manifest() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let root = workspace.path();
    put(
        root,
        "hosts/lab.rb",
        "default_user 'alice'\naur_packages 'hello'\nenv 'EDITOR', 'vim'\naction 'refresh', watch: ['/tmp/dotm-capability'], command: ['/bin/true']\n",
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
    let units = "systemd_unit 'backup.timer', enabled: mkforce(true)\nfor_user('alice') { systemd_unit 'backup.timer', running: true }\n";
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
