use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, RenameFlags, open, openat, readlinkat, renameat2};
use nix::libc;
use nix::sys::stat::{FileStat, Mode, SFlag, fstat, fstatat, mkdirat};
use nix::sys::statvfs::{FsFlags, fstatvfs};
use nix::unistd::{
    AccessFlags, Gid, Uid, UnlinkatFlags, faccessat, fchownat, getegid, geteuid, getgroups,
    symlinkat, unlinkat,
};
use sha2::{Digest, Sha256};

use crate::secrets::workspace::{encrypt_into, encryptor};
use crate::state::{ApplyStore, DeletionIntent};
use crate::target::withdrawal::{self, Candidate, Observed};
use crate::target::{
    DesiredKind, DesiredResource, Issue, PreflightObject, ResourceKind, ResourcePlan, TargetUser,
    backup_candidates,
};

use super::{actions, originals};

const DIRECTORY_FLAGS: OFlag = OFlag::O_PATH
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW);
const OBJECT_FLAGS: OFlag = OFlag::O_PATH.union(OFlag::O_NOFOLLOW);

#[derive(Clone, Copy)]
struct Attributes {
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
}

impl Attributes {
    fn requested(resource: &DesiredResource) -> Self {
        Self {
            mode: resource.mode,
            uid: resource.uid,
            gid: resource.gid,
        }
    }

    fn new(kind: ResourceKind, requested: Self, preserve: Option<&FileStat>) -> Self {
        Self {
            mode: requested.mode.or_else(|| match kind {
                ResourceKind::File => Some(preserve.map_or(0o644, |stat| stat.st_mode & 0o7777)),
                ResourceKind::Directory => Some(0o755),
                _ => None,
            }),
            uid: requested.uid.or_else(|| preserve.map(|stat| stat.st_uid)),
            gid: requested.gid.or_else(|| preserve.map(|stat| stat.st_gid)),
        }
    }

    fn changes(self, stat: &FileStat) -> bool {
        self.uid.is_some_and(|uid| uid != stat.st_uid)
            || self.gid.is_some_and(|gid| gid != stat.st_gid)
            || self.mode.is_some_and(|mode| mode != stat.st_mode & 0o7777)
    }

    fn with_current(self, stat: &FileStat) -> Self {
        Self {
            mode: self.mode.or(Some(stat.st_mode & 0o7777)),
            uid: self.uid.or(Some(stat.st_uid)),
            gid: self.gid.or(Some(stat.st_gid)),
        }
    }
}

pub(super) fn preflight(resources: &[ResourcePlan]) -> Result<(), (u8, Issue, bool)> {
    let declared: BTreeMap<_, _> = resources
        .iter()
        .map(|resource| (resource.desired.path.as_path(), resource))
        .collect();
    let mut incomplete = None;
    for resource in resources {
        if let Err(error) = check_resource(resource, &declared) {
            let issue = Issue {
                path: Some(resource.desired.path.clone()),
                attribute: Some("filesystem"),
                message: error.to_string(),
                sources: resource
                    .desired
                    .sources
                    .get("type")
                    .cloned()
                    .unwrap_or_default(),
            };
            let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
            if error.kind() == io::ErrorKind::InvalidInput {
                return Err((4, issue, false));
            }
            if incomplete.is_none() || !permission_denied {
                incomplete = Some((3, issue, permission_denied));
            }
        }
    }
    incomplete.map_or(Ok(()), Err)
}

fn check_resource(
    resource: &ResourcePlan,
    declared: &BTreeMap<&Path, &ResourcePlan>,
) -> io::Result<()> {
    let desired = &resource.desired;
    let (parent, name) = split_path(&desired.path)?;
    validate_link(&desired.kind)?;
    match check_parent(parent, desired, declared)? {
        CheckedParent::Pending(attributes) => {
            virtual_access(attributes, 0o7)?;
            check_ownership(replacement_attributes(resource, None), None)?;
        }
        CheckedParent::Existing(directory, planned) => {
            let current = stat_at(&directory, name)?;
            if let Some(stat) = &current
                && !needs_replacement(resource, &directory, name, stat)?
            {
                let attrs = Attributes::requested(desired);
                if attrs.changes(stat) {
                    let file = open_child(&directory, name, OBJECT_FLAGS)?;
                    ensure_current(&file, stat)?;
                    check_attribute_target(desired, &directory, &file, attrs, stat)?;
                }
                return Ok(());
            }
            check_entry_write(&directory, planned, current.as_ref())?;
            check_ownership(replacement_attributes(resource, current.as_ref()), None)?;
            if let Some(stat) = &current
                && !resource.preserve_original
                && needs_backup(resource, stat)
            {
                check_ownership(backup_attributes(stat), None)?;
            }
        }
    }
    if desired.validate.is_some() {
        actions::check_validation_privilege(desired.user.as_ref(), desired.kind.kind())?;
    }
    Ok(())
}

/// Revalidate each resource against the filesystem at the point of writing. All operations on
/// the final name are relative to the verified parent directory, including temporary names.
pub(super) fn execute(
    resource: &ResourcePlan,
    declared: &BTreeSet<PathBuf>,
    pam_edit: Option<&crate::target::pam::Edit>,
    expected_environment: Option<&str>,
    installing: bool,
    report_backup: impl FnOnce(PathBuf),
    (validate_staged, record_write): (
        impl FnOnce(&File) -> io::Result<()>,
        impl FnOnce(Option<&File>, Option<(originals::Source, &File, Option<&OsStr>)>) -> io::Result<()>,
    ),
) -> io::Result<()> {
    let desired = &resource.desired;
    let (parent, name) = split_path(&desired.path)?;
    validate_link(&desired.kind)?;
    let directory = if let Some(mount_id) = resource.boot_mount {
        let directory = crate::target::open_parent(&desired.path)?
            .ok_or_else(|| conflict("boot configuration parent disappeared after preflight"))?;
        crate::target::boot::verify_fd_mount(&directory, mount_id)?;
        directory
    } else {
        open_parent(parent, desired)?
    };
    let current = stat_at(&directory, name)?;
    if let (Some(mount_id), Some(stat)) = (resource.boot_mount, &current) {
        if current_kind(stat) != desired.kind.kind() {
            return Err(conflict("boot configuration changed type after preflight"));
        }
        let file = open_child(&directory, name, OBJECT_FLAGS)?;
        ensure_current(&file, stat)?;
        crate::target::boot::verify_fd_mount(&file, mount_id)?;
    }
    if let Some(preflight) = &resource.preflight_object {
        check_preflight_object(&directory, name, current.as_ref(), preflight)?;
    }
    if let Some(expected) = expected_environment {
        let stat = current
            .as_ref()
            .ok_or_else(|| conflict("generated environment file disappeared after preflight"))?;
        let file = open_child(&directory, name, OBJECT_FLAGS)?;
        ensure_current(&file, stat)?;
        if withdrawal::metadata_fingerprint(&file.metadata()?) != expected {
            return Err(conflict(
                "generated environment file changed after preflight",
            ));
        }
    }
    if let Some(edit) = pam_edit {
        edit.check_vendor()?;
        let actual = current
            .as_ref()
            .map(|stat| -> io::Result<String> {
                if current_kind(stat) != ResourceKind::File
                    || stat.st_uid != 0
                    || stat.st_gid != 0
                    || stat.st_mode & 0o022 != 0
                {
                    return Err(conflict("PAM service is not a trusted root-owned file"));
                }
                let handle = open_child(&directory, name, OBJECT_FLAGS)?;
                ensure_current(&handle, stat)?;
                let mut file = File::open(fd_path(&handle))?;
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                ensure_current(&handle, stat)?;
                Ok(crate::bundle::sha256(&bytes))
            })
            .transpose()?;
        if actual != edit.expected {
            return Err(conflict(
                "PAM service changed since preflight; rerun the operation",
            ));
        }
    }
    if let Some(stat) = &current
        && !needs_replacement(resource, &directory, name, stat)?
    {
        let attrs = Attributes::requested(desired);
        if attrs.changes(stat) {
            let file = open_child(&directory, name, OBJECT_FLAGS)?;
            ensure_current(&file, stat)?;
            check_attribute_target(desired, &directory, &file, attrs, stat)?;
            record_write(
                None,
                original_source(resource, &directory, name, current.as_ref())?
                    .map(|source| (source, &file, None)),
            )?;
            ensure_current(&file, stat)?;
            if !stat_at(&directory, name)?.is_some_and(|actual| same_state(&actual, stat)) {
                return Err(conflict(
                    "file changed before its attributes could be applied",
                ));
            }
            set_attributes(&file, attrs)?;
        } else {
            let file = open_child(&directory, name, OBJECT_FLAGS)?;
            ensure_current(&file, stat)?;
            record_write(
                None,
                original_source(resource, &directory, name, current.as_ref())?
                    .map(|source| (source, &file, None)),
            )?;
            ensure_current(&file, stat)?;
            if !stat_at(&directory, name)?.is_some_and(|actual| same_state(&actual, stat)) {
                return Err(conflict(
                    "file changed before it could be recorded as managed",
                ));
            }
        }
        return Ok(());
    }
    replace(
        &directory,
        (
            &desired.path,
            desired.user.as_ref(),
            desired.validate.as_deref(),
            installing,
        ),
        &desired.kind,
        replacement_attributes(resource, current.as_ref()),
        current.as_ref(),
        |synced_directory, staged, stage_name| {
            validate_staged(staged)?;
            let backup = current
                .as_ref()
                .filter(|stat| !resource.preserve_original && needs_backup(resource, stat))
                .map(|stat| {
                    let backup_key = resource
                        .backup_recipient
                        .as_deref()
                        .map(encryptor)
                        .transpose()?;
                    save_backup(
                        &directory,
                        synced_directory,
                        name,
                        stat,
                        backup_candidates(&desired.path, declared, desired.hidden_backup),
                        backup_key,
                    )
                })
                .transpose()?;
            if desired.kind.kind() != ResourceKind::Directory
                || current.as_ref().is_some_and(|stat| {
                    matches!(
                        current_kind(stat),
                        ResourceKind::File | ResourceKind::Symlink
                    )
                })
            {
                record_write(
                    Some(staged),
                    original_source(resource, &directory, name, current.as_ref())?
                        .map(|source| (source, staged, Some(stage_name))),
                )?;
            }
            Ok(backup)
        },
        report_backup,
    )
}

