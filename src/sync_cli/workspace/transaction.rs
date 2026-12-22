use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, RenameFlags, openat, renameat2};
use nix::sys::stat::{Mode, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};

const OBJECT: OFlag = OFlag::O_PATH
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);
const DIRECTORY: OFlag = OFlag::O_DIRECTORY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

#[derive(PartialEq, Eq)]
pub(super) enum Expected {
    Missing,
    File(String),
}

#[derive(PartialEq, Eq)]
pub(super) struct Change {
    pub expected: Expected,
    pub replacement: Option<Vec<u8>>,
    pub mode: Option<u32>,
}

pub(super) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn safe_relative(path: &Path) -> bool {
    !path.starts_with(dotm::config::WORKSPACE_CURRENT)
        && path.to_str().is_some_and(|path| {
            path.split('/')
                .all(|part| !matches!(part, "" | "." | ".." | ".git") && !part.contains('\0'))
        })
}

pub(super) fn inspect(root: &File, path: &Path) -> io::Result<Expected> {
    match open_parent(root, path)? {
        Some(parent) => state(&parent, name(path)).map(|state| match state {
            Some(state) => Expected::File(state.digest),
            None => Expected::Missing,
        }),
        None => Ok(Expected::Missing),
    }
}

pub(super) fn has_children_after_removals(
    root: &File,
    path: &Path,
    changes: &BTreeMap<PathBuf, Change>,
) -> io::Result<bool> {
    let Some(dir) = open_directory(root, path)? else {
        return Err(changed(path));
    };
    for entry in fs::read_dir(fd_path(&dir))? {
        let child = path.join(entry?.file_name());
        if changes
            .get(&child)
            .is_none_or(|change| change.replacement.is_some())
        {
            return Ok(true);
        }
    }
    Ok(changes
        .iter()
        .any(|(child, change)| child.starts_with(path) && change.replacement.is_some()))
}

pub(super) fn commit(
    root: &File,
    changes: BTreeMap<PathBuf, Change>,
    check: impl FnOnce() -> io::Result<()>,
    finish: impl FnOnce() -> Result<(), (bool, io::Error)>,
) -> io::Result<()> {
    if changes.is_empty() {
        check()?;
        return finish().map_err(|(_, error)| error);
    }
    let staging = tempfile::Builder::new()
        .prefix(".dotm-pull-")
        .tempdir_in(fd_path(root))?;
    let stage = File::open(staging.path())?;
    let mut prepared = Vec::with_capacity(changes.len());
    for (index, (path, change)) in changes.into_iter().enumerate() {
        if !safe_relative(&path) {
            return Err(io::Error::other(format!("invalid workspace path {path:?}")));
        }
        let old = open_parent(root, &path)?
            .map(|parent| state(&parent, name(&path)))
            .transpose()?
            .flatten();
        let matches = match (&change.expected, &old) {
            (Expected::File(expected), Some(old)) => expected == &old.digest,
            (Expected::Missing, None) => true,
            _ => false,
        };
        if !matches || (old.is_none() && change.replacement.is_none()) {
            return Err(changed(&path));
        }
        let temporary = index.to_string();
        let new = if let Some(bytes) = change.replacement {
            let mut file = File::create_new(staging.path().join(&temporary))?;
            file.write_all(&bytes)?;
            let mode = change
                .mode
                .or_else(|| old.as_ref().map(|old| old.mode))
                .unwrap_or(0o644);
            file.set_permissions(Permissions::from_mode(mode))?;
            file.sync_all()?;
            Some(FileState::new(file.metadata()?, digest(&bytes)))
        } else {
            None
        };
        prepared.push(Prepared {
            path,
            temporary,
            old,
            new,
        });
    }
    stage.sync_all()?;
    check()?;
    let mut applied = Vec::new();
    let mut created = Vec::new();
    let result = (|| {
        for item in prepared {
            let parent = ensure_parent(root, &item.path, &stage, &mut created)?;
            if state(&parent, name(&item.path))? != item.old {
                return Err(changed(&item.path));
            }
            item.publish(&parent, &stage)?;
            applied.push((item, parent));
            let (item, parent) = applied.last().expect("just published");
            item.verify(root, parent, &stage)?;
            parent.sync_all()?;
        }
        for (item, parent) in &applied {
            item.verify(root, parent, &stage)?;
        }
        stage.sync_all()
    })();
    let result = result
        .map_err(|error| (false, error))
        .and_then(|()| finish());
    if let Err((committed, error)) = result {
        if committed {
            return Err(error);
        }
        let mut failures = Vec::new();
        for (item, parent) in applied.into_iter().rev() {
            if let Err(error) = item.undo(&parent, &stage) {
                failures.push(format!(
                    "{} ({:?}) reported {error}",
                    item.path.display(),
                    item.temporary
                ));
            }
        }
        for directory in created.into_iter().rev() {
            if let Err(error) = directory.undo() {
                failures.push(error.to_string());
            }
        }
        if failures.is_empty() {
            return Err(error);
        }
        let backup = staging.keep();
        return Err(io::Error::other(format!(
            "{error}. Workspace rollback could not finish. {}. Recovery files are in {:?}",
            failures.join(", "),
            root_path(root)?.join(name(&backup))
        )));
    }
    Ok(())
}

struct Prepared {
    path: PathBuf,
    temporary: String,
    old: Option<FileState>,
    new: Option<FileState>,
}

