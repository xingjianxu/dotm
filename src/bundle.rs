use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tar::{Archive, Builder, EntryType, Header};

use crate::build::{
    BuildError, BuildErrorKind, ContentOrigin, Declaration, Evaluation, Inputs, Priority,
};

mod cache;
pub use cache::{BuildOutput, BundleInfo, BundleSelector, Cache, LocatedBundle};

const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub format_version: u32,
    pub host: String,
    pub workspace_id: String,
    pub workspace_fingerprint: String,
    pub declarations: Vec<Declaration<BlobContent>>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BlobContent {
    pub blob: String,
    pub origin: ContentOrigin,
    pub priority: Priority,
}

#[derive(Debug)]
pub struct VerifiedBundle {
    sha256: String,
    pub manifest: Manifest,
    pub blobs: BTreeMap<String, Vec<u8>>,
}

impl VerifiedBundle {
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

#[derive(Debug)]
pub enum BundleError {
    Io(io::Error),
    Build(BuildError),
    Invalid(String),
    WorkspaceChanged(String),
}

impl BundleError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Build(error) if error.kind != BuildErrorKind::Io => 2,
            Self::Invalid(_) => 4,
            Self::Build(_) | Self::Io(_) | Self::WorkspaceChanged(_) => 1,
        }
    }
}

impl fmt::Display for BundleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Build(error) => error.fmt(formatter),
            Self::Invalid(message) => write!(formatter, "invalid bundle: {message}"),
            Self::WorkspaceChanged(host) => {
                write!(
                    formatter,
                    "host {host:?}: workspace changed during build; retry"
                )
            }
        }
    }
}

impl std::error::Error for BundleError {}

impl From<io::Error> for BundleError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn invalid(message: impl Into<String>) -> BundleError {
    BundleError::Invalid(message.into())
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

struct EncodedBundle {
    manifest: Manifest,
    bytes: Vec<u8>,
    inputs: Inputs,
    logs: Vec<u8>,
}

fn fingerprint(inputs: &Inputs, declarations: &[Declaration<BlobContent>]) -> io::Result<String> {
    // Include emitted candidates so an uncaptured Ruby input can still change the fingerprint.
    let evidence = serde_json::to_vec(&(inputs, declarations)).map_err(io::Error::other)?;
    Ok(sha256(&evidence))
}

fn encode(evaluation: Evaluation, workspace_id: &str) -> Result<EncodedBundle, BundleError> {
    let mut blobs = BTreeMap::new();
    let declarations: Vec<_> = evaluation
        .declarations
        .into_iter()
        .map(|declaration| {
            let Declaration {
                kind,
                arguments,
                attributes,
                target_user,
                source,
                feature_calls,
                content,
            } = declaration;
            Declaration {
                kind,
                arguments,
                attributes,
                target_user,
                source,
                feature_calls,
                content: content.map(|content| {
                    let blob = sha256(&content.bytes);
                    blobs.entry(blob.clone()).or_insert(content.bytes);
                    BlobContent {
                        blob,
                        origin: content.origin,
                        priority: content.priority,
                    }
                }),
            }
        })
        .collect();
    let workspace_fingerprint = fingerprint(&evaluation.inputs, &declarations)?;
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        host: evaluation.host,
        workspace_id: workspace_id.to_owned(),
        workspace_fingerprint,
        declarations,
    };
    let encoder = zstd::stream::Encoder::new(Vec::new(), 3)?;
    let mut archive = Builder::new(encoder);
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    append(&mut archive, "manifest.json", &manifest_bytes)?;
    for (digest, bytes) in blobs {
        append(&mut archive, &format!("blobs/{digest}"), &bytes)?;
    }
    Ok(EncodedBundle {
        manifest,
        bytes: archive.into_inner()?.finish()?,
        inputs: evaluation.inputs,
        logs: evaluation.logs,
    })
}

fn append(archive: &mut Builder<impl io::Write>, path: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(0o644);
    header.set_size(bytes.len() as u64);
    archive.append_data(&mut header, path, bytes)
}

