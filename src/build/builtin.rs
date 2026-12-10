use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::Path;

use tempfile::TempDir;

struct Definition {
    entry: &'static str,
    digest: &'static str,
    assets: &'static [Asset],
}

// The source tree can contain an empty library.
#[allow(dead_code)]
enum Asset {
    Directory(&'static str),
    File {
        path: &'static str,
        start: usize,
        end: usize,
        executable: bool,
    },
    Symlink(&'static str, &'static str),
}

static DEFINITIONS: &[Definition] = include!(concat!(env!("OUT_DIR"), "/builtin.rs"));
static BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/builtin.bin"));

pub(super) fn matches(used: &BTreeMap<String, Option<String>>) -> bool {
    used.iter().all(|(path, digest)| {
        let current = DEFINITIONS
            .iter()
            .find(|definition| definition.entry == path)
            .map(|definition| definition.digest);
        current == digest.as_deref()
    })
}

pub(super) fn stage() -> io::Result<Option<TempDir>> {
    if DEFINITIONS.is_empty() {
        return Ok(None);
    }

    let root = tempfile::Builder::new().prefix("dotm-builtin-").tempdir()?;
    let mut index = BTreeMap::new();
    let mut directories = DirBuilder::new();
    directories.recursive(true).mode(0o700);
    for definition in DEFINITIONS {
        index.insert(definition.entry, definition.digest);
        for asset in definition.assets {
            unpack(root.path(), &directories, asset)?;
        }
    }
    serde_json::to_writer(File::create(root.path().join("index.json"))?, &index)?;
    Ok(Some(root))
}

fn unpack(root: &Path, directories: &DirBuilder, asset: &Asset) -> io::Result<()> {
    match *asset {
        Asset::Directory(path) => directories.create(root.join(path)),
        Asset::File {
            path,
            start,
            end,
            executable,
        } => {
            let file = root.join(path);
            fs::write(&file, &BYTES[start..end])?;
            let mode = if executable { 0o700 } else { 0o600 };
            fs::set_permissions(file, Permissions::from_mode(mode))
        }
        Asset::Symlink(path, target) => symlink(target, root.join(path)),
    }
}