fn original_source(
    resource: &ResourcePlan,
    directory: &File,
    name: &OsStr,
    stat: Option<&FileStat>,
) -> io::Result<Option<originals::Source>> {
    if !resource.preserve_original {
        return Ok(None);
    }
    let mut source = originals::Source {
        entry: None,
        contents: None,
        link: None,
    };
    if let Some(stat) = stat {
        match current_kind(stat) {
            ResourceKind::File => source.contents = Some(open_regular(directory, name, stat)?),
            ResourceKind::Symlink => {
                source.link = Some(originals::link_bytes(&readlinkat(directory, name)?));
            }
            _ => return Err(conflict("cannot capture the original object type")),
        }
        let handle = open_child(directory, name, OBJECT_FLAGS)?;
        ensure_current(&handle, stat)?;
        source.entry = Some(handle);
    }
    Ok(Some(source))
}

pub(super) fn restore_original(
    store: &mut ApplyStore<'_>,
    run: i64,
    path: &Path,
    current: &Observed,
    original: &crate::state::originals::Original,
    key: &crate::target::sensitive::TargetKey,
) -> io::Result<()> {
    let (directory, manifest) = original.read(path)?;
    let kind = match original.kind {
        Some(ResourceKind::File) => DesiredKind::File { content: None },
        Some(ResourceKind::Symlink) => DesiredKind::Symlink {
            to: manifest
                .link()
                .ok_or_else(|| conflict("missing original link target"))?,
        },
        _ => return Err(conflict("no original object to restore")),
    };
    let parent = &current.parent;
    let name = path.file_name().expect("withdrawal path has a file name");
    let old = stat_at(parent, name)?.ok_or_else(|| conflict("withdrawal target disappeared"))?;
    let entry = open_child(parent, name, OBJECT_FLAGS)?;
    ensure_current(&entry, &old)?;
    if withdrawal::metadata_fingerprint(&entry.metadata()?) != current.metadata_fingerprint() {
        return Err(conflict("withdrawal target changed before restore"));
    }
    check_entry_write(parent, None, Some(&old))?;
    let attributes = Attributes {
        mode: (kind.kind() == ResourceKind::File).then_some(manifest.mode),
        uid: Some(manifest.uid),
        gid: Some(manifest.gid),
    };
    check_ownership(attributes, None)?;
    let synced_parent = readable_parent(parent)?;
    let mut staged = Staged::prepare(parent, &kind)?;
    manifest.restore(&directory, key, &mut staged.file)?;
    let unchanged = current_kind(&old) == kind.kind()
        && old.st_uid == manifest.uid
        && old.st_gid == manifest.gid
        && match &kind {
            DesiredKind::File { .. } => {
                old.st_mode & 0o7777 == manifest.mode
                    && same_contents(open_regular(parent, name, &old)?, &mut staged.file)?
            }
            DesiredKind::Symlink { to } => readlinkat(parent, name)? == to.as_os_str(),
            _ => false,
        };
    if unchanged {
        ensure_current(&entry, &old)?;
        if !stat_at(parent, name)?.is_some_and(|actual| same_state(&actual, &old)) {
            return Err(conflict("withdrawal target changed before completion"));
        }
    } else {
        set_attributes(&staged.file, attributes)?;
        if kind.kind() == ResourceKind::File {
            staged.file.sync_all()?;
        }
        synced_parent.sync_all()?;
        let intent = crate::state::originals::Intent {
            run,
            kind: current.kind(),
            before: Some(current.metadata_fingerprint()),
            displaced: Some(renamed_identity(&old)),
            after: originals::encode_identity(&staged.file)?,
            stage: Some(staged.name.to_str().expect("ASCII stage name").into()),
        };
        store
            .stage_restore(path, &original.id, &intent)
            .map_err(io::Error::other)?;
        staged.publish(name, Some(&old), None)?;
        synced_parent.sync_all()?;
    }
    store
        .finish_file_withdrawal(run, path, current.kind(), false, true, Some(!unchanged))
        .map_err(io::Error::other)?;
    originals::cleanup(store, original)
}

pub(super) fn verify_restored_original(
    path: &Path,
    original: &crate::state::originals::Original,
    directory: &File,
    manifest: &originals::Manifest,
    key: &crate::target::sensitive::TargetKey,
) -> io::Result<()> {
    let current =
        withdrawal::observe(path)?.ok_or_else(|| conflict("restored file disappeared"))?;
    let name = path.file_name().expect("withdrawal path has a file name");
    let stat =
        stat_at(&current.parent, name)?.ok_or_else(|| conflict("restored file disappeared"))?;
    let entry = open_child(&current.parent, name, OBJECT_FLAGS)?;
    ensure_current(&entry, &stat)?;
    let unchanged = Some(current_kind(&stat)) == original.kind
        && stat.st_uid == manifest.uid
        && stat.st_gid == manifest.gid
        && match original.kind {
            Some(ResourceKind::File) => {
                let mut expected = Sha256::new();
                let mut actual = Sha256::new();
                manifest.restore(directory, key, &mut expected)?;
                io::copy(
                    &mut open_regular(&current.parent, name, &stat)?,
                    &mut actual,
                )?;
                stat.st_mode & 0o7777 == manifest.mode && actual.finalize() == expected.finalize()
            }
            Some(ResourceKind::Symlink) => manifest.link().is_some_and(|to| {
                readlinkat(&current.parent, name).is_ok_and(|actual| actual == to.as_os_str())
            }),
            _ => false,
        };
    ensure_current(&entry, &stat)?;
    if unchanged && stat_at(&current.parent, name)?.is_some_and(|actual| same_state(&actual, &stat))
    {
        Ok(())
    } else {
        Err(conflict(
            "restored object changed before interrupted restoration could be finalized",
        ))
    }
}