impl Prepared {
    fn publish(&self, parent: &File, stage: &File) -> io::Result<()> {
        let target = name(&self.path);
        if self.new.is_none() {
            renameat2(
                parent,
                target,
                stage,
                self.temporary.as_str(),
                RenameFlags::RENAME_NOREPLACE,
            )?;
        } else {
            let flags = if self.old.is_some() {
                RenameFlags::RENAME_EXCHANGE
            } else {
                RenameFlags::RENAME_NOREPLACE
            };
            renameat2(stage, self.temporary.as_str(), parent, target, flags)?;
        }
        Ok(())
    }

    fn verify(&self, root: &File, parent: &File, stage: &File) -> io::Result<()> {
        let current_parent = open_parent(root, &self.path)?.ok_or_else(|| changed(&self.path))?;
        let current = state(parent, name(&self.path))?;
        let old = state(stage, OsStr::new(&self.temporary))?;
        if !same_inode(&parent.metadata()?, &current_parent.metadata()?)
            || current != self.new
            || old != self.old
        {
            return Err(changed(&self.path));
        }
        Ok(())
    }

    fn undo(&self, parent: &File, stage: &File) -> io::Result<()> {
        let target = name(&self.path);
        if state(parent, target)? != self.new {
            return Err(changed(&self.path));
        }
        if self.old.is_some() {
            let flags = if self.new.is_some() {
                RenameFlags::RENAME_EXCHANGE
            } else {
                RenameFlags::RENAME_NOREPLACE
            };
            renameat2(stage, self.temporary.as_str(), parent, target, flags)?;
        } else {
            renameat2(
                parent,
                target,
                stage,
                self.temporary.as_str(),
                RenameFlags::RENAME_NOREPLACE,
            )?;
            if !state(stage, OsStr::new(&self.temporary)).is_ok_and(|state| state == self.new) {
                renameat2(
                    stage,
                    self.temporary.as_str(),
                    parent,
                    target,
                    RenameFlags::RENAME_NOREPLACE,
                )?;
                return Err(changed(&self.path));
            }
        }
        parent.sync_all()
    }
}

#[derive(PartialEq, Eq)]
struct FileState {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    modified: (i64, i64),
    digest: String,
}

impl FileState {
    fn new(metadata: Metadata, digest: String) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            mode: metadata.mode() & 0o7777,
            uid: metadata.uid(),
            gid: metadata.gid(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            digest,
        }
    }
}

fn state(parent: &File, name: &OsStr) -> io::Result<Option<FileState>> {
    let Some(file) = open_child(parent, name, OBJECT)? else {
        return Ok(None);
    };
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::Error::other(format!(
            "{name:?}: expected a regular workspace file"
        )));
    }
    let bytes = fs::read(fd_path(&file))?;
    let after = file.metadata()?;
    if before.ctime() != after.ctime() || before.ctime_nsec() != after.ctime_nsec() {
        return Err(io::Error::other(format!("{name:?} changed during pull")));
    }
    Ok(Some(FileState::new(after, digest(&bytes))))
}

fn open_child(parent: &File, name: &OsStr, flags: OFlag) -> io::Result<Option<File>> {
    match openat(parent, name, flags, Mode::empty()) {
        Ok(file) => Ok(Some(file.into())),
        Err(Errno::ENOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn open_parent(root: &File, path: &Path) -> io::Result<Option<File>> {
    if !safe_relative(path) {
        return Err(io::Error::other(format!("invalid workspace path {path:?}")));
    }
    open_directory(root, path.parent().expect("relative file has a parent"))
}

fn open_directory(root: &File, path: &Path) -> io::Result<Option<File>> {
    let mut directory = root.try_clone()?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other(format!(
                "invalid workspace directory {path:?}"
            )));
        };
        let Some(child) = open_child(&directory, name, DIRECTORY)? else {
            return Ok(None);
        };
        directory = child;
    }
    Ok(Some(directory))
}

fn ensure_parent(
    root: &File,
    path: &Path,
    stage: &File,
    created: &mut Vec<Created>,
) -> io::Result<File> {
    let mut directory = root.try_clone()?;
    for component in path
        .parent()
        .expect("relative file has a parent")
        .components()
    {
        let name = component.as_os_str();
        let child = match open_child(&directory, name, DIRECTORY)? {
            Some(child) => child,
            None => {
                let temporary = format!("directory-{}", created.len());
                let temporary = temporary.as_str();
                mkdirat(stage, temporary, Mode::from_bits_truncate(0o755))?;
                let child = open_child(stage, OsStr::new(temporary), DIRECTORY)?
                    .ok_or_else(|| changed(path))?;
                let metadata = child.metadata()?;
                let parent = directory.try_clone()?;
                renameat2(
                    stage,
                    temporary,
                    &directory,
                    name,
                    RenameFlags::RENAME_NOREPLACE,
                )?;
                created.push(Created {
                    parent,
                    name: name.to_owned(),
                    metadata,
                });
                directory.sync_all()?;
                child
            }
        };
        directory = child;
    }
    Ok(directory)
}

struct Created {
    parent: File,
    name: OsString,
    metadata: Metadata,
}

impl Created {
    fn undo(self) -> io::Result<()> {
        let directory = open_child(&self.parent, &self.name, DIRECTORY)?
            .ok_or_else(|| changed(Path::new(&self.name)))?;
        if !same_inode(&self.metadata, &directory.metadata()?) {
            return Err(changed(Path::new(&self.name)));
        }
        unlinkat(
            &self.parent,
            self.name.as_os_str(),
            UnlinkatFlags::RemoveDir,
        )?;
        self.parent.sync_all()
    }
}

fn same_inode(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn name(path: &Path) -> &OsStr {
    path.file_name().expect("valid relative file path")
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn root_path(root: &File) -> io::Result<PathBuf> {
    fs::read_link(fd_path(root))
}

fn changed(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{path:?} changed during pull. Retry the command"),
    )
}
