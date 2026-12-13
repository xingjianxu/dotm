use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use age::secrecy::ExposeSecret;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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

pub fn set_secret(command: &mut Command, name: &str, bytes: &[u8]) -> Output {
    let mut child = command
        .args(["secret", "set", name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(bytes);
    child.wait_with_output().unwrap()
}

pub fn seal(root: &Path, name: &str, bytes: &[u8]) -> Vec<u8> {
    let public = fs::read_to_string(root.join("keys/dotm.pub")).unwrap();
    let recipient: age::pq::Recipient = public.trim().parse().unwrap();
    let mut ciphertext = Vec::new();
    let mut writer =
        age::Encryptor::with_recipients([&recipient as &dyn age::Recipient].into_iter())
            .unwrap()
            .wrap_output(&mut ciphertext)
            .unwrap();
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap();
    let path = root.join("secrets");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join(format!("{name}.age")), &ciphertext).unwrap();
    let metadata = path.join("metadata.json");
    let mut manifest: Value = match fs::read(&metadata) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({
            "public_key_sha256": format!("{:x}", Sha256::digest(public.trim())),
            "items": {},
        }),
        Err(error) => panic!("{error}"),
    };
    manifest["items"][name] = json!(format!("{:x}", Sha256::digest(&ciphertext)));
    fs::write(&metadata, serde_json::to_vec(&manifest).unwrap()).unwrap();
    ciphertext
}
