use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, umask};
use nix::unistd::{Gid, Group, Uid, fchown, geteuid};

use super::{GitRepo, RepoError, git_directory, io_error, is_current_path};

pub(super) struct SharedWorkspace {
    root: File,
    git: File,
    gid: Gid,
    uid: Uid,
}

pub(super) struct CheckoutSnapshot(BTreeMap<PathBuf, Inode>);

#[derive(PartialEq, Eq)]
struct Inode {
    device: u64,
    number: u64,
    changed: i64,
    changed_nsec: i64,
}

impl Inode {
    fn from(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            number: metadata.ino(),
            changed: metadata.ctime(),
            changed_nsec: metadata.ctime_nsec(),
        }
    }

    fn same_checkout_entry(&self, metadata: &Metadata) -> bool {
        if metadata.is_dir() {
            // Updating a child changes the parent's ctime even though Git
            // didn't replace the directory or manage its permissions.
            self.device == metadata.dev() && self.number == metadata.ino()
        } else {
            *self == Self::from(metadata)
        }
    }
}

impl SharedWorkspace {
    pub(super) fn new(git: &GitRepo) -> Result<Option<Self>, RepoError> {
        if !git.shared_group {
            return Ok(None);
        }
        let root =
            fs::canonicalize(&git.root).map_err(|error| io_error("无法解析系统工作区", error))?;
        let git_dir = git_directory(git)?;
        if git_dir != root.join(".git") {
            return Err(RepoError::new(
                4,
                "系统工作区需要本地 .git 目录以维护共享权限",
            ));
        }
        let root = File::open(root).map_err(|error| io_error("无法打开系统工作区", error))?;
        let git = open_child(&root, OsStr::new(".git"))
            .map_err(|error| io_error("无法打开系统工作区的 .git 目录", error))?;
        if !git
            .metadata()
            .map_err(|error| io_error("无法读取 .git 目录权限", error))?
            .is_dir()
        {
            return Err(RepoError::new(4, "系统工作区的 .git 必须是实际目录"));
        }
        let metadata = root
            .metadata()
            .map_err(|error| io_error("无法读取系统工作区权限", error))?;
        let group = Group::from_name("dotm")
            .map_err(|error| io_error("无法读取 dotm 系统组", error.into()))?
            .ok_or_else(|| RepoError::new(4, "缺少 dotm 系统组"))?;
        if metadata.uid() != 0
            || metadata.gid() != group.gid.as_raw()
            || metadata.mode() & 0o002 != 0
        {
            return Err(RepoError::new(
                4,
                "系统工作区必须由 root:dotm 持有，且其他账号没有写权限",
            ));
        }
        Ok(Some(Self {
            root,
            git,
            gid: group.gid,
            uid: geteuid(),
        }))
    }

    pub(super) fn write_git<T>(
        &self,
        run: impl FnOnce() -> Result<T, RepoError>,
    ) -> Result<T, RepoError> {
        // Store only preexisting entries which might otherwise get repaired.
        let mut previous = BTreeMap::new();
        visit_entries(&self.git, Path::new(""), &[], &mut |path, _, metadata| {
            if self.needs_share(metadata) {
                previous.insert(path.to_owned(), Inode::from(metadata));
            }
            Ok(())
        })
        .map_err(|error| io_error("无法检查系统工作区 .git 共享权限", error))?;

        let result = run();
        let repair = visit_entries(
            &self.git,
            Path::new(""),
            &[],
            &mut |path, file, metadata| {
                if self.needs_share(metadata) && previous.get(path) != Some(&Inode::from(metadata))
                {
                    self.share(file, metadata)?;
                }
                Ok(())
            },
        )
        .map_err(|error| io_error("Git 命令结束后无法对齐系统工作区 .git 共享权限", error));
        match (result, repair) {
            (Err(mut error), Err(repair)) => {
                error.message.push('\n');
                error.message.push_str(&repair.message);
                Err(error)
            }
            (Ok(_), Err(repair)) => Err(repair),
            (result, Ok(())) => result,
        }
    }

