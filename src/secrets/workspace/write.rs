use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use zeroize::Zeroizing;

use crate::secrets::cancel::Cancellation;
use crate::secrets::management;
use crate::secrets::private_file::edit_with_cancellation;
use crate::secrets::{decrypt, path_error};

use super::{
    METADATA, Metadata, SecretItem, encryptor, public_key, read_optional, sha256, transaction,
};

pub enum SecretWrite<'a> {
    Set(Option<&'a Path>),
    Ciphertext {
        bytes: &'a [u8],
        recipient: &'a str,
        replace: bool,
    },
    Edit,
}

pub fn lock(workspace: &Path) -> io::Result<File> {
    let file = File::open(workspace)?;
    file.lock()?;
    transaction::recover(workspace)?;
    Ok(file)
}

pub(in crate::secrets) fn cancellable_lock(
    workspace: &Path,
    cancellation: &Cancellation,
) -> io::Result<File> {
    let file = File::open(workspace)?;
    cancellation.lock(&file)?;
    transaction::recover(workspace)?;
    Ok(file)
}

pub fn write_secret(
    workspace: &Path,
    item: &SecretItem,
    method: SecretWrite<'_>,
) -> io::Result<()> {
    let cancellation = Cancellation::watch()?;
    let _lock = cancellable_lock(workspace, &cancellation)?;
    write(workspace, item, method, || Ok(()), &cancellation)
}

/// The import caller holds the workspace lock through validation and publication.
pub fn write_secret_then(
    workspace: &Path,
    item: &SecretItem,
    method: SecretWrite<'_>,
    publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    write(workspace, item, method, publish, &Cancellation::watch()?)
}

fn previous(
    workspace: &Path,
    item: &SecretItem,
    metadata: &Metadata,
    recipient: &str,
) -> io::Result<Option<Vec<u8>>> {
    let relative = item.relative_path();
    let bytes = read_optional(workspace, &relative)?;
    if let Some(bytes) = &bytes {
        metadata
            .verify(item, bytes, recipient)
            .map_err(|error| path_error(Path::new(&relative), error))?;
    } else if metadata.items.contains_key(&item.name) {
        return Err(path_error(
            Path::new(&relative),
            io::Error::from(io::ErrorKind::NotFound),
        ));
    }
    Ok(bytes)
}

pub struct CiphertextUpdate {
    pub path: String,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

/// Prepare replacements for an existing workspace store under the workspace lock.
pub fn prepare_ciphertext_updates(
    workspace: &Path,
    recipient: &str,
    items: &BTreeMap<SecretItem, Vec<u8>>,
) -> io::Result<Vec<CiphertextUpdate>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    if public_key(workspace)? != recipient {
        return Err(io::Error::other("workspace public key changed during pull"));
    }
    let before = read_optional(workspace, METADATA)?
        .ok_or_else(|| io::Error::other("missing secrets/metadata.json"))?;
    let mut metadata = Metadata::decode(Some(&before), recipient)?;
    let mut updates = Vec::new();
    for (item, ciphertext) in items {
        if !item.valid() {
            return Err(io::Error::other("invalid secret name"));
        }
        let path = item.relative_path();
        let before = previous(workspace, item, &metadata, recipient)?
            .ok_or_else(|| io::Error::other("missing secret ciphertext"))?;
        super::verify_ciphertext(ciphertext, recipient)
            .map_err(|error| path_error(Path::new(&path), error))?;
        metadata.items.insert(item.name.clone(), sha256(ciphertext));
        updates.push(CiphertextUpdate {
            path,
            before,
            after: ciphertext.clone(),
        });
    }
    updates.push(CiphertextUpdate {
        path: METADATA.to_owned(),
        before,
        after: metadata.encode()?,
    });
    Ok(updates)
}

/// Under the exclusive workspace lock, publish a prepared secret batch through the durable
/// secret journal. The error flag identifies failures after the journal became authoritative.
pub fn commit_ciphertext_updates(
    workspace: &Path,
    recipient: &str,
    updates: Vec<CiphertextUpdate>,
) -> Result<(), (bool, io::Error)> {
    if updates.is_empty() {
        return Ok(());
    }
    let cancellation = Cancellation::watch().map_err(|error| (false, error))?;
    let (expected, changes): (BTreeMap<_, _>, BTreeMap<_, _>) = updates
        .into_iter()
        .map(|update| {
            (
                (update.path.clone(), update.before),
                (update.path, Some(update.after)),
            )
        })
        .unzip();
    transaction::publish(
        workspace,
        changes,
        || cancellation.check(),
        || {
            if public_key(workspace)? != recipient {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "workspace public key changed during pull. Retry the command",
                ));
            }
            for (path, before) in expected {
                if read_optional(workspace, &path)?.as_deref() != Some(before.as_slice()) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{path:?} changed during pull. Retry the command"),
                    ));
                }
            }
            cancellation.check()
        },
    )
}

