use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use age::armor::ArmoredReader;
use serde::{Deserialize, Serialize};

use crate::build::{
    BuildError, BuildErrorKind, Evaluation, FileData, FileFragment, Inputs, SourceLocation,
    missing, relative_path,
};
use crate::bundle::sha256;

mod write;
pub use write::{SecretWrite, encrypt_into, write_secret, write_secret_then};

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SecretItem {
    pub name: String,
    pub user: Option<String>,
}

impl SecretItem {
    pub fn valid(&self) -> bool {
        valid_component(&self.name) && self.user.as_deref().is_none_or(valid_component)
    }

    pub fn relative_path(&self) -> String {
        let name = &self.name;
        match &self.user {
            Some(user) => format!("users/{user}/{name}.age"),
            None => format!("host/{name}.age"),
        }
    }

    fn rekey_command(&self, host: &str) -> String {
        let scope = match &self.user {
            Some(user) => format!("--user {}", quote(user)),
            None => "--system".to_owned(),
        };
        let end_of_options = if self.name.starts_with('-') {
            "-- "
        } else {
            ""
        };
        format!(
            "dotm secret rekey --host {} {scope} {end_of_options}{}",
            quote(host),
            quote(&self.name)
        )
    }
}

fn valid_component(value: &str) -> bool {
    !value.is_empty() && !matches!(value, "." | "..") && !value.contains(['/', '\0'])
}

fn quote(value: &str) -> String {
    shlex::try_quote(value)
        .expect("names contain no NUL")
        .into_owned()
}

#[derive(Debug, Deserialize)]
pub(crate) struct Authorizations {
    host_key: Option<Key>,
    user_keys: BTreeMap<String, Key>,
    grants: Vec<Grant>,
}

#[derive(Debug, Deserialize)]
struct Key {
    path: Option<String>,
    value: Option<String>,
    source: SourceLocation,
}

#[derive(Debug, Deserialize)]
struct Grant {
    item: SecretItem,
    key: Key,
}

#[derive(Deserialize, Serialize)]
struct MetadataEntry {
    recipients: Vec<String>,
    ciphertext_sha256: String,
}

type Metadata = BTreeMap<String, MetadataEntry>;

pub(crate) struct ResolvedSecret {
    pub bytes: Vec<u8>,
    pub recipients: Vec<String>,
}

type ResolvingError = (BuildErrorKind, String);

/// Check explicitly declared keys and resolve ciphertext referenced by emitted file candidates.
pub(crate) fn resolve(
    workspace: &Path,
    evaluation: &mut Evaluation,
) -> Result<BTreeMap<SecretItem, ResolvedSecret>, BuildError> {
    let mut references = BTreeMap::new();
    for declaration in &evaluation.declarations {
        if let Some(FileData::Sensitive { fragments }) =
            declaration.content.as_ref().map(|content| &content.data)
        {
            for fragment in fragments {
                if let FileFragment::Secret { item, source } = fragment {
                    references.entry(item).or_insert(source);
                }
            }
        }
    }
    let mut snapshot = Snapshot {
        workspace,
        inputs: &mut evaluation.inputs,
        files: BTreeMap::new(),
    };
    let host = &evaluation.host;
    let directory = format!("hosts/{host}/secrets");
    let metadata_path = format!("{directory}/metadata.json");
    let metadata = if references.is_empty() {
        Ok(Metadata::new())
    } else {
        snapshot
            .read(&metadata_path)
            .and_then(|bytes| read_metadata(bytes, &metadata_path))
    };
    let mut resolved = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut worst = BuildErrorKind::Ruby;
    for (item, source) in references {
        let path = format!("{directory}/{}", item.relative_path());
        let result = snapshot.resolve_item(item, &evaluation.authorizations, &metadata, &path);
        match result {
            Ok(ciphertext) => {
                resolved.insert(item.clone(), ciphertext);
            }
            Err((kind, message)) => {
                if kind == BuildErrorKind::SecretAuthorization {
                    worst = kind;
                }
                let user = &item.user;
                let rekey = if kind == BuildErrorKind::SecretAuthorization {
                    format!(
                        "; run `{}` with an identity that can decrypt it",
                        item.rekey_command(host)
                    )
                } else {
                    String::new()
                };
                diagnostics.push(format!(
                    "secret {path:?} (target user {user:?}, {}:{}): {message}{rekey}",
                    source.path, source.line
                ));
            }
        }
    }
    // Keys of unused entries still belong to this host's declarations and
    // their absence or modification must invalidate the workspace snapshot.
    let keys = evaluation
        .authorizations
        .host_key
        .iter()
        .chain(evaluation.authorizations.user_keys.values())
        .chain(
            evaluation
                .authorizations
                .grants
                .iter()
                .map(|grant| &grant.key),
        );
    for key in keys {
        if let Err(error) = snapshot.public_key(key) {
            worst = BuildErrorKind::SecretAuthorization;
            diagnostics.push(error.to_string());
        }
    }
    if diagnostics.is_empty() {
        Ok(resolved)
    } else {
        Err(BuildError::with_diagnostic(
            worst,
            host.clone(),
            diagnostics.join("\n"),
            std::mem::take(&mut evaluation.logs),
        ))
    }
}

