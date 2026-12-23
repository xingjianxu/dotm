use sha2::{Digest, Sha256};

use super::{VerifiedBundle, read_verified};

pub fn assert_capability_is_required(bundle: &VerifiedBundle, capability: &str) {
    let mut manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let capabilities = manifest["required_capabilities"].as_array_mut().unwrap();
    let before = capabilities.len();
    capabilities.retain(|item| item != capability);
    assert_eq!(capabilities.len() + 1, before);
    if capabilities.is_empty() {
        manifest["format_version"] = 1.into();
    }
    let error = read_with_manifest(bundle, &manifest)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("inconsistent manifest capabilities"),
        "{error}"
    );
}

pub fn read_with_manifest(
    bundle: &VerifiedBundle,
    manifest: &serde_json::Value,
) -> Result<VerifiedBundle, dotm::bundle::BundleError> {
    let mut archive = tar::Builder::new(zstd::stream::Encoder::new(Vec::new(), 3).unwrap());
    let mut add = |path: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        archive.append_data(&mut header, path, bytes).unwrap();
    };
    add("manifest.json", &serde_json::to_vec(manifest).unwrap());
    for (digest, blob) in &bundle.blobs {
        add(&format!("blobs/{digest}"), blob);
    }
    let compressed = archive.into_inner().unwrap().finish().unwrap();
    let digest = format!("{:x}", Sha256::digest(&compressed));
    read_verified(&compressed, &digest)
}