fn same_contents(mut original: File, staged: &mut File) -> io::Result<bool> {
    use std::io::Seek;
    let mut left = Sha256::new();
    let mut right = Sha256::new();
    staged.rewind()?;
    io::copy(&mut original, &mut left)?;
    io::copy(staged, &mut right)?;
    Ok(left.finalize() == right.finalize())
}

pub(super) fn recover_original_stage(
    path: &Path,
    intent: &crate::state::originals::Intent,
    published: bool,
) -> io::Result<()> {
    let Some(stage) = &intent.stage else {
        return Ok(());
    };
    if !stage.starts_with(".dotm-") || stage.contains('/') {
        return Err(conflict("invalid original operation staging name"));
    }
    let parent = crate::target::open_parent(path)?
        .ok_or_else(|| conflict("original operation parent disappeared"))?;
    let name = OsStr::new(stage);
    let Some(stat) = stat_at(&parent, name)? else {
        return Ok(());
    };
    let matches = if published {
        intent.displaced.as_deref() == Some(renamed_identity(&stat).as_str())
    } else {
        crate::target::actions::identity::published(&path.with_file_name(stage), &intent.after)?
    };
    if !matches {
        return Err(conflict("original operation staging entry changed"));
    }
    unlinkat(&parent, name, UnlinkatFlags::NoRemoveDir)?;
    readable_parent(&parent)?.sync_all()
}

pub(super) fn check_withdrawal_access(candidate: &Candidate) -> io::Result<()> {
    let Some(observed) = withdrawal::observe(&candidate.path)? else {
        return Ok(());
    };
    let name = candidate
        .path
        .file_name()
        .expect("candidate path has a file name");
    if let Some(stat) = stat_at(&observed.parent, name)? {
        check_entry_write(&observed.parent, None, Some(&stat))?;
    }
    Ok(())
}

/// Claim the entry before checking its identity at the removal point. A check
/// followed by unlinking the public name could remove a concurrent replacement.
pub(super) fn remove_withdrawn(
    store: &mut ApplyStore<'_>,
    run: i64,
    path: &Path,
    observed: &Observed,
    account_sudoers: bool,
) -> io::Result<bool> {
    if !matches!(observed.kind(), ResourceKind::File | ResourceKind::Symlink) {
        return Ok(false);
    }
    let name = path.file_name().expect("candidate path has a file name");
    let directory = readable_parent(&observed.parent)?;
    let inode = match open_child(&directory, name, OBJECT_FLAGS) {
        Ok(inode) => inode,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let actual = fstat(&inode)?;
    let expected = &observed.metadata;
    if actual.st_dev != expected.dev()
        || actual.st_ino != expected.ino()
        || actual.st_ctime != expected.ctime()
        || actual.st_ctime_nsec != expected.ctime_nsec()
    {
        return Ok(false);
    }
    let prefix = if account_sudoers {
        crate::target::account_sudoers::DELETION_PREFIX
    } else {
        STAGING_PREFIX
    };
    let mut stage = RemovalStage::new(&directory, prefix)?;
    let intent = DeletionIntent {
        run,
        path: path.to_owned(),
        kind: observed.kind(),
        stage: stage
            .name
            .to_str()
            .expect("ASCII temporary path")
            .to_owned(),
        stage_identity: directory_identity(&fstat(&stage.private)?),
        object_identity: renamed_identity(&actual),
        committed: false,
    };
    // SQLite must not commit an intent before its stage has a durable name.
    // An error after this point can leave a live intent even if the stage is empty.
    stage.sync()?;
    stage.remove_empty_on_drop = false;
    store.start_deletion(&intent).map_err(io::Error::other)?;

    // An open descriptor pins the checked inode, even if the name is replaced.
    if !stat_at(&directory, name)?.is_some_and(|stat| same_state(&stat, &actual)) {
        stage.clear_intent(store, path)?;
        return Ok(false);
    }
    match renameat2(
        &directory,
        name,
        &stage.private,
        STAGED_ENTRY,
        RenameFlags::RENAME_NOREPLACE,
    ) {
        Ok(()) => {}
        Err(error) => {
            stage.clear_intent(store, path)?;
            return if error == Errno::ENOENT {
                Ok(false)
            } else {
                Err(error.into())
            };
        }
    }
    complete_removal(store, &intent, stage)
}

const STAGED_ENTRY: &str = "entry";
const STAGING_PREFIX: &str = ".dotm-delete-";

fn readable_parent(parent: &File) -> io::Result<File> {
    open_child(
        parent,
        OsStr::new("."),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY,
    )
}

fn directory_identity(stat: &FileStat) -> String {
    format!("{}:{}:{}", stat.st_dev, stat.st_ino, stat.st_uid)
}

pub(super) fn renamed_identity(stat: &FileStat) -> String {
    // Linux changes ctime when renaming. The preceding check includes ctime.
    let mut hash = Sha256::new();
    hash.update(stat.st_dev.to_le_bytes());
    hash.update(stat.st_ino.to_le_bytes());
    hash.update(stat.st_mtime.to_le_bytes());
    hash.update(stat.st_mtime_nsec.to_le_bytes());
    hash.update(stat.st_size.to_le_bytes());
    hash.update(stat.st_mode.to_le_bytes());
    hash.update(stat.st_uid.to_le_bytes());
    hash.update(stat.st_gid.to_le_bytes());
    hash.update(stat.st_nlink.to_le_bytes());
    format!("{:x}", hash.finalize())
}

fn complete_removal(
    store: &mut ApplyStore<'_>,
    intent: &DeletionIntent,
    mut stage: RemovalStage<'_>,
) -> io::Result<bool> {
    let staged = stat_at(&stage.private, OsStr::new(STAGED_ENTRY))?;
    if let Some(staged) = staged {
        if renamed_identity(&staged) != intent.object_identity {
            if intent.committed {
                return Err(conflict(format!(
                    "unexpected object in {}",
                    intent.path.with_file_name(&stage.name).display()
                )));
            }
            // A concurrent replacement at the public name must remain intact.
            let name = intent.path.file_name().expect("validated target path");
            renameat2(
                &stage.private,
                STAGED_ENTRY,
                stage.parent,
                name,
                RenameFlags::RENAME_NOREPLACE,
            )
            .map_err(|error| {
                io::Error::other(format!(
                    "cannot restore the staged entry automatically: {error}; inspect {}",
                    intent
                        .path
                        .with_file_name(&stage.name)
                        .join(STAGED_ENTRY)
                        .display()
                ))
            })?;
        } else {
            if !intent.committed {
                // At this point the confirmed entry has left its final path. Keep
                // it in the staging directory until SQLite commits the event.
                stage.sync()?;
                store
                    .finish_withdrawal(intent.run, &intent.path, intent.kind, true)
                    .map_err(io::Error::other)?;
            }
            unlinkat(&stage.private, STAGED_ENTRY, UnlinkatFlags::NoRemoveDir)?;
        }
    }
    let removed = staged.is_some_and(|stat| renamed_identity(&stat) == intent.object_identity);
    stage.sync()?;
    stage.clear_intent(store, &intent.path)?;
    let parent = stage.parent;
    drop(stage);
    parent.sync_all()?;
    Ok(removed)
}

pub(super) fn recover_withdrawals(store: &mut ApplyStore<'_>) -> io::Result<()> {
    for intent in store.pending_deletions().map_err(io::Error::other)? {
        recover_withdrawal(store, &intent).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot recover withdrawal of {}: {error}",
                    intent.path.display()
                ),
            )
        })?;
    }
    Ok(())
}

