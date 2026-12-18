use std::collections::BTreeMap;
use std::fs;

use dotm::bundle::{Cache, read_verified};
use tempfile::tempdir;

#[test]
fn builtins_run_only_offline_initializers_during_installation() {
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("hosts")).unwrap();
    fs::write(
        workspace.path().join("hosts/lab.rb"),
        r#"
default_user "alice"
use_module "system/base", hostname: "lab", sysctl: {"net.ipv4.ip_forward" => 1},
  locale: {lang: "en_NZ.UTF-8"}, locale_gen: "en_NZ.UTF-8", vconsole: {keymap: "us"}
use_module "network/networkmanager", connections: {
  wifi: {type: :wifi, ssid: "dotm-fixture", security: :open, activate: true}
}
use_module "network/nftables", role: :host
use_module "network/caddy"
caddy.host "http://127.0.0.1:18091", body: "respond ready"
use_module "dev/rust", mirror: :official, profile: :minimal, components: nil
use_module "ai/codex", chatgpt_auth_secret: "@/secrets/fixture-login.age", package: nil, multi_agent: false
"#,
    )
    .unwrap();

    // Evaluate with the actual DSL. An explicitly skipped action uses the same
    // serialized representation as the default, preserving legacy bundles.
    let evaluated = dotm::build::evaluate(workspace.path(), "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    let modes: BTreeMap<_, _> = evaluated
        .declarations
        .iter()
        .filter(|item| item.kind == "action")
        .map(|item| {
            (
                item.arguments[0].as_str().unwrap(),
                item.attributes
                    .get("on_install")
                    .and_then(|mode| mode.as_str()),
            )
        })
        .collect();
    assert_eq!(
        modes,
        BTreeMap::from([
            ("apply-caddy-config", None),
            ("apply-system-hostname", None),
            ("apply-system-sysctl", None),
            ("apply-system-vconsole", None),
            ("generate-system-locales", Some("run")),
            ("initialize-codex-chatgpt", Some("run")),
            ("install-rust-toolchains", Some("run")),
            ("networkmanager-00-reload", None),
            ("networkmanager-10-activate-00000-wifi", None),
            ("reload-dotm-nftables", None),
        ])
    );
}

#[test]
fn runtime_only_builtins_preserve_their_bundle_capabilities() {
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("hosts")).unwrap();
    fs::write(
        workspace.path().join("hosts/lab.rb"),
        r#"
use_module "system/base", hostname: "lab", sysctl: {"net.ipv4.ip_forward" => 1}
use_module "network/networkmanager", connections: {wired: {type: :ethernet, interface: "enp1s0"}}
use_module "network/nftables", role: :host
use_module "network/caddy"
caddy.host "http://127.0.0.1:18091", body: "respond ready"
"#,
    )
    .unwrap();
    let built = Cache::at(workspace.path().join("cache"))
        .build(workspace.path(), "lab")
        .unwrap();
    let manifest = read_verified(&fs::read(&built.info.path).unwrap(), &built.info.sha256)
        .unwrap()
        .manifest;
    assert!(
        manifest
            .required_capabilities
            .iter()
            .any(|cap| cap == "action")
    );
    assert!(
        !manifest
            .required_capabilities
            .iter()
            .any(|cap| cap == "action_on_install")
    );
}
