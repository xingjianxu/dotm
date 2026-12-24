#![allow(dead_code)]

use dotm::bundle::{BundleError, VerifiedBundle, read_verified};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub fn assert_capability_is_required(bundle: &VerifiedBundle, capability: &str) {
    let mut manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let capabilities = manifest["required_capabilities"].as_array_mut().unwrap();
    let before = capabilities.len();
    capabilities.retain(|item| item != capability);
    assert_eq!(capabilities.len() + 1, before);
    if capabilities.is_empty() {
        manifest["format_version"] = 1.into();
    }
    let error = read_with_manifest(bundle, &manifest).unwrap_err();
    assert!(
        error.contains("inconsistent manifest capabilities"),
        "{error}"
    );
}

pub fn read_with_manifest(
    bundle: &VerifiedBundle,
    manifest: &Value,
) -> Result<VerifiedBundle, String> {
    read_with_bundle_manifest(bundle, manifest).map_err(|error| error.to_string())
}

pub fn read_with_bundle_manifest(
    bundle: &VerifiedBundle,
    manifest: &Value,
) -> Result<VerifiedBundle, BundleError> {
    read_with_blobs(
        manifest,
        bundle
            .blobs
            .iter()
            .map(|(digest, blob)| (digest.as_str(), blob.as_slice())),
    )
}

pub fn read_with_blobs<'a>(
    manifest: &Value,
    blobs: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> Result<VerifiedBundle, BundleError> {
    let mut archive = tar::Builder::new(zstd::stream::Encoder::new(Vec::new(), 3).unwrap());
    let mut add = |path: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        archive.append_data(&mut header, path, bytes).unwrap();
    };
    add("manifest.json", &serde_json::to_vec(manifest).unwrap());
    for (digest, blob) in blobs {
        add(&format!("blobs/{digest}"), blob);
    }
    let compressed = archive.into_inner().unwrap().finish().unwrap();
    let digest = format!("{:x}", Sha256::digest(&compressed));
    read_verified(&compressed, &digest)
}
