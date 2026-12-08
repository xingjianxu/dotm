use std::fs;

use dotm::bundle::{Cache, read_verified};
use tempfile::TempDir;

#[test]
fn login_environment_has_an_explicit_manifest_capability() {
    let work = TempDir::new().unwrap();
    fs::create_dir(work.path().join("hosts")).unwrap();
    fs::write(
        work.path().join("hosts/lab.rb"),
        "login_env 'login', 'sshd'\n",
    )
    .unwrap();
    let output = Cache::at(work.path().join("cache"))
        .build(work.path(), "lab")
        .unwrap();
    let bundle = read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
    assert_eq!(bundle.manifest.format_version, 2);
    assert_eq!(bundle.manifest.required_capabilities, ["login_env"]);
    assert_eq!(bundle.manifest.declarations[0].arguments, ["login", "sshd"]);
}
