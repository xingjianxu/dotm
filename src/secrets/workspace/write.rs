use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::path::Path;

use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::build::{Evaluation, valid_host_name};
use crate::secrets::{cancel::Cancellation, private_file::edit_with_cancellation};
use crate::secrets::{decrypt, load_identities, local_decryption_identities, path_error};

use super::{MetadataEntry, SecretItem, Snapshot, encryptor, read_metadata, sha256};

pub enum SecretWrite<'a> {
    Set(Option<&'a Path>),
    Ciphertext {
        bytes: &'a [u8],
        recipients: &'a [String],
    },
    Edit(Option<&'a Path>),
    Rekey(Option<&'a Path>),
}

/// Serialize dotm writers for this host and bind the metadata to the exact ciphertext bytes.
pub fn write_secret(
    workspace: &Path,
    evaluation: &mut Evaluation,
    item: &SecretItem,
    method: SecretWrite<'_>,
) -> io::Result<()> {
    let host = &evaluation.host;
    if !item.valid() || !valid_host_name(host) {
        return Err(io::Error::other("invalid host, user or secret name"));
    }
    let directory = format!("hosts/{host}/secrets");
    let relative = item.relative_path();
    let relative_ciphertext = format!("{directory}/{relative}");
    let relative_metadata = format!("{directory}/metadata.json");
    let ciphertext_path = workspace.join(&relative_ciphertext);
    let metadata_path = workspace.join(&relative_metadata);
    let entry_parent = ciphertext_path.parent().expect("secret path has a parent");

    let mut snapshot = Snapshot {
        workspace,
        inputs: &mut evaluation.inputs,
        files: BTreeMap::new(),
    };
    let recipients = snapshot
        .recipients(item, &evaluation.authorizations)
        .map_err(|error| path_error(Path::new(&relative_ciphertext), error))?;
    // Watch cancellation around the private editor and the commit point.
    // Input to set is read without watching signals, before any files are staged.
    let new_from_input = match method {
        SecretWrite::Set(path) => {
            let input: Box<dyn Read> = match path {
                Some(path) => Box::new(File::open(path).map_err(|error| path_error(path, error))?),
                None => Box::new(io::stdin().lock()),
            };
            Some(encrypt(input, encryptor(&recipients)?)?)
        }
        _ => None,
    };

    fs::create_dir_all(entry_parent).map_err(|error| path_error(entry_parent, error))?;
    let root = File::open(workspace.join(&directory))?;
    let cancellation = Cancellation::watch()?;
    loop {
        match root.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => cancellation.wait_briefly()?,
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
    let parent = File::open(entry_parent)?;
    let mut metadata = read_metadata(snapshot.read(&relative_metadata)?, &relative_metadata)?;
    let previous = snapshot.read(&relative_ciphertext)?;
    let ciphertext = match method {
        SecretWrite::Set(_) => new_from_input.expect("set encrypted its input"),
        SecretWrite::Ciphertext {
            bytes,
            recipients: used,
        } => {
            if used != recipients {
                return Err(io::Error::other(
                    "age authorization changed during import; retry",
                ));
            }
            super::verify_ciphertext(bytes)?;
            bytes.to_vec()
        }
        SecretWrite::Edit(identity) => {
            let mut initial = Zeroizing::new(Vec::new());
            if let Some(previous) = previous {
                decrypt(previous, &identities(identity)?, &mut *initial)
                    .map_err(|error| path_error(&ciphertext_path, error))?;
            }
            edit_with_cancellation(&parent, &initial, &cancellation, |file| {
                encrypt(file, encryptor(&recipients)?)
            })?
        }
        SecretWrite::Rekey(identity) => {
            let previous = previous.ok_or_else(|| {
                path_error(&ciphertext_path, io::Error::from(io::ErrorKind::NotFound))
            })?;
            let mut output = Vec::new();
            let mut stream = encryptor(&recipients)?
                .wrap_output(&mut output)
                .map_err(io::Error::other)?;
            decrypt(previous, &identities(identity)?, &mut stream)
                .map_err(|error| path_error(&ciphertext_path, error))?;
            stream.finish()?;
            output
        }
    };
    metadata.insert(
        relative,
        MetadataEntry {
            recipients,
            ciphertext_sha256: sha256(&ciphertext),
        },
    );
    let mut encoded = serde_json::to_vec_pretty(&metadata).map_err(io::Error::other)?;
    encoded.push(b'\n');
    let pending_ciphertext = stage(entry_parent, &ciphertext)?;
    let pending_metadata = stage(&workspace.join(directory), &encoded)?;
    if !evaluation.inputs.matches_workspace(workspace) {
        return Err(io::Error::other(
            "workspace changed while preparing the secret; retry",
        ));
    }
    cancellation.check()?;
    pending_ciphertext
        .persist(&ciphertext_path)
        .map_err(|error| path_error(&ciphertext_path, error.into()))?;
    parent.sync_all()?;
    pending_metadata
        .persist(&metadata_path)
        .map_err(|error| path_error(&metadata_path, error.into()))?;
    root.sync_all()
}

fn identities(path: Option<&Path>) -> io::Result<Vec<crate::secrets::Identity>> {
    path.map_or_else(local_decryption_identities, load_identities)
}

fn encrypt(input: impl Read, encryptor: age::Encryptor) -> io::Result<Vec<u8>> {
    let mut ciphertext = Vec::new();
    encrypt_into(input, &mut ciphertext, encryptor)?;
    Ok(ciphertext)
}

/// Stream plaintext into an age writer without putting it in ordinary buffers.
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

fn stage(parent: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}
