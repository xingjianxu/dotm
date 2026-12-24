use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use zeroize::Zeroizing;

use crate::secrets::cancel::Cancellation;
use crate::secrets::management;
use crate::secrets::private_file::edit_with_cancellation;
use crate::secrets::{decrypt, path_error};

use super::{
    PublicationPermissions, SecretItem, ciphertext_paths, directory, encryptor, fd_path,
    open_directory, open_regular, public_key, read_optional, sha256, transaction,
    valid_ciphertext_path, verify_ciphertext,
};

pub enum SecretWrite<'a> {
    Set(Option<&'a Path>),
    Ciphertext {
        bytes: &'a [u8],
        recipient: &'a str,
        replace: bool,
    },
    Edit(Option<&'a Path>),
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

pub fn valid_ciphertext_operand(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    bytes.ends_with(b".age") && !bytes.iter().any(|byte| matches!(byte, 0 | b'\r' | b'\n'))
}

pub fn write_secret(workspace: &Path, path: &Path, method: SecretWrite<'_>) -> io::Result<()> {
    let cancellation = Cancellation::watch()?;
    let _lock = cancellable_lock(workspace, &cancellation)?;
    let workspace = fs::canonicalize(workspace)?;
    let root = directory(Path::new("/"))?;
    let absolute = resolve_operand(path, &root).map_err(|error| path_error(path, error))?;
    let destination = match absolute.strip_prefix(&workspace) {
        Ok(relative) => {
            let relative = relative
                .to_str()
                .filter(|name| valid_ciphertext_path(name))
                .ok_or_else(|| io::Error::other("invalid workspace secret path"))?;
            Destination::Workspace(relative)
        }
        Err(_) => Destination::External {
            root: &root,
            relative: absolute
                .strip_prefix("/")
                .expect("absolute ciphertext path"),
        },
    };
    write(&workspace, destination, method, || Ok(()), &cancellation)
}

/// The import caller holds the workspace lock through validation and publication.
pub fn write_secret_then(
    workspace: &Path,
    item: &SecretItem,
    method: SecretWrite<'_>,
    publish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if !item.valid() {
        return Err(io::Error::other("invalid workspace secret path"));
    }
    write(
        workspace,
        Destination::Workspace(&item.name),
        method,
        publish,
        &Cancellation::watch()?,
    )
}

fn resolve_operand(path: &Path, root: &File) -> io::Result<PathBuf> {
    if !valid_ciphertext_operand(path) {
        return Err(io::Error::other("invalid ciphertext path"));
    }
    let path = std::path::absolute(path)?;
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                // The prefix must be a real directory for ".." to resolve.
                open_directory(root, &relative, None)?
                    .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                relative.pop();
            }
            Component::Normal(name) => relative.push(name),
            Component::Prefix(_) => unreachable!("Linux ciphertext path"),
        }
    }
    Ok(Path::new("/").join(relative))
}

enum Destination<'a> {
    Workspace(&'a str),
    External { root: &'a File, relative: &'a Path },
}

impl Destination<'_> {
    fn path(&self) -> &Path {
        match self {
            Self::Workspace(relative) => Path::new(relative),
            Self::External { relative, .. } => relative,
        }
    }

    fn read(&self, workspace: &Path) -> io::Result<Option<Vec<u8>>> {
        match self {
            Self::Workspace(relative) => read_optional(workspace, relative),
            Self::External { root, relative } => {
                let read = || {
                    let Some(parent) =
                        open_directory(root, relative.parent().expect("ciphertext parent"), None)?
                    else {
                        return Ok(None);
                    };
                    read_external(&parent, relative)
                };
                read().map_err(|error| path_error(&Path::new("/").join(relative), error))
            }
        }
    }
}

fn read_external(parent: &File, relative: &Path) -> io::Result<Option<Vec<u8>>> {
    open_regular(parent, relative.file_name().expect("ciphertext name"))?
        .map(|file| fs::read(fd_path(&file)))
        .transpose()
}

fn previous(workspace: &Path, path: &str, recipient: &str) -> io::Result<Option<Vec<u8>>> {
    verified_previous(workspace, &Destination::Workspace(path), recipient)
}

