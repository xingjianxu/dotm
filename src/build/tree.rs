//! Expand a Ruby directory declaration and reproduce its input snapshot on cache lookup.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat, readlinkat};
use nix::sys::stat::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    ContentOrigin, Declaration, Evaluation, FileContent, FileData, Inputs, Priority, SourceLocation,
};
use crate::bundle::sha256;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryMetadata {
    pub version: u32,
    pub directories: BTreeMap<String, u32>,
    pub files: BTreeMap<String, u32>,
    pub links: BTreeSet<String>,
    pub excluded: BTreeSet<String>,
}

impl DirectoryMetadata {
    pub fn validate(&self) -> io::Result<()> {
        if self.version != 1 {
            return Err(io::Error::other("unsupported directory metadata version"));
        }
        if !self.directories.contains_key("") && !self.excluded.contains("") {
            return Err(io::Error::other(
                "directory metadata lacks the root directory",
            ));
        }
        let mut kinds = BTreeSet::new();
        for path in self
            .directories
            .keys()
            .chain(self.files.keys())
            .chain(&self.links)
        {
            if !kinds.insert(path) {
                return Err(io::Error::other(format!(
                    "conflicting metadata types for {path:?}"
                )));
            }
        }
        for path in kinds.into_iter().chain(&self.excluded) {
            if !path.is_empty() && !valid_path(path) {
                return Err(io::Error::other(format!(
                    "invalid directory metadata path {path:?}"
                )));
            }
            for parent in Path::new(path).ancestors().skip(1) {
                let parent = parent.to_str().expect("UTF-8 metadata path");
                if self.files.contains_key(parent) || self.links.contains(parent) {
                    return Err(io::Error::other(format!(
                        "non-directory metadata ancestor {parent:?}"
                    )));
                }
            }
        }
        if self.files.contains_key("")
            || self.links.contains("")
            || self
                .directories
                .values()
                .chain(self.files.values())
                .any(|mode| *mode > 0o7777)
        {
            return Err(io::Error::other(
                "invalid directory metadata mode or root type",
            ));
        }
        Ok(())
    }
}

