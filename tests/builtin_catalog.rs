use std::path::Path;
use std::process::Command;

#[test]
fn builtin_catalog_matches_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let generated = Command::new("ruby")
        .args(["--disable-gems", "scripts/gen-builtin-catalog.rb"])
        .current_dir(root)
        .output()
        .expect("built-in catalog verification requires Ruby 3.4");
    assert!(
        generated.status.success(),
        "catalog generation failed: {}",
        String::from_utf8_lossy(&generated.stderr),
    );
    let catalog = std::fs::read(root.join("builtin/catalog.json")).unwrap();
    assert!(
        catalog == generated.stdout,
        "built-in catalog has changed; run ruby --disable-gems scripts/gen-builtin-catalog.rb --write",
    );
}

#[test]
fn sshd_catalog_exposes_typed_set_and_lazy_default() {
    let output = Command::new(env!("CARGO_BIN_EXE_dotm"))
        .args(["builtin", "info", "network/sshd", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let ports = report["unit"]["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "ports")
        .unwrap();
    assert_eq!(ports["type"], "port");
    assert_eq!(ports["merge"], "set");
    assert_eq!(ports["default_expr"], "{ port(:sshd, default: 22) }");
}
