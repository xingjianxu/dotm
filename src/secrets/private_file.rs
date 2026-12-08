use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, RenameFlags, open, openat, renameat2};
use nix::sys::stat::{FileStat, Mode, SFlag, fstat, fstatat};
use nix::unistd::{Gid, Uid, fchown, geteuid};
use tempfile::TempDir;
use zeroize::Zeroizing;

const PRIVATE_FILE_MODE: u32 = 0o600;

pub(super) fn open_identity(path: &Path) -> io::Result<File> {
    let open_file = || {
        let inode = File::from(open(path, OFlag::O_PATH | OFlag::O_CLOEXEC, Mode::empty())?);
        check_regular(&inode)?;
        File::open(fd_path(&inode))
    };
    open_file().map_err(|error| super::path_error(path, error))
}

pub(super) fn create(
    path: &Path,
    create_parent: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let destination = Destination::open(path, create_parent)?;
    if destination.stat()?.is_some() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    let staging = private_directory(&destination.parent)?;
    let mut pending = new_private_file(&staging.entry("pending"))?;
    write(&mut pending)?;
    pending.sync_all()?;
    destination.publish_new(&staging)
}

pub(super) fn edit(
    path: &Path,
    read: impl Fn(&File) -> io::Result<Zeroizing<Vec<u8>>>,
    validate: impl FnOnce(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let destination = Destination::open(path, true)?;
    let original = destination.stat()?;
    let before = match original.as_ref() {
        Some(expected) => {
            let file = destination.open_existing(expected)?;
            let bytes = read(&file)?;
            if !same_version(&fstat(&file)?, expected) {
                return Err(concurrent_edit());
            }
            bytes
        }
        None => Zeroizing::new(Vec::new()),
    };
    let after = edit_private(&destination.parent, &before, |file| read(&file))?;
    validate(&after)?;

    // Lock the stable directory inode so other dotm writers can edit concurrently
    // but cannot both commit from the same snapshot.
    destination.parent.lock()?;
    destination.check_parent()?;
    if !same_optional_version(destination.stat()?.as_ref(), original.as_ref()) {
        return Err(concurrent_edit());
    }
    if *after == *before {
        return Ok(());
    }

    let staging = private_directory(&destination.parent)?;
    let mut pending = new_private_file(&staging.entry("pending"))?;
    pending.write_all(&after)?;
    if let Some(original) = original.as_ref() {
        let current = pending.metadata()?;
        let uid = (current.uid() != original.st_uid).then(|| Uid::from_raw(original.st_uid));
        let gid = (current.gid() != original.st_gid).then(|| Gid::from_raw(original.st_gid));
        if uid.is_some() || gid.is_some() {
            fchown(&pending, uid, gid)?;
        }
        pending.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))?;
    }
    pending.sync_all()?;
    match original.as_ref() {
        Some(original) => destination.replace(&staging, &pending, original),
        None => destination.publish_new(&staging),
    }
}

/// Runs the caller's editor on a private copy in the given directory.
/// The callback reads the validated regular-file descriptor before the copy is removed.
pub fn edit_private<T>(
    directory: &File,
    initial: &[u8],
    finish: impl FnOnce(File) -> io::Result<T>,
) -> io::Result<T> {
    let staging = private_directory(directory)?;
    let path = staging.entry("edit");
    let mut copy = new_private_file(&path)?;
    copy.write_all(initial)?;
    drop(copy);

    let program = env::var_os("VISUAL")
        .filter(|value| !value.is_empty())
        .or_else(|| env::var_os("EDITOR").filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "vi".into());
    let arguments = shlex::bytes::split(program.as_bytes())
        .filter(|arguments| !arguments.is_empty() && !arguments[0].is_empty())
        .ok_or_else(|| io::Error::other("invalid editor command"))?;
    let mut command = Command::new(OsStr::from_bytes(&arguments[0]));
    command.args(
        arguments[1..]
            .iter()
            .map(|argument| OsStr::from_bytes(argument)),
    );
    // Resolve the editor argument through dotm's open directory. This also
    // keeps the copy accessible if its parent has moved before the child runs.
    command.arg(staging.editor_path());

    // Interactive editors get the terminal. A caller capturing dotm's streams
    // does not receive what an external editor might print about the file.
    match OpenOptions::new().read(true).write(true).open("/dev/tty") {
        Ok(tty) => {
            command
                .stdin(tty.try_clone()?)
                .stdout(tty.try_clone()?)
                .stderr(tty);
        }
        Err(_) => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    if !command
        .status()
        .map_err(|error| io::Error::other(format!("cannot start editor: {error}")))?
        .success()
    {
        return Err(io::Error::other("editor did not exit successfully"));
    }

    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
        .open(path)?;
    check_regular(&file)?;
    if file.metadata()?.nlink() != 1 {
        return Err(io::Error::other("editor copy has multiple hard links"));
    }
    finish(file)
}

struct Destination<'a> {
    parent: File,
    parent_path: &'a Path,
    name: &'a OsStr,
}