/// Resolve and fingerprint the authorization used before asking the source to encrypt.
pub fn authorized_recipients(
    workspace: &Path,
    evaluation: &mut Evaluation,
    item: &SecretItem,
) -> io::Result<Vec<String>> {
    Snapshot {
        workspace,
        inputs: &mut evaluation.inputs,
        files: BTreeMap::new(),
    }
    .recipients(item, &evaluation.authorizations)
}

struct Snapshot<'a> {
    workspace: &'a Path,
    inputs: &'a mut Inputs,
    files: BTreeMap<String, Option<Vec<u8>>>,
}

impl Snapshot<'_> {
    fn read(&mut self, path: &str) -> io::Result<Option<&[u8]>> {
        use std::collections::btree_map::Entry;
        let bytes = match self.files.entry(path.to_owned()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(slot) => {
                let loaded = read_optional(self.workspace, path)?;
                if let Some(bytes) = &loaded {
                    let digest = sha256(bytes);
                    if let Some(previous) = self.inputs.read_files.get(path) {
                        if *previous != digest {
                            return Err(io::Error::other(format!(
                                "{path:?} changed during evaluation; retry"
                            )));
                        }
                    } else {
                        self.inputs.read_files.insert(path.to_owned(), digest);
                    }
                } else {
                    self.inputs.missing_paths.push(path.to_owned());
                }
                slot.insert(loaded)
            }
        };
        Ok(bytes.as_deref())
    }

    fn resolve_item(
        &mut self,
        item: &SecretItem,
        authorizations: &Authorizations,
        metadata: &io::Result<Metadata>,
        path: &str,
    ) -> Result<ResolvedSecret, ResolvingError> {
        if !item.valid() {
            return Err((
                BuildErrorKind::Ruby,
                "invalid secret name or user".to_owned(),
            ));
        }
        let auth_error =
            |error: io::Error| (BuildErrorKind::SecretAuthorization, error.to_string());
        let recipients = self.recipients(item, authorizations).map_err(auth_error)?;
        let bytes = self
            .read(path)
            .map_err(|error| (BuildErrorKind::Ruby, error.to_string()))?
            .ok_or_else(|| {
                (
                    BuildErrorKind::Ruby,
                    "referenced ciphertext is missing".to_owned(),
                )
            })?;
        let entries = metadata
            .as_ref()
            .map_err(|error| (BuildErrorKind::SecretAuthorization, error.to_string()))?;
        let entry = entries.get(&item.relative_path()).ok_or_else(|| {
            (
                BuildErrorKind::SecretAuthorization,
                "entry missing from secrets/metadata.json".to_owned(),
            )
        })?;
        if entry.recipients != recipients {
            return Err((
                BuildErrorKind::SecretAuthorization,
                "current recipients differ from secrets/metadata.json".to_owned(),
            ));
        }
        if entry.ciphertext_sha256 != sha256(bytes) {
            return Err((
                BuildErrorKind::SecretAuthorization,
                "ciphertext does not match secrets/metadata.json".to_owned(),
            ));
        }
        verify_ciphertext(bytes).map_err(auth_error)?;
        Ok(ResolvedSecret {
            bytes: bytes.to_vec(),
            recipients,
        })
    }

    fn recipients(
        &mut self,
        item: &SecretItem,
        authorizations: &Authorizations,
    ) -> io::Result<Vec<String>> {
        let primary = item
            .user
            .as_ref()
            .and_then(|user| authorizations.user_keys.get(user))
            .or(authorizations.host_key.as_ref())
            .ok_or_else(|| io::Error::other("declare host_age_key in the selected host entry"))?;
        let mut recipients = BTreeSet::from([self.public_key(primary)?]);
        for grant in &authorizations.grants {
            if grant.item == *item {
                recipients.insert(self.public_key(&grant.key)?);
            }
        }
        let recipients: Vec<_> = recipients.into_iter().collect();
        validate_recipients(&recipients)?;
        Ok(recipients)
    }

    fn public_key(&mut self, declaration: &Key) -> io::Result<String> {
        let mut read = || -> io::Result<String> {
            if let Some(value) = declaration.value.as_ref() {
                return Ok(parse_recipient(value.trim())?.to_string());
            }
            let path = declaration
                .path
                .as_deref()
                .ok_or_else(|| io::Error::other("missing age public key or path"))?;
            let bytes = self
                .read(path)?
                .ok_or_else(|| io::Error::other("missing public key file"))
                .map_err(|error| super::path_error(Path::new(path), error))?;
            let invalid_file =
                || io::Error::other(format!("{path:?}: expected one native age public key"));
            let mut lines = std::str::from_utf8(bytes)
                .map_err(|_| invalid_file())?
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'));
            let value = lines.next().ok_or_else(invalid_file)?;
            if lines.next().is_some() {
                return Err(invalid_file());
            }
            Ok(parse_recipient(value)
                .map_err(|_| invalid_file())?
                .to_string())
        };
        read().map_err(|error| {
            io::Error::other(format!(
                "{}:{}: {error}",
                declaration.source.path, declaration.source.line
            ))
        })
    }
}