fn verified_previous(
    workspace: &Path,
    destination: &Destination<'_>,
    recipient: &str,
) -> io::Result<Option<Vec<u8>>> {
    let bytes = destination.read(workspace)?;
    if let Some(bytes) = &bytes {
        verify_ciphertext(bytes, recipient)
            .map_err(|error| path_error(destination.path(), error))?;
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
    let mut updates = Vec::new();
    for (item, ciphertext) in items {
        if !item.valid() {
            return Err(io::Error::other("invalid workspace secret path"));
        }
        let path = item.relative_path();
        let before = previous(workspace, &path, recipient)?
            .ok_or_else(|| io::Error::other("missing secret ciphertext"))?;
        verify_ciphertext(ciphertext, recipient)
            .map_err(|error| path_error(Path::new(&path), error))?;
        updates.push(CiphertextUpdate {
            path,
            before,
            after: ciphertext.clone(),
        });
    }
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
    destination: Destination<'_>,
    method: SecretWrite<'_>,
    publish: impl FnOnce() -> io::Result<()>,
    cancellation: &Cancellation,
) -> io::Result<()> {
    let path = destination.path();
    let recipient = public_key(workspace)?;
    let previous = verified_previous(workspace, &destination, &recipient)?;
    let verify_unchanged = || {
        if public_key(workspace)? != recipient || destination.read(workspace)? != previous {
            return Err(concurrent_change());
        }
        Ok(())
    };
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
                        "{path:?}: item already exists; select its existing declaration or choose another secret path"
                    ),
                ));
            }
            if used != recipient {
                return Err(io::Error::other(
                    "workspace public key changed during import; retry",
                ));
            }
            verify_ciphertext(bytes, &recipient)?;
            bytes.to_vec()
        }
        SecretWrite::Edit(selected) => {
            let mut initial = Zeroizing::new(Vec::new());
            if let Some(previous) = &previous {
                if selected.is_none()
                    && let Some(decrypted) =
                        crate::daemon::client::try_decrypt_bytes(previous, Some(&recipient))
                            .map_err(|error| path_error(path, error))?
                {
                    initial = decrypted;
                } else {
                    let identity =
                        management::unlock(workspace, &recipient, selected, cancellation)?;
                    decrypt(previous.as_slice(), &identity, &mut *initial)
                        .map_err(|error| path_error(path, error))?;
                }
            }
            // The editor's working copy belongs in volatile storage.
            let directory = File::open("/dev/shm")?;
            let edited = edit_with_cancellation(&directory, &initial, cancellation, |mut file| {
                if matches_plaintext(&mut file, &initial)? {
                    return Ok(None);
                }
                file.rewind()?;
                encrypt(file, encryptor(&recipient)?).map(Some)
            })?;
            let Some(ciphertext) = edited else {
                return verify_unchanged();
            };
            ciphertext
        }
    };

    let path = match destination {
        Destination::Workspace(path) => path.to_owned(),
        Destination::External { root, relative } => {
            let publish_external = || {
                verify_unchanged()?;
                cancellation.check()?;
                let parent_path = relative.parent().expect("ciphertext parent");
                let parent =
                    open_directory(root, parent_path, Some(PublicationPermissions::Default))?
                        .expect("created directory");
                let mut staging = tempfile::NamedTempFile::new_in(fd_path(&parent))?;
                staging.write_all(&ciphertext)?;
                staging.as_file().sync_all()?;
                verify_unchanged()?;
                let current_parent =
                    open_directory(root, parent_path, None)?.ok_or_else(concurrent_change)?;
                let original = parent.metadata()?;
                let current = current_parent.metadata()?;
                if (original.dev(), original.ino()) != (current.dev(), current.ino())
                    || read_external(&parent, relative)? != previous
                {
                    return Err(concurrent_change());
                }
                cancellation.check()?;
                let target = fd_path(&parent).join(relative.file_name().expect("ciphertext name"));
                if previous.is_some() {
                    staging.persist(target).map_err(|error| error.error)?;
                } else {
                    staging
                        .persist_noclobber(target)
                        .map_err(|error| error.error)?;
                }
                parent.sync_all()
            };
            return publish_external()
                .map_err(|error| path_error(&Path::new("/").join(relative), error));
        }
    };

    transaction::publish(
        workspace,
        BTreeMap::from([(path.clone(), Some(ciphertext))]),
        || cancellation.check(),
        verify_unchanged,
    )
    .map_err(|(_, error)| error)?;
    if let Err(error) = publish() {
        // Publication may fail after the encrypted item has become durable.
        // Restore its original bytes before releasing the lock.
        transaction::commit(workspace, BTreeMap::from([(path, previous)]), || Ok(()))?;
        return Err(error);
    }
    Ok(())
}

