use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use dotm::daemon::{Client, SOCKET_ACCESS_HINT, import};
use nix::unistd::geteuid;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

pub(super) use import::{
    Entry, EntryKind, FileStamp, Inventory, Request, absolute, at, safe_relative, utf8,
};

pub(super) struct Reader;

impl Reader {
    pub fn metadata<T: DeserializeOwned>(&self, request: Request) -> io::Result<T> {
        let bytes = self.request(request)?;
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    pub fn files(
        &self,
        root: &Path,
        stamps: BTreeMap<String, FileStamp>,
    ) -> io::Result<BTreeMap<String, Zeroizing<Vec<u8>>>> {
        stamps
            .into_iter()
            .map(|(relative, stamp)| {
                let path = if relative.is_empty() {
                    root.to_owned()
                } else {
                    let relative = safe_relative(Path::new(&relative))
                        .ok_or_else(|| io::Error::other("来源相对路径无效"))?;
                    root.join(relative)
                };
                let bytes = self.request(Request::Read {
                    path: utf8(&path)?.to_owned(),
                    stamp,
                })?;
                Ok((relative, bytes))
            })
            .collect()
    }

    pub fn request(&self, request: Request) -> io::Result<Zeroizing<Vec<u8>>> {
        let uid = geteuid();
        let mut output = Zeroizing::new(Vec::new());
        match import::execute(&request, uid, None, &mut *output) {
            Ok(()) => Ok(output),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && !uid.is_root() => {
                let client = Client::connect()?.ok_or_else(|| {
                    io::Error::new(error.kind(), format!("{error}。{SOCKET_ACCESS_HINT}"))
                })?;
                // Only bytes from a complete read may reach the workspace.
                drop(output);
                let mut output = Zeroizing::new(Vec::new());
                client.import_read(request, &mut *output)?;
                Ok(output)
            }
            Err(error) => Err(error),
        }
    }
}

pub(super) fn ensure_separate<'a>(
    inv: &Inventory,
    workspace: &Path,
    outputs: impl Iterator<Item = &'a Path>,
) -> Result<(), super::Error> {
    let inputs: std::collections::BTreeSet<_> = inv
        .scan
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::File { stamp } => Some(stamp.identity()),
            _ => None,
        })
        .collect();
    for output in outputs {
        let path = workspace.join(output);
        if path.starts_with(&inv.path)
            || super::managed::metadata(&path)?
                .is_some_and(|meta| inputs.contains(&(meta.dev(), meta.ino())))
        {
            return Err(super::Error::conflict(format!(
                "{}: import destination overlaps the local source",
                path.display()
            )));
        }
    }
    Ok(())
}