fn valid_path(path: &str) -> bool {
    !path.contains('\0') && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct TreeInput {
    source: String,
    metadata: String,
    explicit_metadata: bool,
    location: SourceLocation,
    inspect: bool,
    digest: String,
}

impl Inputs {
    /// Companion roots and sidecars owned by active recursive declarations, including
    /// conventional sidecars that were absent during inspection.
    pub fn directory_sources(&self) -> impl Iterator<Item = (&str, &str, &SourceLocation)> {
        self.trees
            .iter()
            .map(|tree| (tree.source.as_str(), tree.metadata.as_str(), &tree.location))
    }
}

impl TreeInput {
    pub(super) fn matches(&self, workspace: &Path) -> bool {
        scan(
            workspace,
            &self.source,
            &self.metadata,
            self.explicit_metadata,
            self.inspect,
            |_, _| {},
        )
        .is_ok_and(|digest| digest == self.digest)
    }
}

pub(super) fn expand(
    evaluation: &mut Evaluation,
    workspace: &Path,
    inspect: bool,
) -> io::Result<()> {
    for decl in std::mem::take(&mut evaluation.declarations) {
        if decl.kind != "directory_tree" {
            evaluation.declarations.push(decl);
            continue;
        }
        let [root, source, metadata, priority] = decl.arguments.as_slice() else {
            return Err(io::Error::other("invalid directory source declaration"));
        };
        let source = source
            .as_str()
            .ok_or_else(|| io::Error::other("invalid directory source"))?;
        let explicit_metadata = metadata.as_str();
        let metadata = explicit_metadata
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{source}.dotm-tree.json"));
        let priority: Priority = serde_json::from_value(priority.clone())?;
        let path = root
            .as_str()
            .or_else(|| root["value"].as_str())
            .ok_or_else(|| io::Error::other("invalid directory target"))?;
        let digest = scan(
            workspace,
            source,
            &metadata,
            explicit_metadata.is_some(),
            inspect,
            |relative, item| {
                let target = if relative.is_empty() {
                    path.to_owned()
                } else {
                    format!("{}/{relative}", path.trim_end_matches('/'))
                };
                let argument = if root.is_string() {
                    Value::from(target)
                } else {
                    json!({"$dotm": root["$dotm"], "value": target})
                };
                let mut attributes = decl.attributes.clone();
                if !relative.is_empty() {
                    attributes.retain(|key, _| matches!(key.as_str(), "owner" | "group"));
                }
                let (kind, content) = match item {
                    Item::Directory(mode) => {
                        if let Some(mode) = mode {
                            attributes.entry("mode".to_owned()).or_insert(mode.into());
                        }
                        ("directory", None)
                    }
                    Item::File(mode, bytes) => {
                        attributes.insert("mode".to_owned(), mode.into());
                        (
                            "file",
                            Some(FileContent {
                                data: FileData::Plain { bytes },
                                origin: ContentOrigin::Source {
                                    path: format!("{source}/{relative}"),
                                },
                                priority,
                            }),
                        )
                    }
                    Item::Symlink(to) => {
                        let to = match priority {
                            Priority::Normal => Value::String(to),
                            _ => json!({"$dotm": priority, "value": to}),
                        };
                        attributes.insert("to".to_owned(), to);
                        ("symlink", None)
                    }
                };
                evaluation.declarations.push(Declaration {
                    kind: kind.to_owned(),
                    arguments: vec![argument],
                    attributes,
                    target_user: decl.target_user.clone(),
                    source: decl.source.clone(),
                    feature_calls: decl.feature_calls.clone(),
                    content,
                });
            },
        )
        .map_err(|error| {
            io::Error::other(format!(
                "{}:{}: directory source {source:?}: {error}",
                decl.source.path, decl.source.line
            ))
        })?;
        evaluation.inputs.trees.push(TreeInput {
            source: source.to_owned(),
            metadata,
            explicit_metadata: explicit_metadata.is_some(),
            location: decl.source,
            inspect,
            digest,
        });
    }
    Ok(())
}

enum Item {
    Directory(Option<u32>),
    File(u32, Vec<u8>),
    Symlink(String),
}

const FLAGS: OFlag = OFlag::O_PATH
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

// Each lookup is relative to an already pinned real directory. Only ENOENT is a
// missing input (e.g. an empty directory that Git could not represent).
fn open_below(workspace: &File, path: &str) -> io::Result<Option<File>> {
    if !valid_path(path) {
        return Err(io::Error::other(format!("invalid workspace path {path:?}")));
    }
    let mut directory = workspace.try_clone()?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let flags = if parts.peek().is_some() {
            FLAGS | OFlag::O_DIRECTORY
        } else {
            FLAGS
        };
        directory = match openat(&directory, part, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::ENOENT) => return Ok(None),
            Err(error) => return Err(io::Error::other(format!("{path}: {error}"))),
        }
    }
    Ok(Some(directory))
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn scan(
    workspace: &Path,
    source: &str,
    sidecar: &str,
    explicit_metadata: bool,
    inspect: bool,
    emit: impl FnMut(&str, Item),
) -> io::Result<String> {
    let workspace = File::open(workspace)?;
    if Path::new(sidecar).starts_with(source) {
        return Err(io::Error::other(
            "directory metadata must be outside the source tree",
        ));
    }

    let mut hash = Sha256::new();
    let metadata = match open_below(&workspace, sidecar)? {
        Some(file) => {
            if !file.metadata()?.is_file() {
                return Err(io::Error::other(format!(
                    "{sidecar}: expected regular directory metadata file"
                )));
            }
            let bytes = fs::read(fd_path(&file))?;
            hash.update(Sha256::digest(&bytes));
            let metadata: DirectoryMetadata = serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::other(format!("{sidecar}: {error}")))?;
            metadata
                .validate()
                .map_err(|error| io::Error::other(format!("{sidecar}: {error}")))?;
            Some(metadata)
        }
        None if explicit_metadata => {
            return Err(io::Error::other(format!(
                "missing directory metadata: {sidecar}"
            )));
        }
        None => None,
    };
    let root = open_below(&workspace, source)?;
    if let Some(file) = &root {
        if !file.metadata()?.is_dir() {
            return Err(io::Error::other("source root must be a real directory"));
        }
    } else if metadata.is_none() && !inspect {
        return Err(io::Error::other("missing directory source"));
    }

    // Git does not store directories. Merge virtual names from the sidecar into
    // the physical listing at every level, including below an excluded parent.
    let mut virtual_children = BTreeMap::<String, BTreeSet<String>>::new();
    if let Some(metadata) = &metadata {
        for path in metadata.directories.keys() {
            let mut parent = Path::new(path.as_str());
            while let Some(name) = parent.file_name() {
                let dir = parent.parent().expect("relative child");
                virtual_children
                    .entry(dir.to_str().unwrap().to_owned())
                    .or_default()
                    .insert(name.to_str().unwrap().to_owned());
                parent = dir;
            }
        }
    }
    let mut scanner = Scanner {
        metadata,
        virtual_children,
        inspect,
        hash,
        emit,
    };
    scanner.walk("", root)?;
    Ok(format!("{:x}", scanner.hash.finalize()))
}

