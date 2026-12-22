use std::os::unix::fs::MetadataExt;
use std::process::Command;
use std::{env, fs, io};

use nix::sys::statfs::{PROC_SUPER_MAGIC, TMPFS_MAGIC, statfs};
use nix::sys::statvfs::{FsFlags, statvfs};
use nix::unistd::geteuid;

/// Proof that the installer isolated the target root, /run and network.
pub struct InstallContext(());

impl InstallContext {
    pub fn verify() -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "installation requires an isolated target chroot",
            )
        };
        if !geteuid().is_root()
            || env::var_os("DOTM_INSTALL_CONTEXT").as_deref() != Some("1".as_ref())
        {
            return Err(invalid());
        }
        let check = || -> io::Result<bool> {
            let identity = |path: &str| fs::metadata(path).map(|meta| (meta.dev(), meta.ino()));
            let mounted = |target: &str| {
                fs::read_to_string("/proc/self/mountinfo").map(|mounts| {
                    mounts
                        .lines()
                        .any(|line| line.split_ascii_whitespace().nth(4) == Some(target))
                })
            };
            Ok(statfs("/proc")?.filesystem_type() == PROC_SUPER_MAGIC
                && statvfs("/proc")?.flags().contains(FsFlags::ST_RDONLY)
                && identity("/")? != identity("/proc/1/root")?
                && mounted("/")?
                && statfs("/run")?.filesystem_type() == TMPFS_MAGIC
                && identity("/run")? != identity("/proc/1/root/run")?
                && mounted("/run")?
                && identity("/proc/self/ns/net")? != identity("/proc/1/ns/net")?)
        };
        if check().unwrap_or(false) {
            Ok(Self(()))
        } else {
            Err(invalid())
        }
    }
}

pub(crate) fn command_environment(command: &mut Command) {
    command
        .env("DOTM_INSTALL_MODE", "1")
        .env(
            "DOTM_INSTALL_RUST_DIST_DIR",
            "/var/lib/dotm/install-resources/rust",
        )
        .env("SYSTEMD_OFFLINE", "1");
}
