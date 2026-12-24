#[path = "support/workspace.rs"]
mod test_workspace;

use std::fs;
use std::process::Stdio;

use dotm::bundle::{Cache, read_verified};
use serde_json::json;
use tempfile::tempdir;

#[test]
fn install_run_requires_capability_and_skip_preserves_legacy_bundles() {
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("hosts")).unwrap();
    let entry = workspace.path().join("hosts/lab.rb");
    let cache = Cache::at(workspace.path().join("cache"));
    let declaration = "action 'initialize', watch: '/etc/example', command: ['/usr/bin/true']";

    for (option, expected) in [
        ("", None),
        (", on_install: :skip", None),
        (", on_install: :run", Some("run")),
    ] {
        fs::write(&entry, format!("{declaration}{option}\n")).unwrap();
        let output = cache.build(workspace.path(), "lab").unwrap();
        let bundle =
            read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
        let manifest = bundle.manifest;
        let action = &manifest.declarations[0];
        assert_eq!(
            action.attributes.get("on_install").and_then(|v| v.as_str()),
            expected
        );
        let capabilities = if expected.is_some() {
            vec!["action", "action_on_install"]
        } else {
            vec!["action"]
        };
        assert_eq!(manifest.required_capabilities, capabilities);
    }

    for invalid in ["'run'", ":always", "nil", "true"] {
        fs::write(&entry, format!("{declaration}, on_install: {invalid}\n")).unwrap();
        let error = cache.build(workspace.path(), "lab").unwrap_err();
        assert!(error.to_string().contains("on_install"), "{error}");
    }
}

#[test]
fn regular_target_rejects_an_install_frame_even_with_mode_environment() {
    // The privileged entry is exercised on a disposable Arch guest by install-chroot.sh.
    // This Cargo test also remains safe on a developer machine running Cargo as root.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("hosts")).unwrap();
    let target = workspace.path().join("must-stay-absent");
    fs::write(
        workspace.path().join("hosts/lab.rb"),
        format!("file {target:?}, content: 'unexpected write'\n"),
    )
    .unwrap();
    let output = Cache::at(workspace.path().join("cache"))
        .build(workspace.path(), "lab")
        .unwrap();
    let payload = fs::read(output.info.path).unwrap();
    let mut request = serde_json::to_vec(&json!({
        "frame_version": 1,
        "expect_sha256": output.info.sha256,
        "bundle_size": payload.len(),
        "delete_decisions": [],
        "install_id": "0123456789abcdef0123456789abcdef",
    }))
    .unwrap();
    request.push(b'\n');
    request.extend(payload);
    let request_path = workspace.path().join("frame");
    fs::write(&request_path, request).unwrap();

    for args in [
        &["__install-apply", "--bundle", "-", "--json"][..],
        &["__install-a", "--j", "--bu=-"],
    ] {
        let result = test_workspace::dotm(workspace.path())
            .args(args)
            .env("DOTM_INSTALL_CONTEXT", "1")
            .env("DOTM_INSTALL_MODE", "1")
            .stdin(Stdio::from(fs::File::open(&request_path).unwrap()))
            .output()
            .unwrap();
        let diagnostic = format!(
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.status.code(), Some(4), "{args:?}: {diagnostic}");
        assert!(
            diagnostic.contains("installation requires an isolated target chroot"),
            "{args:?}: {diagnostic}"
        );
        assert!(!target.exists());
    }
}
