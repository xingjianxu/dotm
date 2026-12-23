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