/// Verify the exact compressed bytes before opening the archive. No workspace or Ruby is needed.
pub fn read_verified(bytes: &[u8], expected: &str) -> Result<VerifiedBundle, BundleError> {
    if !is_sha256(expected) {
        return Err(invalid(
            "expected SHA-256 must be 64 lowercase hexadecimal characters",
        ));
    }
    let digest = sha256(bytes);
    if digest != expected {
        return Err(invalid(format!(
            "SHA-256 mismatch: expected {expected}, got {digest}"
        )));
    }
    let decoder = zstd::stream::Decoder::new(bytes)
        .map_err(|error| invalid(format!("cannot decompress archive: {error}")))?;
    let mut archive = Archive::new(decoder);
    let mut manifest = None;
    let mut blobs = BTreeMap::new();
    for entry in archive.entries().map_err(archive_error)?.raw(true) {
        let mut entry = entry.map_err(archive_error)?;
        let path = entry.path_bytes().into_owned();
        if !entry.header().entry_type().is_file() {
            return Err(invalid(format!(
                "archive entry {:?} is not a regular file",
                String::from_utf8_lossy(&path)
            )));
        }
        if path == b"manifest.json" {
            if manifest.is_some() {
                return Err(invalid("duplicate manifest.json"));
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data).map_err(archive_error)?;
            manifest = Some(parse_manifest(&data)?);
            continue;
        }
        let digest = std::str::from_utf8(&path)
            .ok()
            .and_then(|path| path.strip_prefix("blobs/"))
            .filter(|digest| is_sha256(digest))
            .ok_or_else(|| {
                invalid(format!(
                    "unexpected archive entry {:?}",
                    String::from_utf8_lossy(&path)
                ))
            })?;
        if blobs.contains_key(digest) {
            return Err(invalid(format!("duplicate blob {digest}")));
        }
        let mut blob = Vec::new();
        entry.read_to_end(&mut blob).map_err(archive_error)?;
        if sha256(&blob) != digest {
            return Err(invalid(format!("SHA-256 mismatch for blob {digest}")));
        }
        blobs.insert(digest.to_owned(), blob);
    }
    // tar's iterator consumes the first zero block. Drain the decoder to validate
    // the remaining end-of-archive marker and the complete compressed stream.
    let mut decoder = archive.into_inner();
    let mut tail_size = 0;
    let mut buffer = [0; 8192];
    loop {
        let read = decoder.read(&mut buffer).map_err(archive_error)?;
        if read == 0 {
            break;
        }
        if buffer[..read].iter().all(|&byte| byte == 0) {
            tail_size += read;
        } else {
            return Err(invalid("data after end of tar archive"));
        }
    }
    if tail_size < 512 || tail_size % 512 != 0 {
        return Err(invalid("missing tar end marker"));
    }
    let manifest = manifest.ok_or_else(|| invalid("missing manifest.json"))?;
    let references: BTreeSet<_> = manifest
        .declarations
        .iter()
        .filter_map(|declaration| declaration.content.as_ref().map(|content| &content.blob))
        .collect();
    for digest in &references {
        if !blobs.contains_key(*digest) {
            return Err(invalid(format!("missing blob {digest}")));
        }
    }
    if references.len() != blobs.len() {
        return Err(invalid("archive contains unreferenced blobs"));
    }

    Ok(VerifiedBundle {
        sha256: digest,
        manifest,
        blobs,
    })
}

fn parse_manifest(data: &[u8]) -> Result<Manifest, BundleError> {
    #[derive(Deserialize)]
    struct ManifestVersion {
        format_version: u32,
    }

    let version: ManifestVersion = serde_json::from_slice(data)
        .map_err(|error| invalid(format!("cannot parse manifest.json: {error}")))?;
    if version.format_version != FORMAT_VERSION {
        return Err(invalid(format!(
            "unsupported manifest format version {}",
            version.format_version
        )));
    }
    let manifest: Manifest = serde_json::from_slice(data)
        .map_err(|error| invalid(format!("cannot parse manifest.json: {error}")))?;
    if manifest.host.is_empty()
        || matches!(manifest.host.as_str(), "." | "..")
        || manifest.host.contains(['/', '\0'])
    {
        return Err(invalid("invalid logical host in manifest.json"));
    }
    if !is_sha256(&manifest.workspace_id) || !is_sha256(&manifest.workspace_fingerprint) {
        return Err(invalid("invalid workspace identity or fingerprint"));
    }
    Ok(manifest)
}

fn archive_error(error: io::Error) -> BundleError {
    invalid(format!("cannot read archive: {error}"))
}
