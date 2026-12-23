use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, umask};
use nix::unistd::{Gid, Group, fchown};

use super::super::{GitRepo, RepoError, git_directory, is_current_path};
use super::io_error;

pub(super) struct SharedWorkspace {
    root: File,
    git: File,
    gid: Gid,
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
        }))
    }

    pub(super) fn prepare_command(&self, command: &mut Command) {
        // Set only the Git child's umask. The POSIX umask call is
        // async-signal-safe between fork and exec.
        unsafe {
            command.pre_exec(|| {
                umask(Mode::from_bits_truncate(0o007));
                Ok(())
            });
        }
    }

    pub(super) fn repair_git(&self) -> Result<(), RepoError> {
        self.repair_git_children(&self.git)
            .map_err(|error| io_error("Git 命令结束后无法对齐系统工作区 .git 共享权限", error))
    }

    fn repair_git_children(&self, directory: &File) -> io::Result<()> {
        for entry in fs::read_dir(descriptor_path(directory))? {
            let entry = entry?;
            let child = match open_child(directory, &entry.file_name()) {
                Ok(child) => child,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if self.share(&child)? {
                self.repair_git_children(&child)?;
            }
        }
        Ok(())
    }

    pub(super) fn repair_checkout<'a>(
        &self,
        paths: impl Iterator<Item = &'a str>,
    ) -> Result<(), RepoError> {
        let mut repaired = BTreeSet::new();
        for path in paths.filter(|path| !is_current_path(path)) {
            self.repair_path(Path::new(path), &mut repaired)
                .map_err(|error| io_error(&format!("无法对齐工作区共享权限（{path}）"), error))?;
        }
        Ok(())
    }

    fn repair_path(&self, path: &Path, repaired: &mut BTreeSet<PathBuf>) -> io::Result<()> {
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
            let is_directory = if repaired.insert(prefix.clone()) {
                self.share(&child)?
            } else {
                child.metadata()?.is_dir()
            };
            if !is_directory {
                break;
            }
            directory = child;
        }
        Ok(())
    }

    // Git metadata and checkout paths are opened relative to pinned directory
    // descriptors. Never follow a symlink or change a shared hardlink's inode.
    fn share(&self, handle: &File) -> io::Result<bool> {
        let metadata = handle.metadata()?;
        let directory = metadata.is_dir();
        if !directory && !(metadata.is_file() && metadata.nlink() == 1) {
            return Ok(false);
        }
        let mode = metadata.permissions().mode();
        // Preserve owner bits and mirror owner access for the group. Immutable
        // object files created by Git remain immutable.
        let shared = mode | ((mode >> 3) & 0o070);
        if metadata.gid() != self.gid.as_raw() || mode != shared {
            let file = File::open(descriptor_path(handle))?;
            if metadata.gid() != self.gid.as_raw() {
                fchown(&file, None, Some(self.gid))?;
            }
            if mode != shared {
                file.set_permissions(fs::Permissions::from_mode(shared))?;
            }
        }
        Ok(directory)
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