fn write(
    workspace: &Path,
    item: &SecretItem,
    method: SecretWrite<'_>,
    publish: impl FnOnce() -> io::Result<()>,
    cancellation: &Cancellation,
) -> io::Result<()> {
    if !item.valid() {
        return Err(io::Error::other("invalid secret name"));
    }
    let path = item.relative_path();
    let recipient = public_key(workspace)?;
    let mut metadata = Metadata::load(workspace, &recipient)?;
    let previous = previous(workspace, item, &metadata, &recipient)?;
    let ciphertext = match method {
        SecretWrite::Set(input) => {
            let encryptor = encryptor(&recipient)?;
            match input {
                Some(path) => cancellation
                    .open_input(path)
                    .and_then(|input| encrypt(input, encryptor))
                    .map_err(|error| path_error(path, error))?,
                None => encrypt(cancellation.stdin()?, encryptor)?,
            }
        }
        SecretWrite::Ciphertext {
            bytes,
            recipient: used,
            replace,
        } => {
            if !replace && previous.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "{path:?}: item already exists; select its existing declaration or choose another secret name"
                    ),
                ));
            }
            if used != recipient {
                return Err(io::Error::other(
                    "workspace public key changed during import; retry",
                ));
            }
            super::verify_ciphertext(bytes, &recipient)?;
            bytes.to_vec()
        }
        SecretWrite::Edit => {
            let mut initial = Zeroizing::new(Vec::new());
            if let Some(previous) = &previous {
                let identity = management::unlock(workspace, &recipient, cancellation)?;
                decrypt(previous.as_slice(), &identity, &mut *initial)
                    .map_err(|error| path_error(Path::new(&path), error))?;
            }
            // The editor's working copy belongs in volatile storage.
            let directory = File::open("/dev/shm")?;
            edit_with_cancellation(&directory, &initial, cancellation, |file| {
                encrypt(file, encryptor(&recipient)?)
            })?
        }
    };

    let old_metadata = read_optional(workspace, METADATA)?;
    metadata
        .items
        .insert(item.name.clone(), sha256(&ciphertext));
    transaction::commit(
        workspace,
        BTreeMap::from([
            (path.clone(), Some(ciphertext)),
            (METADATA.to_owned(), Some(metadata.encode()?)),
        ]),
        || cancellation.check(),
    )?;
    if let Err(error) = publish() {
        // Publication may fail after the encrypted item has become durable.
        // Restore its original bytes and metadata before releasing the lock.
        transaction::commit(
            workspace,
            BTreeMap::from([(path, previous), (METADATA.to_owned(), old_metadata)]),
            || Ok(()),
        )?;
        return Err(error);
    }
    Ok(())
}

pub fn list(workspace: &Path) -> io::Result<Vec<String>> {
    let _lock = lock(workspace)?;
    let Some(recipient) = super::optional_public(workspace)? else {
        let metadata = Metadata::new("");
        return metadata.checked_items(workspace).and_then(|names| {
            if read_optional(workspace, METADATA)?.is_some() {
                Err(io::Error::other("missing keys/dotm.pub"))
            } else {
                Ok(names.into_iter().collect())
            }
        });
    };
    Ok(Metadata::load(workspace, &recipient)?
        .checked_items(workspace)?
        .into_iter()
        .collect())
}

pub fn remove(workspace: &Path, item: &SecretItem) -> io::Result<()> {
    if !item.valid() {
        return Err(io::Error::other("invalid secret name"));
    }
    let cancellation = Cancellation::watch()?;
    let _lock = cancellable_lock(workspace, &cancellation)?;
    let recipient = public_key(workspace)?;
    let mut metadata = Metadata::load(workspace, &recipient)?;
    let path = item.relative_path();
    if previous(workspace, item, &metadata, &recipient)?.is_none() {
        return Err(path_error(
            Path::new(&path),
            io::Error::from(io::ErrorKind::NotFound),
        ));
    }
    metadata.items.remove(&item.name);
    transaction::commit(
        workspace,
        BTreeMap::from([
            (path, None),
            (METADATA.to_owned(), Some(metadata.encode()?)),
        ]),
        || cancellation.check(),
    )
}

pub(in crate::secrets) fn rotate_items(
    workspace: &Path,
    old: &crate::secrets::Identity,
    recipient: &str,
    cancellation: &Cancellation,
) -> io::Result<BTreeMap<String, Option<Vec<u8>>>> {
    let metadata = Metadata::load(workspace, &old.recipient)?;
    let mut updated = Metadata::new(recipient);
    let mut changes = BTreeMap::new();
    for name in metadata.checked_items(workspace)? {
        cancellation.check()?;
        let item = SecretItem { name };
        let path = item.relative_path();
        let previous = previous(workspace, &item, &metadata, &old.recipient)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let mut ciphertext = Vec::new();
        let mut stream = encryptor(recipient)?
            .wrap_output(&mut ciphertext)
            .map_err(io::Error::other)?;
        decrypt(previous.as_slice(), old, &mut stream).map_err(|_| {
            path_error(
                Path::new(&path),
                io::Error::other("cannot decrypt with the current workspace private key"),
            )
        })?;
        stream.finish()?;
        updated.items.insert(item.name, sha256(&ciphertext));
        changes.insert(path, Some(ciphertext));
    }
    changes.insert(METADATA.to_owned(), Some(updated.encode()?));
    Ok(changes)
}

fn encrypt(input: impl Read, encryptor: age::Encryptor) -> io::Result<Vec<u8>> {
    let mut ciphertext = Vec::new();
    encrypt_into(input, &mut ciphertext, encryptor)?;
    Ok(ciphertext)
}

/// Stream plaintext into an age writer using a zeroizing buffer.
pub fn encrypt_into(
    mut input: impl Read,
    output: impl Write,
    encryptor: age::Encryptor,
) -> io::Result<()> {
    let mut output = encryptor.wrap_output(output).map_err(io::Error::other)?;
    let mut buffer = Zeroizing::new([0; 8192]);
    loop {
        match input.read(buffer.as_mut()) {
            Ok(0) => break,
            Ok(count) => output.write_all(&buffer[..count])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    output.finish().map(|_| ())
}