struct Scanner<F> {
    metadata: Option<DirectoryMetadata>,
    virtual_children: BTreeMap<String, BTreeSet<String>>,
    inspect: bool,
    hash: Sha256,
    emit: F,
}

impl<F: FnMut(&str, Item)> Scanner<F> {
    fn walk(&mut self, relative: &str, file: Option<File>) -> io::Result<()> {
        let Some(file) = file else {
            return self.directory(relative, None, None);
        };
        let stat = file.metadata()?;
        let raw_mode = stat.mode() & 0o7777;
        if stat.is_dir() {
            return self.directory(relative, Some(file), Some(raw_mode));
        }
        if self
            .metadata
            .as_ref()
            .is_some_and(|m| m.excluded.contains(relative))
        {
            self.record(("excluded", relative, stat.mode()))?;
        } else if stat.is_file() {
            let bytes = if self.inspect {
                Vec::new()
            } else {
                fs::read(fd_path(&file))?
            };
            self.record(("file", relative, raw_mode, sha256(&bytes)))?;
            let mode = self
                .metadata
                .as_ref()
                .and_then(|m| m.files.get(relative))
                .copied()
                .unwrap_or(raw_mode);
            (self.emit)(relative, Item::File(mode, bytes));
        } else if stat.is_symlink() {
            let target = readlinkat(&file, "")?
                .into_string()
                .map_err(|_| io::Error::other("symlink target must be UTF-8"))?;
            self.record(("link", relative, &target))?;
            (self.emit)(relative, Item::Symlink(target));
        } else {
            return Err(io::Error::other("unsupported source entry type"));
        }
        Ok(())
    }

    fn directory(
        &mut self,
        relative: &str,
        file: Option<File>,
        raw_mode: Option<u32>,
    ) -> io::Result<()> {
        self.record(("dir", relative, raw_mode))?;
        let metadata = self.metadata.as_ref();
        if !metadata.is_some_and(|m| m.excluded.contains(relative)) {
            let mode = metadata
                .and_then(|m| m.directories.get(relative))
                .copied()
                .or(raw_mode);
            if mode.is_none() && !(self.inspect && relative.is_empty()) {
                return Err(io::Error::other(format!(
                    "missing directory mode for virtual ancestor {relative:?}"
                )));
            }
            (self.emit)(relative, Item::Directory(mode));
        }
        let mut children = BTreeMap::new();
        if let Some(names) = self.virtual_children.remove(relative) {
            children.extend(names.into_iter().map(|name| (name, false)));
        }
        if let Some(dir) = &file {
            for entry in fs::read_dir(fd_path(dir))? {
                let name = entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| io::Error::other("tree entry name must be UTF-8"))?;
                children.insert(name, true);
            }
        }
        for (name, physical) in children {
            let child = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            let fd = if physical {
                Some(File::from(openat(
                    file.as_ref().expect("physical parent"),
                    name.as_str(),
                    FLAGS,
                    Mode::empty(),
                )?))
            } else {
                None
            };
            self.walk(&child, fd)
                .map_err(|error| io::Error::new(error.kind(), format!("{name}: {error}")))?;
        }
        Ok(())
    }

    fn record(&mut self, entry: impl Serialize) -> io::Result<()> {
        self.hash.update(serde_json::to_vec(&entry)?);
        Ok(())
    }
}