fn concurrent_change() -> io::Error {
    io::Error::other("workspace public key or ciphertext changed while writing the secret; retry")
}

fn matches_plaintext(file: &mut File, mut expected: &[u8]) -> io::Result<bool> {
    let mut buffer = Zeroizing::new([0; 8192]);
    loop {
        let count = file.read(&mut buffer[..])?;
        if count == 0 {
            return Ok(expected.is_empty());
        }
        let Some(remaining) = expected.strip_prefix(&buffer[..count]) else {
            return Ok(false);
        };
        expected = remaining;
    }
}

pub fn list(workspace: &Path) -> io::Result<Vec<String>> {
    let _lock = lock(workspace)?;
    let mut paths: Vec<_> = ciphertext_paths(workspace, || Ok(()))?
        .into_iter()
        .filter_map(|path| path.into_os_string().into_string().ok())
        .filter(|path| valid_ciphertext_path(path))
        .collect();
    paths.sort_unstable();
    Ok(paths)
}

pub(in crate::secrets) struct RotatedCiphertexts {
    pub before: BTreeMap<String, String>,
    pub changes: BTreeMap<String, Option<Vec<u8>>>,
}

pub(in crate::secrets) fn rotate_items(
    workspace: &Path,
    old: &crate::secrets::Identity,
    recipient: &str,
    cancellation: &Cancellation,
) -> io::Result<RotatedCiphertexts> {
    let mut before = BTreeMap::new();
    let mut changes = BTreeMap::new();
    visit_rotation_items(workspace, old, cancellation, |path, previous| {
        let mut ciphertext = Vec::new();
        let mut stream = encryptor(recipient)?
            .wrap_output(&mut ciphertext)
            .map_err(io::Error::other)?;
        decrypt_rotation_item(path, previous, old, &mut stream)?;
        stream.finish()?;
        before.insert(path.to_owned(), sha256(previous));
        changes.insert(path.to_owned(), Some(ciphertext));
        Ok(())
    })?;
    Ok(RotatedCiphertexts { before, changes })
}

pub(in crate::secrets) fn validate_rotation_items(
    workspace: &Path,
    old: &crate::secrets::Identity,
    cancellation: &Cancellation,
) -> io::Result<Vec<String>> {
    let mut paths = Vec::new();
    visit_rotation_items(workspace, old, cancellation, |path, previous| {
        decrypt_rotation_item(path, previous, old, io::sink())?;
        paths.push(path.to_owned());
        Ok(())
    })?;
    Ok(paths)
}

fn visit_rotation_items(
    workspace: &Path,
    old: &crate::secrets::Identity,
    cancellation: &Cancellation,
    mut visit: impl FnMut(&str, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    for path in ciphertext_paths(workspace, || cancellation.check())? {
        cancellation.check()?;
        let path = path
            .to_str()
            .filter(|path| valid_ciphertext_path(path))
            .ok_or_else(|| path_error(&path, io::Error::other("invalid workspace secret path")))?;
        let previous = previous(workspace, path, &old.recipient)?
            .ok_or_else(|| path_error(Path::new(path), io::ErrorKind::NotFound.into()))?;
        visit(path, &previous)?;
    }
    cancellation.check()
}

fn decrypt_rotation_item(
    path: &str,
    ciphertext: &[u8],
    old: &crate::secrets::Identity,
    output: impl Write,
) -> io::Result<()> {
    decrypt(ciphertext, old, output).map_err(|_| {
        path_error(
            Path::new(path),
            io::Error::other("cannot decrypt with the current workspace private key"),
        )
    })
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
