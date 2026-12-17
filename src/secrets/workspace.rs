use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use age::armor::ArmoredReader;
use serde::{Deserialize, Serialize};

use crate::build::{
    BuildError, BuildErrorKind, Evaluation, FileData, FileFragment, Inputs, missing,
};
use crate::bundle::{is_sha256, sha256};
use crate::secrets::path_error;

pub(super) mod transaction;
pub(crate) use transaction::{recover, recovery_pending};
mod write;
pub use write::{
    CiphertextUpdate, SecretWrite, commit_ciphertext_updates, encrypt_into, list, lock,
    prepare_ciphertext_updates, remove, write_secret, write_secret_then,
};
pub(super) use write::{cancellable_lock, rotate_items};

pub const PUBLIC_KEY: &str = "keys/dotm.pub";
pub const METADATA: &str = "secrets/metadata.json";

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecretItem {
    pub name: String,
}

impl SecretItem {
    pub fn valid(&self) -> bool {
        valid_name(&self.name)
    }

    pub fn relative_path(&self) -> String {
        format!("secrets/{}.age", self.name)
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty() && !matches!(value, "." | "..") && !value.contains(['/', '\0'])
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Metadata {
    public_key_sha256: String,
    items: BTreeMap<String, String>,
}

impl Metadata {
    pub(super) fn new(recipient: &str) -> Self {
        Self {
            public_key_sha256: sha256(recipient.as_bytes()),
            items: BTreeMap::new(),
        }
    }

    pub(super) fn load(workspace: &Path, recipient: &str) -> io::Result<Self> {
        Self::decode(read_optional(workspace, METADATA)?.as_deref(), recipient)
    }

    fn decode(bytes: Option<&[u8]>, recipient: &str) -> io::Result<Self> {
        let Some(bytes) = bytes else {
            return Ok(Self::new(recipient));
        };
        let metadata: Self = serde_json::from_slice(bytes)
            .map_err(|_| io::Error::other("invalid secrets/metadata.json"))?;
        if metadata.public_key_sha256 != sha256(recipient.as_bytes()) {
            return Err(io::Error::other(
                "workspace public key does not match secrets/metadata.json",
            ));
        }
        if metadata
            .items
            .iter()
            .any(|(name, digest)| !valid_name(name) || !is_sha256(digest))
        {
            return Err(io::Error::other(
                "invalid item name or digest in secrets/metadata.json",
            ));
        }
        Ok(metadata)
    }

    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    fn verify(&self, item: &SecretItem, bytes: &[u8], recipient: &str) -> io::Result<()> {
        if !self
            .items
            .get(&item.name)
            .is_some_and(|digest| *digest == sha256(bytes))
        {
            return Err(io::Error::other(
                "ciphertext does not match secrets/metadata.json",
            ));
        }
        verify_ciphertext(bytes, recipient)
    }

    pub(super) fn checked_items(&self, workspace: &Path) -> io::Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        let path = workspace.join("secrets");
        match directory(&path) {
            Ok(_) => {
                for entry in fs::read_dir(path)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    let Some(bytes) = name.as_encoded_bytes().strip_suffix(b".age") else {
                        continue;
                    };
                    let name = std::str::from_utf8(bytes).map_err(io::Error::other)?;
                    if !valid_name(name) || !entry.file_type()?.is_file() {
                        return Err(io::Error::other("invalid ciphertext entry in secrets/"));
                    }
                    names.insert(name.to_owned());
                }
            }
            Err(error) if missing(&error) => {}
            Err(error) => return Err(error),
        }
        if !names.iter().eq(self.items.keys()) {
            return Err(io::Error::other(
                "ciphertext entries do not match secrets/metadata.json",
            ));
        }
        Ok(names)
    }
}

pub(super) fn directory(path: &Path) -> io::Result<fs::File> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other("expected a real directory"));
    }
    fs::File::open(path)
}

pub(super) fn read_optional(workspace: &Path, path: &str) -> io::Result<Option<Vec<u8>>> {
    let absolute = workspace.join(path);
    let read = || {
        directory(absolute.parent().expect("workspace data has a parent"))?;
        if !fs::symlink_metadata(&absolute)?.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        fs::read(&absolute)
    };
    match read() {
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(super::path_error(Path::new(path), error)),
        Ok(bytes) => Ok(Some(bytes)),
    }
}

fn record_read(workspace: &Path, path: &str, inputs: &mut Inputs) -> io::Result<Option<Vec<u8>>> {
    let bytes = read_optional(workspace, path)?;
    if let Some(bytes) = &bytes {
        let digest = sha256(bytes);
        if inputs
            .read_files
            .get(path)
            .is_some_and(|previous| *previous != digest)
            || inputs.missing_paths.iter().any(|previous| previous == path)
        {
            return Err(io::Error::other(format!(
                "{path:?} changed during evaluation; retry"
            )));
        }
        inputs.read_files.insert(path.to_owned(), digest);
    } else if inputs.read_files.contains_key(path) {
        return Err(io::Error::other(format!(
            "{path:?} changed during evaluation; retry"
        )));
    } else {
        inputs.missing_paths.push(path.to_owned());
    }
    Ok(bytes)
}

pub(crate) struct ResolvedSecrets {
    pub recipient: Option<String>,
    pub items: BTreeMap<SecretItem, Vec<u8>>,
}

