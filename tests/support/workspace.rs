#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

pub fn new() -> TempDir {
    let root = TempDir::new().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    root
}

pub fn put(root: &Path, name: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

pub fn host(root: &Path, code: impl AsRef<[u8]>) {
    put(root, "hosts/lab.rb", code);
}

pub fn dotm(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    let home = root.join(".test-home");
    command
        .current_dir(root)
        .env_remove("DOTM_WORKSPACE")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_DATA_HOME", home.join(".local/share"));
    command
}
