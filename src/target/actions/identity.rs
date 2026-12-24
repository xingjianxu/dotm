use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::target::withdrawal;

// Rename, metadata changes and in-place writes leave this identity intact.
// A second inode allocated at the same number has a different birth time.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Identity {
    device: u64,
    inode: u64,
    birth: Option<Birth>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Birth {
    before_epoch: bool,
    seconds: u64,
    nanos: u32,
}

impl Identity {
    pub(crate) fn from_file(file: &File) -> io::Result<Self> {
        Ok(Self::from_metadata(&file.metadata()?))
    }

    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
        let birth = metadata.created().ok().map(|time| {
            let (before_epoch, offset) = match time.duration_since(UNIX_EPOCH) {
                Ok(duration) => (false, duration),
                Err(error) => (true, error.duration()),
            };
            Birth {
                before_epoch,
                seconds: offset.as_secs(),
                nanos: offset.subsec_nanos(),
            }
        });
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            birth,
        }
    }

    fn same_inode(&self, current: &Self) -> io::Result<bool> {
        if self.device != current.device || self.inode != current.inode {
            return Ok(false);
        }
        match (&self.birth, &current.birth) {
            (Some(expected), Some(actual)) => Ok(expected == actual),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "filesystem inode birth time is unavailable; cannot distinguish publication from inode reuse",
            )),
        }
    }
}

/// Check the final directory entry through the same no-follow lookup as apply.
/// A missing or distinct inode cannot serve as evidence of publication.
pub(crate) fn published(path: &Path, recorded: &str) -> io::Result<bool> {
    let expected: Identity = serde_json::from_str(recorded)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let Some(object) = withdrawal::observe(path)? else {
        return Ok(false);
    };
    expected.same_inode(&Identity::from_metadata(&object.metadata))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_inode_reuse_from_absent_birth_evidence() {
        let identity = |inode, birth: Option<u64>| Identity {
            device: 1,
            inode,
            birth: birth.map(|seconds| Birth {
                before_epoch: false,
                seconds,
                nanos: 0,
            }),
        };
        let expected = identity(10, Some(20));
        assert!(expected.same_inode(&identity(10, Some(20))).unwrap());
        assert!(!expected.same_inode(&identity(10, Some(21))).unwrap());
        assert!(!expected.same_inode(&identity(11, None)).unwrap());
        assert_eq!(
            expected.same_inode(&identity(10, None)).unwrap_err().kind(),
            io::ErrorKind::Unsupported,
        );
    }
}