fn recover_withdrawal(store: &mut ApplyStore<'_>, intent: &DeletionIntent) -> io::Result<()> {
    let name = OsStr::new(&intent.stage);
    if !withdrawal::valid_path(&intent.path)
        || !intent.stage.starts_with(STAGING_PREFIX)
        || Path::new(name).file_name() != Some(name)
        || name.as_encoded_bytes().contains(&0)
    {
        return Err(conflict("invalid stored withdrawal intent"));
    }
    let Some(parent) = crate::target::open_parent(&intent.path)? else {
        return Err(io::Error::other(
            "withdrawal parent is missing; restore the directory to recover the staged entry",
        ));
    };
    let parent = readable_parent(&parent)?;
    let private = match open_child(
        &parent,
        name,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW,
    ) {
        Ok(private) => private,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::other(format!(
                "cannot locate withdrawal staging directory at {}",
                intent.path.with_file_name(name).display()
            )));
        }
        Err(error) => return Err(error),
    };
    let info = fstat(&private)?;
    if directory_identity(&info) != intent.stage_identity || info.st_mode & 0o077 != 0 {
        return Err(conflict(format!(
            "withdrawal staging directory changed: {}",
            intent.path.with_file_name(name).display()
        )));
    }
    complete_removal(
        store,
        intent,
        RemovalStage {
            parent: &parent,
            name: name.to_owned(),
            private,
            remove_empty_on_drop: false,
        },
    )?;
    Ok(())
}

struct RemovalStage<'a> {
    parent: &'a File,
    name: OsString,
    private: File,
    remove_empty_on_drop: bool,
}

impl<'a> RemovalStage<'a> {
    fn new(parent: &'a File, prefix: &str) -> io::Result<Self> {
        let staged = tempfile::Builder::new()
            .prefix(prefix)
            .disable_cleanup(true)
            .make_in(fd_path(parent), |path| {
                let name = path.file_name().expect("temporary path has a file name");
                mkdirat(parent, name, Mode::S_IRWXU)?;
                open_child(
                    parent,
                    name,
                    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW,
                )
            })?;
        let (private, path) = staged.into_parts();
        let name = path
            .file_name()
            .expect("temporary path has a file name")
            .to_owned();
        let private_mode = fstat(&private)?;
        if private_mode.st_uid != geteuid().as_raw() || private_mode.st_mode & 0o077 != 0 {
            return Err(conflict(
                "withdrawal staging directory changed during creation",
            ));
        }
        Ok(Self {
            parent,
            name,
            private,
            remove_empty_on_drop: true,
        })
    }

    fn sync(&self) -> io::Result<()> {
        self.private.sync_all()?;
        self.parent.sync_all()
    }

    fn clear_intent(&mut self, store: &mut ApplyStore<'_>, path: &Path) -> io::Result<()> {
        store.clear_deletion(path).map_err(io::Error::other)?;
        self.remove_empty_on_drop = true;
        Ok(())
    }
}

impl Drop for RemovalStage<'_> {
    fn drop(&mut self) {
        if self.remove_empty_on_drop
            && let (Ok(private), Ok(Some(current))) =
                (fstat(&self.private), stat_at(self.parent, &self.name))
            && same_inode(&private, &current)
        {
            // An entry that could not be restored must remain for recovery.
            let _ = unlinkat(self.parent, self.name.as_os_str(), UnlinkatFlags::RemoveDir);
        }
    }
}

fn split_path(path: &Path) -> io::Result<(&Path, &OsStr)> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(conflict(
            "destination must be an absolute path without '..'",
        ));
    }
    path.parent()
        .zip(path.file_name())
        .ok_or_else(|| conflict("cannot manage the filesystem root"))
}

fn validate_link(kind: &DesiredKind) -> io::Result<()> {
    if let DesiredKind::Symlink { to } = kind
        && (to.as_os_str().is_empty() || to.as_os_str().as_encoded_bytes().contains(&0))
    {
        return Err(conflict(
            "symbolic link target must be nonempty and free of NUL bytes",
        ));
    }
    Ok(())
}

fn open_root() -> io::Result<File> {
    Ok(open("/", DIRECTORY_FLAGS | OFlag::O_CLOEXEC, Mode::empty())?.into())
}

fn open_child(parent: &File, name: &OsStr, flags: OFlag) -> io::Result<File> {
    Ok(openat(parent, name, flags | OFlag::O_CLOEXEC, Mode::empty())?.into())
}

fn open_directory(parent: &File, name: &OsStr, path: &Path) -> io::Result<File> {
    open_child(parent, name, DIRECTORY_FLAGS).map_err(|err| {
        if err.raw_os_error() == Some(libc::ENOTDIR) || err.raw_os_error() == Some(libc::ELOOP) {
            conflict(format!(
                "{}: ancestor is not a directory or is a symbolic link",
                path.display()
            ))
        } else {
            err
        }
    })
}

fn implicit_directory(desired: &DesiredResource, path: &Path) -> io::Result<Attributes> {
    if path == Path::new(crate::config::SYSTEM_WORKSPACE) {
        return Ok(Attributes {
            mode: Some(0o771),
            uid: Some(0),
            gid: Some(crate::config::system_workspace_group()?.as_raw()),
        });
    }
    if path.starts_with(crate::config::SYSTEM_CURRENT) {
        return Ok(Attributes {
            mode: Some(0o755),
            uid: Some(0),
            gid: Some(0),
        });
    }
    let user = desired
        .user
        .as_ref()
        .filter(|user| path.starts_with(&user.home));
    Ok(Attributes {
        mode: Some(0o755),
        uid: user.map(|user| user.uid),
        gid: user.map(|user| user.gid),
    })
}

fn open_parent(parent: &Path, desired: &DesiredResource) -> io::Result<File> {
    let mut directory = open_root()?;
    let mut path = PathBuf::from("/");
    for part in parent.components() {
        let Component::Normal(name) = part else {
            continue;
        };
        path.push(name);
        directory = match open_directory(&directory, name, &path) {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                replace(
                    &directory,
                    (&path, None, None, false),
                    &DesiredKind::Directory,
                    implicit_directory(desired, &path)?,
                    None,
                    |_, _, _| Ok(None),
                    |_| {},
                )?;
                open_directory(&directory, name, &path)?
            }
            Err(error) => return Err(error),
        };
        crate::config::protect_system_parent(&directory, &path, &desired.path)?;
    }
    Ok(directory)
}

enum CheckedParent {
    Existing(File, Option<Attributes>),
    Pending(Attributes),
}

