use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use tempfile::{Builder, NamedTempFile};

use super::{METADATA, PUBLIC_KEY, directory, valid_name};
use crate::bundle::sha256;

const JOURNAL: &str = ".dotm-secrets-transaction";
const OPERATIONS: &str = "operations.json";

pub(crate) fn recovery_pending(workspace: &Path) -> io::Result<bool> {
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
    let staging = Builder::new()
        .prefix(".dotm-secrets-stage-")
        .tempdir_in(workspace)?;
    let mut operations = BTreeMap::new();
    let mut parents = BTreeSet::new();
    for (relative, data) in changes {
        check()?;
        let target = destination(workspace, &relative)?;
        if data.is_some() {
            parents.insert(
                target
                    .parent()
                    .expect("workspace data directory")
                    .to_owned(),
            );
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
        ensure_directory(&parent)?;
        NamedTempFile::new_in(parent)?;
    }
    check()?;
    validate()?;
    fs::rename(staging.path(), workspace.join(JOURNAL))
}

pub(crate) fn recover(workspace: &Path) -> io::Result<()> {
    if !recovery_pending(workspace)? {
        return Ok(());
    }
    let journal = workspace.join(JOURNAL);
    let operations: BTreeMap<String, Option<String>> =
        serde_json::from_slice(&fs::read(journal.join(OPERATIONS))?).map_err(io::Error::other)?;
    // Validate complete recovery evidence before modifying a destination.
    let mut replacements = Vec::new();
    for (relative, digest) in operations {
        let target = destination(workspace, &relative)?;
        let source = digest
            .map(|digest| {
                if !crate::bundle::is_sha256(&digest) {
                    return Err(io::Error::other(
                        "invalid workspace secret transaction digest",
                    ));
                }
                let source = journal.join(&digest);
                if !fs::symlink_metadata(&source)?.is_file() {
                    return Err(io::Error::other(
                        "invalid workspace secret transaction file",
                    ));
                }
                let bytes = fs::read(&source)?;
                if sha256(&bytes) != digest {
                    return Err(io::Error::other(
                        "workspace secret transaction digest mismatch",
                    ));
                }
                Ok(source)
            })
            .transpose()?;
        replacements.push((target, source));
    }
    for (target, source) in replacements {
        let parent = target.parent().expect("workspace data directory");
        match source {
            Some(source) => {
                let directory = ensure_directory(parent)?;
                let mut staging = NamedTempFile::new_in(parent)?;
                io::copy(&mut File::open(source)?, &mut staging)?;
                staging.as_file().sync_all()?;
                staging.persist(&target).map_err(|error| error.error)?;
                directory.sync_all()?;
            }
            None => match fs::remove_file(&target) {
                Ok(()) => directory(parent)?.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            },
        }
    }
    // Unpublish the complete journal atomically before deleting its evidence.
    let completed = Builder::new()
        .prefix(".dotm-secrets-stage-")
        .tempdir_in(workspace)?;
    fs::rename(&journal, completed.path().join("completed"))?;
    File::open(workspace)?.sync_all()?;
    Ok(())
}

fn ensure_directory(path: &Path) -> io::Result<File> {
    if let Err(error) = fs::create_dir(path)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    directory(path)
}

fn destination(workspace: &Path, relative: &str) -> io::Result<PathBuf> {
    if !matches!(relative, PUBLIC_KEY | METADATA)
        && !relative
            .strip_prefix("secrets/")
            .and_then(|name| name.strip_suffix(".age"))
            .is_some_and(valid_name)
    {
        return Err(io::Error::other(
            "invalid workspace secret transaction destination",
        ));
    }
    let target = workspace.join(relative);
    let parent = target.parent().expect("workspace data directory");
    match directory(parent) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        other => {
            other?;
        }
    }
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(_) => return Err(io::Error::other("expected a regular workspace secret file")),
    }
    Ok(target)
}