impl<'a> Destination<'a> {
    fn open(path: &'a Path, create_parent: bool) -> io::Result<Self> {
        let name = path
            .file_name()
            .filter(|name| {
                path.as_os_str()
                    .as_bytes()
                    .rsplit(|byte| *byte == b'/')
                    .next()
                    == Some(name.as_bytes())
            })
            .ok_or_else(|| io::Error::other("path has no file name"))?;
        let parent_path = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if create_parent {
            fs::create_dir_all(parent_path)?;
        }
        Ok(Self {
            parent: open_directory(parent_path)?,
            parent_path,
            name,
        })
    }

    fn stat(&self) -> io::Result<Option<FileStat>> {
        stat_at(&self.parent, self.name)
    }

    fn open_existing(&self, expected: &FileStat) -> io::Result<File> {
        let inode = File::from(openat(
            &self.parent,
            self.name,
            OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?);
        if regular_kind(expected) && same_version(&fstat(&inode)?, expected) {
            File::open(fd_path(&inode))
        } else {
            Err(io::Error::other(
                "identity is not the expected regular file",
            ))
        }
    }

    fn check_parent(&self) -> io::Result<()> {
        let current = open_directory(self.parent_path)?;
        if !same_inode(&fstat(&current)?, &fstat(&self.parent)?) {
            return Err(concurrent_edit());
        }
        Ok(())
    }

    fn publish_new(&self, staging: &PrivateDirectory) -> io::Result<()> {
        self.check_parent()?;
        renameat2(
            &staging.directory,
            "pending",
            &self.parent,
            self.name,
            RenameFlags::RENAME_NOREPLACE,
        )?;
        self.parent.sync_all()
    }

    fn replace(
        &self,
        staging: &PrivateDirectory,
        pending: &File,
        expected: &FileStat,
    ) -> io::Result<()> {
        self.check_parent()?;
        if !self
            .stat()?
            .is_some_and(|current| same_version(&current, expected))
        {
            return Err(concurrent_edit());
        }
        let staged = fstat(pending)?;
        let exchange = || {
            renameat2(
                &staging.directory,
                "pending",
                &self.parent,
                self.name,
                RenameFlags::RENAME_EXCHANGE,
            )
        };
        exchange()?;

        // Exchange changes ctime. Confirm that it moved the expected inode and
        // that its remaining write-sensitive metadata still matches.
        let moved = stat_at(&staging.directory, OsStr::new("pending"))?;
        let still_published = self
            .stat()?
            .is_some_and(|current| same_inode(&current, &staged));
        if !still_published || !moved.is_some_and(|previous| same_contents(&previous, expected)) {
            if still_published && moved.is_some() {
                exchange()?;
            }
            return Err(concurrent_edit());
        }
        self.parent.sync_all()
    }
}

struct PrivateDirectory {
    _cleanup: TempDir,
    directory: File,
}

impl PrivateDirectory {
    fn entry(&self, name: &str) -> PathBuf {
        fd_path(&self.directory).join(name)
    }

    fn editor_path(&self) -> PathBuf {
        Path::new("/proc")
            .join(std::process::id().to_string())
            .join("fd")
            .join(self.directory.as_raw_fd().to_string())
            .join("./edit")
    }
}

fn private_directory(parent: &File) -> io::Result<PrivateDirectory> {
    let staging = tempfile::Builder::new()
        .prefix(".dotm-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(fd_path(parent))?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW).bits())
        .open(staging.path())?;
    let metadata = directory.metadata()?;
    if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::other("temporary directory is not private"));
    }
    Ok(PrivateDirectory {
        _cleanup: staging,
        directory,
    })
}

fn new_private_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))?;
    Ok(file)
}

fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(OFlag::O_DIRECTORY.bits())
        .open(path)
}

fn fd_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn stat_at(directory: &File, name: &OsStr) -> io::Result<Option<FileStat>> {
    match fstatat(directory, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::ENOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn regular_kind(stat: &FileStat) -> bool {
    SFlag::from_bits_truncate(stat.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG
}

fn check_regular(file: &File) -> io::Result<()> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(())
}

fn same_inode(left: &FileStat, right: &FileStat) -> bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino
}

fn same_version(left: &FileStat, right: &FileStat) -> bool {
    same_inode(left, right)
        && left.st_ctime == right.st_ctime
        && left.st_ctime_nsec == right.st_ctime_nsec
}

fn same_contents(left: &FileStat, right: &FileStat) -> bool {
    same_inode(left, right)
        && left.st_mtime == right.st_mtime
        && left.st_mtime_nsec == right.st_mtime_nsec
        && left.st_size == right.st_size
        && left.st_mode == right.st_mode
        && left.st_uid == right.st_uid
        && left.st_gid == right.st_gid
        && left.st_nlink == right.st_nlink
}

fn same_optional_version(left: Option<&FileStat>, right: Option<&FileStat>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => same_version(left, right),
        (None, None) => true,
        _ => false,
    }
}

fn concurrent_edit() -> io::Error {
    io::Error::other("identity file or its directory changed during editing")
}