fn check_parent(
    parent: &Path,
    desired: &DesiredResource,
    declared: &BTreeMap<&Path, &ResourcePlan>,
) -> io::Result<CheckedParent> {
    let mut directory = CheckedParent::Existing(open_root()?, None);
    let mut path = PathBuf::from("/");
    for part in parent.components() {
        let Component::Normal(name) = part else {
            continue;
        };
        path.push(name);
        let planned = declared.get(path.as_path()).copied();
        let planned_directory =
            planned.filter(|plan| plan.desired.kind.kind() == ResourceKind::Directory);
        let attributes = || -> io::Result<Attributes> {
            let attrs = planned_directory.map_or_else(
                || implicit_directory(desired, &path),
                |plan| Ok(replacement_attributes(plan, None)),
            )?;
            check_environment_parent_attrs(desired, &path, attrs)?;
            Ok(attrs)
        };
        directory = match directory {
            CheckedParent::Pending(parent) => {
                virtual_access(parent, 0o7)?;
                let attributes = attributes()?;
                check_ownership(attributes, None)?;
                CheckedParent::Pending(attributes)
            }
            CheckedParent::Existing(dir, future) => {
                if let Some(plan) = planned_directory
                    && plan.existing != Some(ResourceKind::Directory)
                    && plan.existing.is_some()
                {
                    // The earlier resource replaces this entry without following it.
                    CheckedParent::Pending(attributes()?)
                } else {
                    match open_directory(&dir, name, &path) {
                        Ok(child) => {
                            crate::config::protect_system_parent(&child, &path, &desired.path)?;
                            let future = if let Some(plan) = planned_directory {
                                let stat = fstat(&child)?;
                                let attrs = Attributes::requested(&plan.desired);
                                if attrs.changes(&stat) {
                                    let attrs = attrs.with_current(&stat);
                                    check_environment_parent_attrs(desired, &path, attrs)?;
                                    virtual_access(attrs, 0o1)?;
                                    Some(attrs)
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            CheckedParent::Existing(child, future)
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            check_entry_write(&dir, future, None)?;
                            let attributes = attributes()?;
                            check_ownership(attributes, None)?;
                            CheckedParent::Pending(attributes)
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
        };
    }
    Ok(directory)
}

fn check_environment_parent_attrs(
    desired: &DesiredResource,
    path: &Path,
    attrs: Attributes,
) -> io::Result<()> {
    if crate::config::system_environment_path(&desired.path) {
        crate::config::check_environment_parent(
            path,
            attrs.uid.unwrap_or_else(|| nix::unistd::geteuid().as_raw()),
            attrs.mode.unwrap_or(0o755),
        )?;
    }
    Ok(())
}

fn current_kind(stat: &FileStat) -> ResourceKind {
    match SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT {
        SFlag::S_IFREG => ResourceKind::File,
        SFlag::S_IFDIR => ResourceKind::Directory,
        SFlag::S_IFLNK => ResourceKind::Symlink,
        _ => ResourceKind::Other,
    }
}

fn stat_at(parent: &File, name: &OsStr) -> io::Result<Option<FileStat>> {
    match fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::ENOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn open_regular(directory: &File, name: &OsStr, stat: &FileStat) -> io::Result<File> {
    let inode = open_child(directory, name, OBJECT_FLAGS)?;
    let actual = fstat(&inode)?;
    if current_kind(&actual) != ResourceKind::File || !same_state(&actual, stat) {
        return Err(conflict("regular file changed during apply"));
    }
    // Opening the pinned regular inode cannot accidentally open a newly substituted device.
    File::open(fd_path(&inode))
}

pub(super) fn require_missing_paru_config(resource: &ResourcePlan) -> io::Result<()> {
    let path = &resource.desired.path;
    let (parent, name) = split_path(path)?;
    let directory = open_parent(parent, &resource.desired)?;
    check_preflight_object(
        &directory,
        name,
        stat_at(&directory, name)?.as_ref(),
        &PreflightObject::Missing,
    )
}

pub(super) fn observe_package_paru_config(
    resource: &mut ResourcePlan,
) -> io::Result<Option<fs::Metadata>> {
    let path = &resource.desired.path;
    let (parent, name) = split_path(path)?;
    let directory = open_parent(parent, &resource.desired)?;
    let Some(stat) = stat_at(&directory, name)? else {
        // A future package version need not ship a default file.
        return Ok(None);
    };
    let unexpected = || {
        conflict(
            "paru installation left an unexpected configuration file; rerun dotm plan before applying",
        )
    };
    if current_kind(&stat) != ResourceKind::File || stat.st_nlink != 1 {
        return Err(unexpected());
    }
    let file = open_regular(&directory, name, &stat)?;
    let metadata = file.metadata()?;
    if !crate::target::packages::verify_default_config("paru", path, &file)
        .map_err(|_| unexpected())?
        || !stat_at(&directory, name)?.is_some_and(|actual| same_state(&actual, &stat))
    {
        return Err(unexpected());
    }
    resource.preflight_object = if resource.desired.sources.contains_key("package_config") {
        Some(PreflightObject::PackageFile {
            fingerprint: withdrawal::metadata_fingerprint(&metadata),
            force_backup: true,
        })
    } else {
        let digest = crate::target::sync::digest_reader(file)?;
        Some(PreflightObject::File(crate::target::sync::ContentDigest(
            digest,
        )))
    };
    Ok(Some(metadata))
}

pub(super) fn check_package_config_snapshot(resource: &ResourcePlan) -> io::Result<()> {
    let path = &resource.desired.path;
    let expected = resource
        .preflight_object
        .as_ref()
        .expect("package configuration is observed");
    let Some(directory) = crate::target::open_parent(path)? else {
        return if matches!(expected, PreflightObject::Missing) {
            Ok(())
        } else {
            Err(conflict(
                "package configuration parent disappeared; rerun dotm plan",
            ))
        };
    };
    let (_, name) = split_path(path)?;
    check_preflight_object(
        &directory,
        name,
        stat_at(&directory, name)?.as_ref(),
        expected,
    )
}

pub(super) fn observe_new_package_config(
    path: &Path,
    installed_package: Option<&str>,
) -> io::Result<PreflightObject> {
    let Some(directory) = crate::target::open_parent(path)? else {
        return Ok(PreflightObject::Missing);
    };
    let (_, name) = split_path(path)?;
    let Some(stat) = stat_at(&directory, name)? else {
        return Ok(PreflightObject::Missing);
    };
    let unexpected = || {
        conflict(
            "could not verify the package-created configuration; the current entry was preserved. Run dotm plan again before retrying",
        )
    };
    let package = installed_package.ok_or_else(unexpected)?;
    if current_kind(&stat) != ResourceKind::File || stat.st_nlink != 1 {
        return Err(unexpected());
    }
    let file = open_regular(&directory, name, &stat)?;
    let authoritative = crate::target::packages::verify_default_config(package, path, &file)
        .map_err(|_| unexpected())?;
    let metadata = file.metadata()?;
    if !authoritative
        || !stat_at(&directory, name)?.is_some_and(|actual| same_state(&actual, &stat))
    {
        return Err(unexpected());
    }
    Ok(PreflightObject::PackageFile {
        fingerprint: withdrawal::metadata_fingerprint(&metadata),
        force_backup: true,
    })
}

fn check_preflight_object(
    directory: &File,
    name: &OsStr,
    current: Option<&FileStat>,
    preflight: &PreflightObject,
) -> io::Result<()> {
    let matches = match (current, preflight) {
        (None, PreflightObject::Missing) => true,
        (Some(stat), PreflightObject::File(expected))
            if current_kind(stat) == ResourceKind::File =>
        {
            let file = open_regular(directory, name, stat)?;
            let digest = crate::target::sync::digest_reader(file)?;
            stat_at(directory, name)?.is_some_and(|actual| same_state(&actual, stat))
                && *digest == *expected.0
        }
        (Some(stat), PreflightObject::PackageFile { fingerprint, .. })
            if current_kind(stat) == ResourceKind::File =>
        {
            let file = open_child(directory, name, OBJECT_FLAGS)?;
            ensure_current(&file, stat)?;
            withdrawal::metadata_fingerprint(&file.metadata()?) == *fingerprint
        }
        (Some(stat), PreflightObject::Other { kind, fingerprint })
            if current_kind(stat) == *kind =>
        {
            let file = open_child(directory, name, OBJECT_FLAGS)?;
            ensure_current(&file, stat)?;
            withdrawal::metadata_fingerprint(&file.metadata()?) == *fingerprint
        }
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(conflict(
            "managed file changed after preflight; rerun dotm plan before applying",
        ))
    }
}

fn needs_replacement(
    resource: &ResourcePlan,
    directory: &File,
    name: &OsStr,
    stat: &FileStat,
) -> io::Result<bool> {
    let kind = current_kind(stat);
    let desired = &resource.desired.kind;
    if kind == ResourceKind::Other {
        return Err(conflict("refusing to replace a special filesystem object"));
    }
    let replace = match (desired, kind) {
        (desired, ResourceKind::File) if desired.file_contents().is_some() => {
            let file = open_regular(directory, name, stat)?;
            let same =
                crate::target::sensitive::matches_bytes(&file, desired.file_contents().unwrap())?;
            ensure_current(&file, stat)?;
            !same
        }
        (DesiredKind::File { content: None }, ResourceKind::File) => false,
        (DesiredKind::File { content: None }, _) => {
            return Err(conflict("creating or replacing a file requires content"));
        }
        (DesiredKind::Directory, ResourceKind::Directory) => false,
        (DesiredKind::Symlink { to }, ResourceKind::Symlink) => {
            readlinkat(directory, name)? != to.as_os_str()
        }
        _ => true,
    };
    if replace && needs_backup(resource, stat) {
        if resource.backup_path.is_none() {
            return Err(conflict(
                "an unplanned ordinary file would require a backup. The file was preserved. A package may have installed it. Run dotm plan again to review the backup before retrying apply",
            ));
        }
        if desired.kind() != ResourceKind::File {
            drop(open_regular(directory, name, stat)?);
        }
    }
    if replace && kind == ResourceKind::Directory {
        let file = open_child(directory, name, DIRECTORY_FLAGS)?;
        ensure_current(&file, stat)?;
        if fs::read_dir(fd_path(&file))?.next().transpose()?.is_some() {
            return Err(conflict("refusing to replace a nonempty directory"));
        }
    }
    Ok(replace)
}

fn needs_backup(resource: &ResourcePlan, stat: &FileStat) -> bool {
    current_kind(stat) == ResourceKind::File && resource.managed.is_none()
}

fn backup_attributes(original: &FileStat) -> Attributes {
    // Keep access with the original owner. Group bits on the backup could enable
    // access granted by a default ACL that the original file did not inherit.
    Attributes {
        mode: Some(original.st_mode & 0o600),
        uid: Some(original.st_uid),
        gid: None,
    }
}

struct SavedBackup<'a> {
    path: PathBuf,
    directory: &'a File,
    // Pin the inode until replacement has finished.
    _file: File,
    state: FileStat,
}

impl SavedBackup<'_> {
    fn verify(&self) -> io::Result<()> {
        let name = self.path.file_name().expect("backup has a file name");
        if !stat_at(self.directory, name)?.is_some_and(|stat| same_state(&stat, &self.state)) {
            return Err(conflict(format!(
                "backup {} changed before replacement",
                self.path.display()
            )));
        }
        Ok(())
    }
}

fn save_backup<'a>(
    directory: &'a File,
    synced_directory: &File,
    name: &OsStr,
    original: &FileStat,
    candidates: impl Iterator<Item = PathBuf>,
    backup_key: Option<age::Encryptor>,
) -> io::Result<SavedBackup<'a>> {
    let mut source = open_regular(directory, name, original)?;
    for candidate in candidates {
        let name = candidate
            .file_name()
            .expect("backup candidate has a file name");
        let error_at = |error: io::Error| {
            io::Error::new(
                error.kind(),
                format!("cannot save backup {}: {error}", candidate.display()),
            )
        };
        let mut file = match create_exclusive_file(directory, name, Mode::empty()) {
            Ok(file) => file,
            Err(Errno::EEXIST) => continue,
            Err(error) => return Err(error_at(error.into())),
        };
        // A failed attempt can leave an occupied name. Unlinking a name in a
        // writable directory could remove another writer's replacement entry.
        let state = (|| {
            match backup_key {
                Some(encryptor) => encrypt_into(&mut source, &mut file, encryptor)?,
                None => {
                    io::copy(&mut source, &mut file)?;
                }
            }
            ensure_current(&source, original)?;
            set_attributes(&file, backup_attributes(original))?;
            let ready = fstat(&file)?;
            file.sync_all()?;
            synced_directory.sync_all()?;
            Ok(ready)
        })()
        .map_err(error_at)?;
        let saved = SavedBackup {
            path: candidate,
            directory,
            _file: file,
            state,
        };
        saved.verify()?;
        return Ok(saved);
    }
    unreachable!()
}

fn replacement_attributes(resource: &ResourcePlan, old: Option<&FileStat>) -> Attributes {
    let desired = &resource.desired;
    if resource.boot_mount.is_some() {
        // VFAT derives permissions and ownership from the ESP mount options.
        return Attributes::requested(desired);
    }
    let kind = desired.kind.kind();
    let preserve = old.filter(|old| current_kind(old) == kind);
    let mut requested = Attributes::requested(desired);
    if old.is_none_or(|stat| current_kind(stat) != kind) {
        requested.gid = desired.new_entry_gid();
    }
    Attributes::new(kind, requested, preserve)
}

fn check_entry_write(
    directory: &File,
    planned: Option<Attributes>,
    current: Option<&FileStat>,
) -> io::Result<()> {
    check_writable_filesystem(directory)?;
    let effective = geteuid();
    if !effective.is_root()
        && let Some(current) = current
    {
        let parent = fstat(directory)?;
        let mode = planned
            .and_then(|attrs| attrs.mode)
            .unwrap_or(parent.st_mode);
        let owner = planned.and_then(|attrs| attrs.uid).unwrap_or(parent.st_uid);
        if mode & 0o1000 != 0 && effective.as_raw() != owner && effective.as_raw() != current.st_uid
        {
            return Err(permission(
                "only the file or directory owner can replace this sticky-directory entry",
            ));
        }
    }
    if let Some(planned) = planned {
        virtual_access(planned, 0o7)?;
    }
    // Opening the containing directory for fsync requires read and search access in addition to writes.
    let access = faccessat(
        directory,
        ".",
        AccessFlags::R_OK | AccessFlags::W_OK | AccessFlags::X_OK,
        AtFlags::AT_EACCESS,
    );
    if access == Err(Errno::EACCES)
        && !effective.is_root()
        && planned.is_some_and(|attrs| attrs.uid == Some(effective.as_raw()))
    {
        let parent = fstat(directory)?;
        // POSIX ACLs use the owner mode bits for the owning user. Earlier chmod will
        // grant the access already validated above.
        if parent.st_uid == effective.as_raw() && parent.st_mode & 0o700 != 0o700 {
            return Ok(());
        }
    }
    access.map_err(Into::into)
}

fn check_attribute_target(
    desired: &DesiredResource,
    directory: &File,
    target: &File,
    attrs: Attributes,
    stat: &FileStat,
) -> io::Result<()> {
    if geteuid().is_root() && current_kind(stat) == ResourceKind::File && stat.st_nlink > 1 {
        let parent = fstat(directory)?;
        if desired.user.as_ref().is_some_and(|user| user.uid != 0)
            || parent.st_uid != 0
            || parent.st_mode & 0o022 != 0
        {
            return Err(conflict(
                "refusing to change attributes of a multiply linked user file",
            ));
        }
    }
    check_writable_filesystem(target)?;
    check_ownership(attrs, Some(stat))
}

fn check_writable_filesystem(target: &File) -> io::Result<()> {
    if fstatvfs(target)?.flags().contains(FsFlags::ST_RDONLY) {
        return Err(io::Error::new(
            io::ErrorKind::ReadOnlyFilesystem,
            "target filesystem is read-only",
        ));
    }
    Ok(())
}

fn check_ownership(attrs: Attributes, stat: Option<&FileStat>) -> io::Result<()> {
    let uid = geteuid();
    if uid.is_root() {
        return Ok(());
    }
    if stat.is_some_and(|stat| stat.st_uid != uid.as_raw())
        || attrs.uid.is_some_and(|wanted| wanted != uid.as_raw())
    {
        return Err(permission(
            "target owner change or attributes require administrator privileges",
        ));
    }
    if let Some(gid) = attrs.gid
        && stat.is_none_or(|stat| stat.st_gid != gid)
        && !in_group(gid)?
    {
        return Err(permission(
            "target group change requires administrator privileges",
        ));
    }
    Ok(())
}

fn in_group(gid: u32) -> io::Result<bool> {
    let gid = Gid::from_raw(gid);
    Ok(getegid() == gid || getgroups()?.contains(&gid))
}

fn virtual_access(attrs: Attributes, mask: u32) -> io::Result<()> {
    let uid = geteuid();
    if uid.is_root() {
        return Ok(());
    }
    let mode = attrs.mode.unwrap_or(0o755);
    let shift = if attrs.uid.unwrap_or(uid.as_raw()) == uid.as_raw() {
        6
    } else if in_group(attrs.gid.unwrap_or_else(|| getegid().as_raw()))? {
        3
    } else {
        0
    };
    if (mode >> shift) & mask != mask {
        return Err(permission(
            "planned directory permissions prevent access to a descendant",
        ));
    }
    Ok(())
}

fn fd_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn same_inode(left: &FileStat, right: &FileStat) -> bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino
}

fn same_state(left: &FileStat, right: &FileStat) -> bool {
    same_inode(left, right)
        && left.st_ctime == right.st_ctime
        && left.st_ctime_nsec == right.st_ctime_nsec
}

fn ensure_current(file: &File, expected: &FileStat) -> io::Result<()> {
    if !same_state(&fstat(file)?, expected) {
        return Err(conflict("target changed during apply"));
    }
    Ok(())
}

/// Publish a private directory at a missing path on the already verified mount.
pub(crate) fn create_disk_directory(
    parent: &File,
    name: &OsStr,
    verify: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<File> {
    let mut staged = Staged::prepare(parent, &DesiredKind::Directory)?;
    let stat = fstat(&staged.file)?;
    if stat.st_mode & 0o077 != 0 {
        return Err(conflict("temporary directory is not private"));
    }
    verify(&staged.file)?;
    set_directory_attributes(&staged.file, Some(0o755), Some(0), Some(0))?;
    let synced_parent = readable_parent(parent)?;
    synced_parent.sync_all()?;
    staged.publish(name, None, None)?;
    synced_parent.sync_all()?;
    staged.file.try_clone()
}

pub(crate) fn set_directory_attributes(
    file: &File,
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
) -> io::Result<()> {
    set_attributes(file, Attributes { mode, uid, gid })
}

fn set_attributes(file: &File, attrs: Attributes) -> io::Result<()> {
    let stat = fstat(file)?;
    let owner = attrs
        .uid
        .filter(|uid| *uid != stat.st_uid)
        .map(Uid::from_raw);
    let group = attrs
        .gid
        .filter(|gid| *gid != stat.st_gid)
        .map(Gid::from_raw);
    if owner.is_some() || group.is_some() {
        fchownat(
            file,
            "",
            owner,
            group,
            AtFlags::AT_EMPTY_PATH | AtFlags::AT_SYMLINK_NOFOLLOW,
        )?;
    }
    let mode = attrs.mode.unwrap_or(stat.st_mode & 0o7777);
    if current_kind(&stat) != ResourceKind::Symlink && mode != fstat(file)?.st_mode & 0o7777 {
        // SAFETY: the file descriptor is held by `file` and the path is a valid empty C string.
        // AT_EMPTY_PATH applies chmod to the pinned inode, including an O_PATH descriptor.
        let result = unsafe {
            libc::syscall(
                libc::SYS_fchmodat2,
                file.as_raw_fd(),
                c"".as_ptr(),
                mode,
                libc::AT_EMPTY_PATH,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        if mode != fstat(file)?.st_mode & 0o7777 {
            return Err(permission("could not set all requested permission bits"));
        }
    }
    Ok(())
}

fn replace<'a>(
    directory: &'a File,
    (target_path, user, validate, installing): (
        &Path,
        Option<&TargetUser>,
        Option<&[String]>,
        bool,
    ),
    kind: &DesiredKind,
    attrs: Attributes,
    current: Option<&FileStat>,
    prepare_publish: impl FnOnce(&File, &File, &OsStr) -> io::Result<Option<SavedBackup<'a>>>,
    report_backup: impl FnOnce(PathBuf),
) -> io::Result<()> {
    let name = target_path
        .file_name()
        .expect("target path has a file name");
    if let DesiredKind::File { content: None } = kind {
        return Err(conflict("creating or replacing a file requires content"));
    }
    let synced_directory = open_child(
        directory,
        OsStr::new("."),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY,
    )?;
    let mut staged = Staged::prepare(directory, kind)?;
    if let Some(bytes) = kind.file_contents() {
        staged.file.write_all(bytes)?;
    }
    set_attributes(&staged.file, attrs)?;
    if kind.kind() == ResourceKind::File {
        staged.file.sync_all()?;
    }
    if let Some(command) = validate {
        let before = fstat(&staged.file)?;
        let staged_path = target_path.with_file_name(&staged.name);
        actions::run_validation(
            command,
            &staged_path,
            Some(directory),
            kind.kind(),
            user,
            matches!(kind, DesiredKind::Sensitive(_)),
            installing,
        )?;
        if !same_state(&fstat(&staged.file)?, &before) {
            return Err(conflict("temporary object changed during validation"));
        }
    }
    synced_directory.sync_all()?;
    let backup = prepare_publish(&synced_directory, &staged.file, &staged.name)?;
    let result = staged.publish(name, current, backup.as_ref());
    if let Some(backup) = backup
        && (result.is_ok() || backup.verify().is_ok())
    {
        report_backup(backup.path);
    }
    result?;
    synced_directory.sync_all()
}

struct Staged<'a> {
    directory: &'a File,
    name: OsString,
    file: File,
    active: bool,
}

impl<'a> Staged<'a> {
    fn prepare(directory: &'a File, kind: &DesiredKind) -> io::Result<Self> {
        let temporary = tempfile::Builder::new()
            .prefix(".dotm-")
            .disable_cleanup(true)
            .make_in(fd_path(directory), |path| {
                let name = path
                    .file_name()
                    .ok_or_else(|| io::Error::other("temporary file has no name"))?;
                Ok(match kind {
                    DesiredKind::File { .. } | DesiredKind::Sensitive(_) => {
                        create_exclusive_file(directory, name, Mode::S_IRUSR | Mode::S_IWUSR)?
                    }
                    DesiredKind::Directory => {
                        mkdirat(directory, name, Mode::S_IRWXU)?;
                        open_child(directory, name, DIRECTORY_FLAGS)?
                    }
                    DesiredKind::Symlink { to } => {
                        symlinkat(to, directory, name)?;
                        open_child(directory, name, OBJECT_FLAGS)?
                    }
                })
            })?;
        let (file, path) = temporary.into_parts();
        let name = path
            .file_name()
            .expect("temporary file has a name")
            .to_owned();
        let stat = fstat(&file)?;
        if current_kind(&stat) != kind.kind() || stat.st_uid != geteuid().as_raw() {
            return Err(conflict("temporary object changed after creation"));
        }
        Ok(Self {
            directory,
            name,
            file,
            active: true,
        })
    }

    fn publish(
        &mut self,
        target: &OsStr,
        current: Option<&FileStat>,
        backup: Option<&SavedBackup<'_>>,
    ) -> io::Result<()> {
        let staged = fstat(&self.file)?;
        if !stat_at(self.directory, self.name.as_os_str())?
            .is_some_and(|stat| same_state(&stat, &staged))
        {
            return Err(conflict("temporary object was moved during apply"));
        }
        if let Some(current) = current {
            if !stat_at(self.directory, target)?.is_some_and(|stat| same_state(&stat, current)) {
                return Err(conflict("target changed during apply"));
            }
            if let Some(backup) = backup {
                backup.verify()?;
            }
            self.exchange(target, current, &staged, backup)?;
        } else {
            renameat2(
                self.directory,
                self.name.as_os_str(),
                self.directory,
                target,
                RenameFlags::RENAME_NOREPLACE,
            )?;
            if !stat_at(self.directory, target)?.is_some_and(|stat| same_inode(&stat, &staged)) {
                return Err(conflict(
                    "target changed while publishing the temporary object",
                ));
            }
        }
        self.active = false;
        Ok(())
    }

    fn exchange(
        &mut self,
        target: &OsStr,
        current: &FileStat,
        staged: &FileStat,
        backup: Option<&SavedBackup<'_>>,
    ) -> io::Result<()> {
        let temporary = self.name.as_os_str();
        let swap = || {
            renameat2(
                self.directory,
                temporary,
                self.directory,
                target,
                RenameFlags::RENAME_EXCHANGE,
            )
        };
        swap()?;
        let published = stat_at(self.directory, target)?;
        let previous = stat_at(self.directory, temporary)?;
        if !published.is_some_and(|stat| same_inode(&stat, staged))
            || !previous.is_some_and(|stat| same_inode(&stat, current))
        {
            // If either entry was displaced, leave any concurrently created object intact.
            if published.is_some_and(|stat| same_inode(&stat, staged)) && previous.is_some() {
                swap()?;
            }
            return Err(conflict(format!(
                "target changed during replacement (inspect temporary entry {:?})",
                temporary
            )));
        }
        {
            // The exchange updates ctime. Check the fields it leaves intact before
            // removing the original entry, and keep the recovery copy in place.
            let original = previous.expect("the exchange preserved the original inode");
            let result = if original.st_mtime != current.st_mtime
                || original.st_mtime_nsec != current.st_mtime_nsec
                || original.st_size != current.st_size
                || original.st_mode != current.st_mode
                || original.st_uid != current.st_uid
                || original.st_gid != current.st_gid
            {
                Err(conflict("original changed during replacement"))
            } else {
                backup.map_or(Ok(()), SavedBackup::verify)
            };
            if let Err(error) = result {
                if stat_at(self.directory, target)?.is_some_and(|stat| same_inode(&stat, staged))
                    && stat_at(self.directory, temporary)?
                        .is_some_and(|stat| same_inode(&stat, current))
                {
                    swap()?;
                }
                return Err(error);
            }
        }
        let flags = if current_kind(current) == ResourceKind::Directory {
            UnlinkatFlags::RemoveDir
        } else {
            UnlinkatFlags::NoRemoveDir
        };
        // rmdir refuses a directory that acquired children even if the preflight saw it empty.
        if let Err(error) = unlinkat(self.directory, temporary, flags) {
            if stat_at(self.directory, target)?.is_some_and(|stat| same_inode(&stat, staged)) {
                swap()?;
            }
            return Err(error.into());
        }
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if self.active
            && let (Ok(ours), Ok(Some(found))) = (
                fstat(&self.file),
                stat_at(self.directory, self.name.as_os_str()),
            )
            && same_inode(&ours, &found)
        {
            let flags = if current_kind(&ours) == ResourceKind::Directory {
                UnlinkatFlags::RemoveDir
            } else {
                UnlinkatFlags::NoRemoveDir
            };
            let _ = unlinkat(self.directory, self.name.as_os_str(), flags);
        }
    }
}

fn conflict(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn permission(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn create_exclusive_file(directory: &File, name: &OsStr, mode: Mode) -> nix::Result<File> {
    Ok(openat(
        directory,
        name,
        OFlag::O_NOFOLLOW | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC | OFlag::O_RDWR,
        mode,
    )?
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{Change, DesiredResource};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn execute(resource: &ResourcePlan) -> io::Result<()> {
        super::execute(
            resource,
            &BTreeSet::new(),
            None,
            None,
            false,
            |_| {},
            (|_| Ok(()), |_, _| Ok(())),
        )
    }

    fn file(path: PathBuf, existing: Option<ResourceKind>) -> ResourcePlan {
        ResourcePlan {
            desired: DesiredResource {
                path,
                kind: DesiredKind::File {
                    content: Some(b"desired".to_vec()),
                },
                user: None,
                mode: Some(0o640),
                uid: None,
                gid: None,
                validate: None,
                hidden_backup: false,
                sources: BTreeMap::new(),
            },
            existing,
            managed: None,
            change: Change::Add,
            diff: Vec::new(),
            preserve_original: false,
            backup_path: None,
            backup_recipient: None,
            overwrites_local_changes: false,
            preflight_object: None,
            boot_mount: None,
        }
    }

    #[test]
    fn a_rejected_stage_never_creates_a_backup_or_changes_the_target() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        fs::write(&path, b"original").unwrap();
        let mut resource = file(path.clone(), Some(ResourceKind::File));
        resource.backup_path = Some(path.with_extension("bak"));
        let result = super::execute(
            &resource,
            &BTreeSet::new(),
            None,
            None,
            false,
            |_| panic!("rejected staging must not report a backup"),
            (
                |_| Err(conflict("staged validator rejected the file")),
                |_, _| panic!("rejected staging must not journal a publication"),
            ),
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("staged validator"), "{error}");
        assert_eq!(fs::read(path).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn identical_file_gets_attributes_without_changing_inode_or_mtime() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        fs::write(&path, b"desired").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let before = fs::metadata(&path).unwrap();
        let resource = file(path.clone(), Some(ResourceKind::File));
        preflight(std::slice::from_ref(&resource)).unwrap();
        execute(&resource).unwrap();
        let after = fs::metadata(path).unwrap();
        assert_eq!(after.ino(), before.ino());
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        assert_eq!(after.mode() & 0o777, 0o640);
    }

    #[test]
    fn prospective_target_under_a_symlink_is_rejected_before_and_during_writing() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), root.path().join("jump")).unwrap();
        let resource = file(root.path().join("jump/config"), None);
        assert_eq!(preflight(std::slice::from_ref(&resource)).unwrap_err().0, 4);
        assert!(execute(&resource).is_err());
        assert!(!outside.path().join("config").exists());
    }

    #[test]
    fn planned_directory_replaces_a_link_before_creating_a_descendant() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = root.path().join("config-dir");
        symlink(outside.path(), &parent).unwrap();
        let mut directory = file(parent.clone(), Some(ResourceKind::Symlink));
        directory.desired.kind = DesiredKind::Directory;
        directory.desired.mode = Some(0o755);
        let resources = [directory, file(parent.join("config"), None)];
        preflight(&resources).unwrap();
        for resource in &resources {
            execute(resource).unwrap();
        }
        assert_eq!(fs::read(parent.join("config")).unwrap(), b"desired");
        assert!(!outside.path().join("config").exists());
    }

    #[test]
    fn preflight_checks_the_planned_permissions_of_an_existing_parent() {
        if geteuid().is_root() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("config-dir");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        let mut directory = file(parent.clone(), Some(ResourceKind::Directory));
        directory.desired.kind = DesiredKind::Directory;
        directory.desired.mode = Some(0o555);
        let resources = [directory, file(parent.join("config"), None)];
        assert_eq!(preflight(&resources).unwrap_err().0, 3);
        assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o755);
        assert!(!parent.join("config").exists());
    }

    #[test]
    fn owner_can_make_an_existing_parent_writable_before_adding_a_file() {
        // Root can write the fixture before chmod and cannot reproduce this failure.
        if geteuid().is_root() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("config-dir");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o500)).unwrap();
        let mut directory = file(parent.clone(), Some(ResourceKind::Directory));
        directory.desired.kind = DesiredKind::Directory;
        directory.desired.mode = Some(0o700);
        let resources = [directory, file(parent.join("config"), None)];
        preflight(&resources).unwrap();
        assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o500);
        for resource in &resources {
            execute(resource).unwrap();
        }
        assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read(parent.join("config")).unwrap(), b"desired");
    }

    #[test]
    fn refuses_new_unmanaged_file_between_preflight_and_execution() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        let resource = file(path.clone(), None);
        preflight(std::slice::from_ref(&resource)).unwrap();
        fs::write(&path, b"intervening bytes").unwrap();
        assert!(execute(&resource).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"intervening bytes");
    }

    #[test]
    fn displaced_backup_prevents_replacing_the_original() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        let moved = root.path().join("moved-backup");
        fs::write(&path, b"original").unwrap();
        let plan = file(path.clone(), Some(ResourceKind::File));
        let directory = open_parent(root.path(), &plan.desired).unwrap();
        let name = path.file_name().unwrap();
        let original = stat_at(&directory, name).unwrap().unwrap();
        let mut reported = None;
        let result = replace(
            &directory,
            (&path, None, None, false),
            &plan.desired.kind,
            replacement_attributes(&plan, Some(&original)),
            Some(&original),
            |synced_directory, _, _| {
                let backup = save_backup(
                    &directory,
                    synced_directory,
                    name,
                    &original,
                    backup_candidates(&path, &BTreeSet::new(), plan.desired.hidden_backup),
                    None,
                )?;
                fs::rename(&backup.path, &moved)?;
                Ok(Some(backup))
            },
            |actual| reported = Some(actual),
        );
        assert!(result.is_err());
        assert!(reported.is_none());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::metadata(&path).unwrap().ino(), original.st_ino);
        assert_eq!(fs::read(moved).unwrap(), b"original");
    }

    #[test]
    fn empty_directory_can_be_replaced_and_nonempty_directory_is_preserved() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config");
        fs::create_dir(&path).unwrap();
        let resource = file(path.clone(), Some(ResourceKind::Directory));
        preflight(std::slice::from_ref(&resource)).unwrap();
        fs::write(path.join("keep"), b"original").unwrap();
        assert!(execute(&resource).is_err());
        assert_eq!(fs::read(path.join("keep")).unwrap(), b"original");
        fs::remove_file(path.join("keep")).unwrap();
        execute(&resource).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"desired");
    }
}
