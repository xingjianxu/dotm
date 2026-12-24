use std::fs;
use std::path::Path;
use std::process::Command;

pub fn public_key(path: &Path) -> String {
    let identity = path.with_extension("");
    let generated = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "dotm-test", "-f"])
        .arg(&identity)
        .output()
        .unwrap();
    assert!(generated.status.success(), "{generated:?}");
    fs::remove_file(identity).unwrap();
    fs::read_to_string(path).unwrap().trim_end().to_owned()
}