pub(crate) fn resolve(
    workspace: &Path,
    evaluation: &mut Evaluation,
) -> Result<ResolvedSecrets, BuildError> {
    let resolve = |inputs: &mut Inputs| {
        let public = record_read(workspace, PUBLIC_KEY, inputs)?;
        let metadata = record_read(workspace, METADATA, inputs)?;
        let recipient = public
            .as_deref()
            .map(parse_workspace_public_key)
            .transpose()?;
        let metadata = match &recipient {
            Some(recipient) => Some(Metadata::decode(metadata.as_deref(), recipient)?),
            None if metadata.is_some() => return Err(io::Error::other("missing keys/dotm.pub")),
            None => None,
        };
        let mut items = BTreeMap::new();
        for declaration in &evaluation.declarations {
            let Some(FileData::Sensitive { fragments }) =
                declaration.content.as_ref().map(|content| &content.data)
            else {
                continue;
            };
            for fragment in fragments {
                let FileFragment::Secret { item, source, .. } = fragment else {
                    continue;
                };
                if items.contains_key(item) {
                    continue;
                }
                let path = item.relative_path();
                let bytes = (|| {
                    if !item.valid() {
                        return Err(io::Error::other("invalid secret name"));
                    }
                    let recipient = recipient
                        .as_deref()
                        .ok_or_else(|| io::Error::other("missing keys/dotm.pub"))?;
                    let bytes = record_read(workspace, &path, inputs)?
                        .ok_or_else(|| io::Error::other("referenced ciphertext is missing"))?;
                    metadata
                        .as_ref()
                        .expect("recipient has metadata")
                        .verify(item, &bytes, recipient)?;
                    Ok(bytes)
                })()
                .map_err(|error| {
                    io::Error::other(format!(
                        "secret {path:?} ({}:{}): {error}",
                        source.path, source.line
                    ))
                })?;
                items.insert(item.clone(), bytes);
            }
        }
        Ok(ResolvedSecrets { recipient, items })
    };
    resolve(&mut evaluation.inputs).map_err(|error| {
        BuildError::with_diagnostic(
            BuildErrorKind::SecretAuthorization,
            evaluation.host.clone(),
            error.to_string(),
            std::mem::take(&mut evaluation.logs),
        )
    })
}

pub(super) fn optional_public(workspace: &Path) -> io::Result<Option<String>> {
    read_optional(workspace, PUBLIC_KEY)?
        .as_deref()
        .map(parse_workspace_public_key)
        .transpose()
}

fn parse_workspace_public_key(bytes: &[u8]) -> io::Result<String> {
    parse_public_key(bytes).map_err(|error| path_error(Path::new(PUBLIC_KEY), error))
}

pub fn public_key(workspace: &Path) -> io::Result<String> {
    optional_public(workspace)?
        .ok_or_else(|| io::Error::other("missing keys/dotm.pub; run dotm key init or import"))
}

enum NativeRecipient {
    #[allow(deprecated)]
    Classic(age::x25519::Recipient),
    PostQuantum(age::pq::Recipient),
}

impl NativeRecipient {
    fn as_age(&self) -> &dyn age::Recipient {
        match self {
            Self::Classic(recipient) => recipient,
            Self::PostQuantum(recipient) => recipient,
        }
    }

    fn stanza_tag(&self) -> &'static str {
        match self {
            Self::Classic(_) => "X25519",
            Self::PostQuantum(_) => "mlkem768x25519",
        }
    }
}

impl std::fmt::Display for NativeRecipient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Classic(recipient) => recipient.fmt(formatter),
            Self::PostQuantum(recipient) => recipient.fmt(formatter),
        }
    }
}

fn parse_recipient(value: &str) -> io::Result<NativeRecipient> {
    if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::Classic(recipient))
    } else if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::PostQuantum(recipient))
    } else {
        Err(io::Error::other("expected one native age public key"))
    }
}

pub(super) fn parse_public_key(bytes: &[u8]) -> io::Result<String> {
    let invalid = || io::Error::other("expected exactly one native age public key");
    let mut lines = std::str::from_utf8(bytes)
        .map_err(|_| invalid())?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let value = lines.next().ok_or_else(invalid)?;
    if lines.next().is_some() {
        return Err(invalid());
    }
    Ok(parse_recipient(value)?.to_string())
}

fn canonical_recipient(value: &str) -> io::Result<NativeRecipient> {
    let recipient = parse_recipient(value)?;
    if recipient.to_string() != value {
        return Err(io::Error::other("expected a canonical age public key"));
    }
    Ok(recipient)
}

pub(crate) fn validate_recipient(value: &str) -> io::Result<()> {
    canonical_recipient(value).map(|_| ())
}

pub(crate) fn verify_ciphertext(bytes: &[u8], recipient: &str) -> io::Result<()> {
    let expected = canonical_recipient(recipient)?.stanza_tag();
    let invalid = || io::Error::other("invalid age ciphertext");
    age::Decryptor::new_buffered(ArmoredReader::new(bytes)).map_err(|_| invalid())?;
    let mut lines = BufReader::new(ArmoredReader::new(bytes)).lines();
    if lines.next().transpose()?.as_deref() != Some("age-encryption.org/v1") {
        return Err(invalid());
    }
    // The age header parser verifies stanza syntax. Count the actual recipient
    // stanzas here, permitting age's deliberately meaningless grease stanzas.
    let mut count = 0;
    for line in lines {
        let line = line?;
        if line.starts_with("--- ") {
            if count == 1 {
                return Ok(());
            }
            break;
        }
        if let Some(tag) = line
            .strip_prefix("-> ")
            .and_then(|fields| fields.split(' ').next())
        {
            if tag == expected {
                count += 1;
            } else if !tag.ends_with("-grease") {
                break;
            }
        }
    }
    Err(io::Error::other(
        "ciphertext requires exactly one matching type of native age recipient",
    ))
}

pub fn encryptor(recipient: &str) -> io::Result<age::Encryptor> {
    let parsed = canonical_recipient(recipient)?;
    age::Encryptor::with_recipients(std::iter::once(parsed.as_age())).map_err(io::Error::other)
}
