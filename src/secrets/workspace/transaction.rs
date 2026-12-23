use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use tempfile::{Builder, NamedTempFile};

use super::{
    PUBLIC_KEY, PublicationPermissions, directory, fd_path, open_directory, open_regular,
    valid_ciphertext_path, valid_legacy_name,
};
use crate::bundle::sha256;

const JOURNAL: &str = ".dotm-secrets-transaction";
const OPERATIONS: &str = "operations.json";
const LEGACY_METADATA: &str = "secrets/metadata.json";

/// Check for a pending transaction without recovering or changing the workspace.
pub fn recovery_pending(workspace: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(workspace.join(JOURNAL)) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other(
            "invalid workspace secret transaction directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Stage bytes on the workspace filesystem. The journal rename commits the
/// operation. Readers finish any committed transaction before using the store.
pub(in crate::secrets) fn commit(
    workspace: &Path,
    changes: BTreeMap<String, Option<Vec<u8>>>,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    publish(workspace, changes, check, || Ok(())).map_err(|(_, error)| error)
}

/// A true error flag means the journal was published and recovery must complete it.
pub(in crate::secrets) fn publish(
    workspace: &Path,
    changes: BTreeMap<String, Option<Vec<u8>>>,
    check: impl Fn() -> io::Result<()>,
    validate: impl FnOnce() -> io::Result<()>,
) -> Result<(), (bool, io::Error)> {
    stage(workspace, changes, check, validate).map_err(|error| (false, error))?;
    File::open(workspace)
        .and_then(|root| root.sync_all())
        .and_then(|()| recover(workspace))
        .map_err(|error| (true, error))
}

fn stage(
    workspace: &Path,
    changes: BTreeMap<String, Option<Vec<u8>>>,
    check: impl Fn() -> io::Result<()>,
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let root = File::open(workspace)?;
    let permissions = PublicationPermissions::for_workspace(&root)?;
    let workspace = fd_path(&root);
    let staging = Builder::new()
        .prefix(".dotm-secrets-stage-")
        .tempdir_in(&workspace)?;
    let mut operations = BTreeMap::new();
    let mut parents = BTreeSet::new();
    for (relative, data) in changes {
        check()?;
        let target = destination(&relative, false)?;
        let parent = target.parent().expect("relative file");
        if let Some(directory) = open_directory(&root, parent, None)? {
            open_regular(&directory, target.file_name().expect("relative file"))?;
        }
        if data.is_some() {
            parents.insert(parent.to_owned());
        }
        let digest = match data {
            Some(data) => {
                let digest = sha256(&data);
                let path = staging.path().join(&digest);
                if !path.exists() {
                    let mut file = File::create_new(path)?;
                    file.write_all(&data)?;
                    file.sync_all()?;
                }
                Some(digest)
            }
            None => None,
        };
        operations.insert(relative, digest);
    }
    let mut manifest = File::create_new(staging.path().join(OPERATIONS))?;
    serde_json::to_writer(&mut manifest, &operations).map_err(io::Error::other)?;
    manifest.sync_all()?;
    File::open(staging.path())?.sync_all()?;
    // A missing or unwritable destination directory must fail before the
    // journal becomes authoritative.
    for parent in parents {
        check()?;
        let directory =
            open_directory(&root, &parent, Some(permissions))?.expect("created directory");
        NamedTempFile::new_in(fd_path(&directory))?;
    }
    check()?;
    validate()?;
    fs::rename(staging.path(), workspace.join(JOURNAL))
}

pub(crate) fn recover(workspace: &Path) -> io::Result<()> {
    if !recovery_pending(workspace)? {
        return Ok(());
    }
    let root = File::open(workspace)?;
    let permissions = PublicationPermissions::for_workspace(&root)?;
    let workspace = fd_path(&root);
    let journal = workspace.join(JOURNAL);
    let journal_dir = directory(&journal)?;
    let manifest = journal_file(&journal_dir, OPERATIONS)?;
    let operations: BTreeMap<String, Option<String>> =
        serde_json::from_slice(&fs::read(fd_path(&manifest))?).map_err(io::Error::other)?;

    // Validate complete recovery evidence before modifying a destination.
    let mut replacements = Vec::new();
    let legacy = operations.contains_key(LEGACY_METADATA);
    for (relative, digest) in operations {
        let target = if relative == LEGACY_METADATA {
            // An older release may have committed a transaction containing its
            // metadata. Verify the staged bytes and recover only live inputs.
            None
        } else {
            let target = destination(&relative, legacy)?;
            if let Some(parent) =
                open_directory(&root, target.parent().expect("relative file"), None)?
            {
                open_regular(&parent, target.file_name().expect("relative file"))?;
            }
            Some(target.to_owned())
        };
        if let Some(digest) = &digest {
            if !crate::bundle::is_sha256(digest) {
                return Err(io::Error::other(
                    "invalid workspace secret transaction digest",
                ));
            }
            let source = journal_file(&journal_dir, digest)?;
            if sha256(&fs::read(fd_path(&source))?) != *digest {
                return Err(io::Error::other(
                    "workspace secret transaction digest mismatch",
                ));
            }
        }
        if let Some(target) = target {
            replacements.push((target, digest));
        }
    }
    for (target, digest) in replacements {
        let parent = target.parent().expect("relative file");
        let name = target.file_name().expect("relative file");
        if let Some(digest) = digest {
            let directory =
                open_directory(&root, parent, Some(permissions))?.expect("created directory");
            let path = fd_path(&directory);
            let mut staging = NamedTempFile::new_in(&path)?;
            let source = journal_file(&journal_dir, &digest)?;
            io::copy(&mut File::open(fd_path(&source))?, &mut staging)?;
            permissions.set_group_access(staging.as_file(), 0o660)?;
            staging.as_file().sync_all()?;
            staging
                .persist(path.join(name))
                .map_err(|error| error.error)?;
            directory.sync_all()?;
        } else if let Some(directory) = open_directory(&root, parent, None)? {
            match fs::remove_file(fd_path(&directory).join(name)) {
                Ok(()) => directory.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    // Unpublish the complete journal atomically before deleting its evidence.
    let completed = Builder::new()
        .prefix(".dotm-secrets-stage-")
        .tempdir_in(&workspace)?;
    fs::rename(&journal, completed.path().join("completed"))?;
    root.sync_all()?;
    Ok(())
}

fn journal_file(directory: &File, name: &str) -> io::Result<File> {
    open_regular(directory, OsStr::new(name))?
        .ok_or_else(|| io::Error::other("missing workspace secret transaction file"))
}

fn destination(relative: &str, legacy: bool) -> io::Result<&Path> {
    let legacy_path = legacy
        && relative
            .strip_prefix("secrets/")
            .and_then(|path| path.strip_suffix(".age"))
            .is_some_and(valid_legacy_name);
    if relative != PUBLIC_KEY && !valid_ciphertext_path(relative) && !legacy_path {
        return Err(io::Error::other(
            "invalid workspace secret transaction destination",
        ));
    }
    Ok(Path::new(relative))
}