    pub(super) fn checkout_snapshot(&self) -> Result<CheckoutSnapshot, RepoError> {
        let mut previous = BTreeMap::new();
        visit_entries(
            &self.root,
            Path::new(""),
            &[".git", ".current"],
            &mut |path, _, metadata| {
                if metadata.is_dir() || self.needs_share(metadata) {
                    previous.insert(path.to_owned(), Inode::from(metadata));
                }
                Ok(())
            },
        )
        .map_err(|error| io_error("无法检查拉取前的工作区共享权限", error))?;
        Ok(CheckoutSnapshot(previous))
    }

    pub(super) fn repair_checkout<'a>(
        &self,
        before: &CheckoutSnapshot,
        paths: impl Iterator<Item = &'a str>,
    ) -> Result<(), RepoError> {
        let mut repaired = BTreeSet::new();
        for path in paths.filter(|path| !is_current_path(path)) {
            self.repair_path(Path::new(path), before, &mut repaired)
                .map_err(|error| io_error(&format!("无法对齐工作区共享权限（{path}）"), error))?;
        }
        Ok(())
    }

    fn repair_path(
        &self,
        path: &Path,
        before: &CheckoutSnapshot,
        repaired: &mut BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let mut directory = self.root.try_clone()?;
        let mut prefix = PathBuf::new();
        for component in path.components() {
            let Component::Normal(name) = component else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Git 返回了无效路径",
                ));
            };
            prefix.push(name);
            let child = match open_child(&directory, name) {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error),
            };
            let metadata = child.metadata()?;
            if repaired.insert(prefix.clone())
                && self.needs_share(&metadata)
                && !before
                    .0
                    .get(&prefix)
                    .is_some_and(|entry| entry.same_checkout_entry(&metadata))
            {
                self.share(&child, &metadata)?;
            }
            if !metadata.is_dir() {
                break;
            }
            directory = child;
        }
        Ok(())
    }

    fn needs_share(&self, metadata: &Metadata) -> bool {
        metadata.uid() == self.uid.as_raw()
            && (metadata.is_dir() || (metadata.is_file() && metadata.nlink() == 1))
            && (metadata.gid() != self.gid.as_raw() || metadata.mode() != shared_mode(metadata))
    }

    // Git metadata and checkout paths are opened relative to pinned directory
    // descriptors. Never follow a symlink or change a shared hardlink's inode.
    fn share(&self, handle: &File, metadata: &Metadata) -> io::Result<()> {
        let file = File::open(descriptor_path(handle))?;
        if metadata.gid() != self.gid.as_raw() {
            fchown(&file, None, Some(self.gid))?;
        }
        let shared = shared_mode(metadata);
        if metadata.mode() != shared {
            file.set_permissions(fs::Permissions::from_mode(shared))?;
        }
        Ok(())
    }
}

fn shared_mode(metadata: &Metadata) -> u32 {
    // Mirror owner access for the group. Git's immutable objects stay read-only.
    let mode = metadata.mode();
    mode | ((mode >> 3) & 0o070)
}

fn visit_entries(
    directory: &File,
    path: &Path,
    exclude: &[&str],
    visit: &mut impl FnMut(&Path, &File, &Metadata) -> io::Result<()>,
) -> io::Result<()> {
    let entries = match fs::read_dir(descriptor_path(directory)) {
        Ok(entries) => entries,
        // A preexisting directory owned by another group may be unreadable.
        // Git itself reports an error if the operation needs to use it.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let name = entry?.file_name();
        if exclude.iter().any(|skip| name == *skip) {
            continue;
        }
        let child = match open_child(directory, &name) {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let metadata = child.metadata()?;
        let path = path.join(name);
        visit(&path, &child, &metadata)?;
        if metadata.is_dir() {
            visit_entries(&child, &path, &[], visit)?;
        }
    }
    Ok(())
}

pub(super) fn prepare_command(command: &mut Command) {
    // Set only the Git child's umask. The POSIX umask call is
    // async-signal-safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            umask(Mode::from_bits_truncate(0o007));
            Ok(())
        });
    }
}

fn open_child(directory: &File, name: &OsStr) -> io::Result<File> {
    Ok(openat(
        directory,
        name,
        OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn descriptor_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}
