use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::resources;

const COLLECTIONS: [(&str, &str); 2] = [
    ("builtin/modules", "module.rb"),
    ("builtin/features", "feature.rb"),
];

pub(super) fn matches(used: &BTreeMap<String, Option<String>>) -> bool {
    let source = resources::root();
    used.iter().all(|(entry, expected)| {
        current_digest(source, entry).is_ok_and(|digest| digest == *expected)
    })
}

pub(super) fn check_assets() -> io::Result<()> {
    let source = resources::root();
    require_directory(&source.join("builtin"))?;
    for (collection, filename) in COLLECTIONS {
        require_directory(&source.join(collection))?;
        let definitions = definitions(source, Path::new(collection), filename)?;
        if definitions.is_empty() {
            return Err(io::Error::other("empty built-in collection"));
        }
        for definition in definitions {
            let entry = source.join(definition).join(filename);
            File::open(&entry).map_err(|error| at(&entry, error))?;
        }
    }
    Ok(())
}

/// Only the batch owns the snapshot. Restore write access for TempDir cleanup.
#[derive(Debug)]
pub(super) struct Snapshot(TempDir);

impl Snapshot {
    pub(super) fn path(&self) -> &Path {
        self.0.path()
    }
}

// Pin only ancestors during traversal. Holding every directory open for the
// entire batch can exhaust the descriptors needed to start parallel Ruby jobs.
fn directory_permissions(path: &Path, mode: u32) -> io::Result<()> {
    let dir = File::options()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(path)?;
    dir.set_permissions(Permissions::from_mode(mode))?;
    for child in fs::read_dir(format!("/proc/self/fd/{}", dir.as_raw_fd()))? {
        let child = child?;
        if child.file_type()?.is_dir() {
            directory_permissions(&child.path(), mode)?;
        }
    }
    Ok(())
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = directory_permissions(self.path(), 0o700);
    }
}

pub(super) fn stage() -> io::Result<Option<Snapshot>> {
    let source = resources::root();
    require_directory(&source.join("builtin"))?;
    let root = tempfile::Builder::new()
        .prefix("dotm-builtin-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let mut index = BTreeMap::new();
    for (collection, filename) in COLLECTIONS {
        let collection = Path::new(collection);
        require_directory(&source.join(collection))?;
        for definition in definitions(source, collection, filename)? {
            let entry = definition.join(filename);
            let digest = definition_digest(source, &definition, Some(root.path()))?;
            index.insert(utf8(&entry)?.to_owned(), digest);
        }
    }
    if index.is_empty() {
        return Ok(None);
    }
    let file = File::create(root.path().join("index.json"))?;
    serde_json::to_writer(&file, &index)?;
    file.set_permissions(Permissions::from_mode(0o400))?;
    let snapshot = Snapshot(root);
    directory_permissions(snapshot.path(), 0o500)?;
    Ok(Some(snapshot))
}

fn definitions(source: &Path, dir: &Path, filename: &str) -> io::Result<Vec<PathBuf>> {
    let mut definitions_found = Vec::new();
    for child in children(&source.join(dir))? {
        if !child
            .file_type()
            .map_err(|error| at(&child.path(), error))?
            .is_dir()
        {
            continue;
        }
        let definition = dir.join(child.file_name());
        let entry = child.path().join(filename);
        if has_entry(&entry)? {
            definitions_found.push(definition);
        } else if filename == "module.rb" {
            definitions_found.extend(definitions(source, &definition, filename)?);
        } else {
            return Err(expected_entry(&entry));
        }
    }
    Ok(definitions_found)
}

fn current_digest(source: &Path, entry: &str) -> io::Result<Option<String>> {
    if !super::relative_path(entry) {
        return Err(expected_entry(Path::new(entry)));
    }
    let entry = Path::new(entry);
    let (collection, filename, name) = COLLECTIONS
        .into_iter()
        .find_map(|(collection, filename)| {
            let suffix = entry.strip_prefix(collection).ok()?;
            let name = suffix.parent()?;
            (suffix.file_name()? == filename
                && !name.as_os_str().is_empty()
                && (filename == "module.rb" || name.components().count() == 1))
                .then_some((collection, filename, name))
        })
        .ok_or_else(|| expected_entry(entry))?;

    require_directory(&source.join("builtin"))?;
    let mut path = source.join(collection);
    require_directory(&path)?;
    let mut segments = name.components().peekable();
    while let Some(segment) = segments.next() {
        path.push(segment);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if super::missing(&error) => return Ok(None),
            Err(error) => return Err(at(&path, error)),
        }
        // A module owns its whole directory, including any nested entry files.
        if has_entry(&path.join(filename))? {
            return if segments.peek().is_none() {
                definition_digest(source, &Path::new(collection).join(name), None).map(Some)
            } else {
                Ok(None)
            };
        }
    }
    Ok(None)
}

fn at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn has_entry(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(expected_entry(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(at(path, error)),
    }
}

fn expected_entry(path: &Path) -> io::Error {
    io::Error::other(format!(
        "{}: expected a regular built-in entry file",
        path.display()
    ))
}

fn require_directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)
        .map_err(|error| at(path, error))?
        .is_dir()
    {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{}: expected a built-in directory",
            path.display()
        )))
    }
}

fn children(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(path)
        .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
        .map_err(|error| at(path, error))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("{path:?}: expected a UTF-8 built-in path")))
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn definition_digest(source: &Path, path: &Path, stage: Option<&Path>) -> io::Result<String> {
    let mut hash = Sha256::new();
    collect(source, path, stage, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

// Hash the same logical paths, types, and bytes that are written to the snapshot.
fn collect(
    source: &Path,
    relative: &Path,
    stage: Option<&Path>,
    hash: &mut Sha256,
) -> io::Result<()> {
    let path = source.join(relative);
    let meta = fs::symlink_metadata(&path).map_err(|error| at(&path, error))?;
    let kind = meta.file_type();
    hash_field(hash, utf8(relative)?.as_bytes());
    if kind.is_dir() {
        hash.update(b"d");
        if let Some(stage) = stage {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(stage.join(relative))?;
        }
        for entry in children(&path)? {
            collect(source, &relative.join(entry.file_name()), stage, hash)?;
        }
    } else if kind.is_file() {
        let executable = meta.permissions().mode() & 0o100 != 0;
        let bytes = fs::read(&path).map_err(|error| at(&path, error))?;
        hash.update([b'f', u8::from(executable)]);
        hash_field(hash, &bytes);
        if let Some(stage) = stage {
            let dest = stage.join(relative);
            fs::write(&dest, &bytes)?;
            let mode = if executable { 0o500 } else { 0o400 };
            fs::set_permissions(dest, Permissions::from_mode(mode))?;
        }
    } else if kind.is_symlink() {
        let target = fs::read_link(&path).map_err(|error| at(&path, error))?;
        hash.update(b"l");
        hash_field(hash, utf8(&target)?.as_bytes());
        if let Some(stage) = stage {
            symlink(target, stage.join(relative))?;
        }
    } else {
        return Err(io::Error::other(format!(
            "{}: unsupported built-in asset",
            path.display()
        )));
    }
    Ok(())
}

#[test]
fn snapshot_is_read_only_until_cleanup() {
    let root = {
        let snapshot = stage().unwrap().unwrap();
        let root = snapshot.path();
        for relative in [
            "",
            "index.json",
            "builtin/modules/network/sshd",
            "builtin/modules/network/sshd/module.rb",
        ] {
            let mode = fs::metadata(root.join(relative))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o222, 0, "{relative}");
        }
        root.to_owned()
    };
    assert!(!root.exists());
}
