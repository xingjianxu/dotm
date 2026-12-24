#![allow(dead_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use age::secrecy::ExposeSecret;

pub fn native_identity(path: &Path) -> String {
    let identity = age::pq::Identity::generate();
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(identity.to_string().expose_secret().as_bytes())
        .unwrap();
    identity.to_public().to_string()
}

pub fn workspace_identity(root: &Path, identity: &Path) {
    let public = native_identity(identity);
    fs::create_dir_all(root.join("keys")).unwrap();
    fs::write(root.join("keys/dotm.pub"), format!("{public}\n")).unwrap();
}

pub fn set_secret(command: &mut Command, path: &str, bytes: &[u8]) -> Output {
    let mut child = command
        .args(["secret", "encrypt", path])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(bytes);
    child.wait_with_output().unwrap()
}

pub fn seal(root: &Path, name: &str, bytes: &[u8]) -> Vec<u8> {
    seal_path(root, &format!("secrets/{name}.age"), bytes)
}

pub fn seal_path(root: &Path, path: &str, bytes: &[u8]) -> Vec<u8> {
    let public = fs::read_to_string(root.join("keys/dotm.pub")).unwrap();
    let ciphertext = encrypt_for_recipient(public.trim(), bytes);
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, &ciphertext).unwrap();
    ciphertext
}

pub fn encrypt_for_recipient(public: &str, bytes: &[u8]) -> Vec<u8> {
    let recipient: age::pq::Recipient = public.parse().unwrap();
    let mut ciphertext = Vec::new();
    let mut writer =
        age::Encryptor::with_recipients([&recipient as &dyn age::Recipient].into_iter())
            .unwrap()
            .wrap_output(&mut ciphertext)
            .unwrap();
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap();
    ciphertext
}
