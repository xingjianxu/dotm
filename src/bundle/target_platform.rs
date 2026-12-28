use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;

use nix::libc::O_NONBLOCK;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetPlatform {
    Arch,
}

// A missing field is valid for historical manifests. An explicit null is
// malformed because target_platform, when present, declares a platform.
pub(super) fn deserialize_platform<'de, D>(
    deserializer: D,
) -> Result<Option<TargetPlatform>, D::Error>
where
    D: Deserializer<'de>,
{
    TargetPlatform::deserialize(deserializer).map(Some)
}

impl TargetPlatform {
    pub(super) fn check(self) -> io::Result<()> {
        // The installer enters the real target chroot before invoking dotm.
        // Use this process's root for both the regular and installation paths.
        let (path, data) = match read_release("/etc/os-release") {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ("/usr/lib/os-release", read_release("/usr/lib/os-release"))
            }
            data => ("/etc/os-release", data),
        };
        let data = data.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot verify bundle target platform from {path}: {error}"),
            )
        })?;
        let mut ids = data.lines().filter_map(|line| line.strip_prefix("ID="));
        let id = ids.next();
        let matches = match self {
            Self::Arch => matches!(id, Some("arch" | "\"arch\"" | "'arch'")),
        };
        if !matches || ids.next().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bundle requires ID=arch in target {path}"),
            ));
        }
        Ok(())
    }
}

fn read_release(path: &str) -> io::Result<String> {
    const MAX_RELEASE_SIZE: u64 = 64 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "os-release must be a regular file",
        ));
    }
    let mut data = String::new();
    let len = file.take(MAX_RELEASE_SIZE + 1).read_to_string(&mut data)?;
    if len as u64 > MAX_RELEASE_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "os-release exceeds 64 KiB",
        ));
    }
    Ok(data)
}