fn read_optional(workspace: &Path, path: &str) -> io::Result<Option<Vec<u8>>> {
    if !relative_path(path) {
        return Err(io::Error::other(format!(
            "{path:?} is not a workspace-relative path"
        )));
    }
    let absolute = workspace.join(path);
    match fs::symlink_metadata(&absolute) {
        Err(error) if missing(&error) => return Ok(None),
        Err(error) => return Err(super::path_error(Path::new(path), error)),
        Ok(_) => {}
    }
    let bytes = (|| {
        if !fs::metadata(&absolute)?.is_file() {
            return Err(io::Error::other("expected a regular file"));
        }
        fs::read(&absolute)
    })()
    .map_err(|error| super::path_error(Path::new(path), error))?;
    Ok(Some(bytes))
}

fn read_metadata(bytes: Option<&[u8]>, path: &str) -> io::Result<Metadata> {
    bytes.map_or_else(
        || Ok(Metadata::new()),
        |bytes| {
            serde_json::from_slice(bytes).map_err(|error| {
                io::Error::other(format!(
                    "invalid {path:?} at line {}, column {}",
                    error.line(),
                    error.column()
                ))
            })
        },
    )
}

enum NativeRecipient {
    #[allow(deprecated)] // Existing dotm identities use the classic age format.
    Classic(age::x25519::Recipient),
    PostQuantum(age::pq::Recipient),
    TaggedPostQuantum(age::tagpq::Recipient),
}

impl NativeRecipient {
    fn as_age(&self) -> &dyn age::Recipient {
        match self {
            Self::Classic(recipient) => recipient,
            Self::PostQuantum(recipient) => recipient,
            Self::TaggedPostQuantum(recipient) => recipient,
        }
    }
}

impl std::fmt::Display for NativeRecipient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Classic(recipient) => recipient.fmt(formatter),
            Self::PostQuantum(recipient) => recipient.fmt(formatter),
            Self::TaggedPostQuantum(recipient) => recipient.fmt(formatter),
        }
    }
}

fn parse_recipient(value: &str) -> io::Result<NativeRecipient> {
    if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::Classic(recipient))
    } else if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::PostQuantum(recipient))
    } else if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::TaggedPostQuantum(recipient))
    } else {
        Err(io::Error::other("expected a native age public key"))
    }
}

fn parse_recipients(values: &[String]) -> io::Result<Vec<NativeRecipient>> {
    if values.is_empty() || !values.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(io::Error::other(
            "age recipients must be nonempty, sorted and unique",
        ));
    }
    let mut recipients = Vec::with_capacity(values.len());
    for value in values {
        let recipient = parse_recipient(value)?;
        if recipient.to_string() != *value {
            return Err(io::Error::other("expected canonical age public keys"));
        }
        if recipients.first().is_some_and(|first| {
            matches!(first, NativeRecipient::Classic(_))
                != matches!(recipient, NativeRecipient::Classic(_))
        }) {
            return Err(io::Error::other(
                "incompatible age recipients: classic X25519 and native post-quantum keys cannot encrypt one file; use keys of the same type",
            ));
        }
        recipients.push(recipient);
    }
    Ok(recipients)
}

pub(crate) fn validate_recipients(values: &[String]) -> io::Result<()> {
    parse_recipients(values).map(|_| ())
}

pub(crate) fn verify_ciphertext(bytes: &[u8]) -> io::Result<()> {
    let decryptor = age::Decryptor::new_buffered(ArmoredReader::new(bytes))
        .map_err(|_| io::Error::other("invalid age ciphertext"))?;
    if decryptor.is_scrypt() {
        return Err(io::Error::other(
            "expected age ciphertext encrypted to public keys",
        ));
    }
    Ok(())
}

/// Create an encryptor for one ordered set of native age public recipients.
pub fn encryptor(recipients: &[String]) -> io::Result<age::Encryptor> {
    let parsed = parse_recipients(recipients)?;
    age::Encryptor::with_recipients(parsed.iter().map(NativeRecipient::as_age))
        .map_err(io::Error::other)
}
