//! Expand a Ruby directory declaration and reproduce its input snapshot on cache lookup.
use std::collections::BTreeSet;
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

use super::Excludes;
use super::{
    ContentOrigin, Declaration, Evaluation, FileContent, FileData, Inputs, Priority,
    SourceLocation, call_locations,
};
use crate::bundle::sha256;

pub const TREE_DIRECTORY_MODE: u32 = 0o755;

pub fn tree_file_mode(worktree_mode: u32) -> u32 {
    if worktree_mode & 0o100 == 0 {
        0o644
    } else {
        0o755
    }
}

pub fn legacy_tree_path(source: &Path) -> PathBuf {
    let mut name = source.as_os_str().to_owned();
    name.push(".dotm-tree.json");
    name.into()
}

pub fn legacy_tree_error(path: &Path) -> io::Error {
    io::Error::other(format!(
        "{}: legacy directory metadata; migrate permissions to Ruby and empty directories to .keep",
        path.display()
    ))
}

fn inherited(value: Value) -> Value {
    if value.get("$dotm").is_some() {
        value
    } else {
        json!({"$dotm": "default", "value": value})
    }
}

fn valid_path(path: &str) -> bool {
    !path.contains('\0') && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct TreeInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    declaration: Option<usize>,
    source: String,
    location: SourceLocation,
    inspect: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    builtin: bool,
    digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exclude: Vec<String>,
    #[serde(skip)]
    modes: (Option<u32>, Option<u32>),
    #[serde(skip)]
    target: String,
}

impl Inputs {
    pub fn workspace_tree(
        &self,
        declaration: usize,
    ) -> Option<(&str, &SourceLocation, &str, &[String])> {
        self.trees
            .iter()
            .find(|tree| !tree.builtin && tree.declaration == Some(declaration))
            .map(|tree| {
                (
                    tree.source.as_str(),
                    &tree.location,
                    tree.target.as_str(),
                    tree.exclude.as_slice(),
                )
            })
    }

    pub fn workspace_trees(
        &self,
    ) -> impl Iterator<Item = (&str, &SourceLocation, &str, &[String])> {
        self.trees.iter().filter(|tree| !tree.builtin).map(|tree| {
            (
                tree.source.as_str(),
                &tree.location,
                tree.target.as_str(),
                tree.exclude.as_slice(),
            )
        })
    }

    /// Check that every entry used by a workspace tree declaration can be embedded.
    pub fn check_workspace_tree_entries(
        &self,
        workspace: &Path,
        mut require: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        for tree in self.trees.iter().filter(|tree| !tree.builtin) {
            let root = Path::new(&tree.source);
            let excludes = Excludes::new(&tree.exclude).map_err(io::Error::other)?;
            let mut checked = Ok(());
            scan(workspace, &tree.source, true, &excludes, |relative, _| {
                if checked.is_ok() {
                    checked = require(&root.join(relative));
                }
            })?;
            checked?;
        }
        Ok(())
    }

    pub(crate) fn sync_trees(&self) -> impl Iterator<Item = crate::sync::Tree> {
        self.trees
            .iter()
            .filter(|tree| !tree.builtin)
            .filter_map(|tree| {
                Some(crate::sync::Tree {
                    declaration: tree.declaration?,
                    exclude: tree.exclude.clone(),
                })
            })
    }

    /// Companion roots owned by active recursive declarations.
    pub fn directory_sources(&self) -> impl Iterator<Item = (&str, &SourceLocation)> {
        self.trees
            .iter()
            .map(|tree| (tree.source.as_str(), &tree.location))
    }
    pub fn workspace_directory_sources(&self) -> impl Iterator<Item = (&str, &SourceLocation)> {
        self.trees
            .iter()
            .filter(|tree| !tree.builtin)
            .map(|tree| (tree.source.as_str(), &tree.location))
    }

    pub fn directory_excludes(
        &self,
        path: &str,
        line: u64,
        source: &str,
        target: &str,
    ) -> impl Iterator<Item = &[String]> {
        self.trees
            .iter()
            .filter(move |tree| {
                tree.location.path == path
                    && tree.location.line == line
                    && tree.source == source
                    && tree.target == target
            })
            .map(|tree| tree.exclude.as_slice())
    }

    /// Evaluated root and regular-file permissions for a Ruby recursive declaration.
    pub fn directory_modes(
        &self,
        path: &str,
        line: u64,
    ) -> impl Iterator<Item = (Option<u32>, Option<u32>)> {
        self.trees
            .iter()
            .filter(move |tree| tree.location.path == path && tree.location.line == line)
            .map(|tree| tree.modes)
    }
}

impl TreeInput {
    pub(super) fn matches(&self, workspace: &Path) -> bool {
        // A built-in tree is covered by its definition's digest.
        self.builtin
            || Excludes::new(&self.exclude).is_ok_and(|exclude| {
                scan(workspace, &self.source, self.inspect, &exclude, |_, _| {})
                    .is_ok_and(|digest| digest == self.digest)
            })
    }
}

pub(super) fn expand(
    evaluation: &mut Evaluation,
    workspace: &Path,
    builtin_root: Option<&Path>,
    inspect: bool,
) -> io::Result<()> {
    for mut decl in std::mem::take(&mut evaluation.declarations) {
        if decl.kind != "directory_tree" {
            evaluation.declarations.push(decl);
            continue;
        }
        let [root, source, priority, builtin] = decl.arguments.as_slice() else {
            return Err(io::Error::other("invalid directory source declaration"));
        };
        let source = source
            .as_str()
            .ok_or_else(|| io::Error::other("invalid directory source"))?;
        let builtin = builtin
            .as_bool()
            .ok_or_else(|| io::Error::other("invalid directory source origin"))?;
        if !builtin && Path::new(source).starts_with(crate::config::WORKSPACE_CURRENT) {
            return Err(io::Error::other(format!(
                "{}:{}: directory source {source:?} is reserved for local runtime files",
                decl.source.path, decl.source.line
            )));
        }
        let resources = if builtin {
            builtin_root.ok_or_else(|| io::Error::other("missing built-in directory resources"))?
        } else {
            workspace
        };
        let priority: Priority = serde_json::from_value(priority.clone())?;
        let path = root
            .as_str()
            .or_else(|| root["value"].as_str())
            .ok_or_else(|| io::Error::other("invalid directory target"))?;
        let exclude: Vec<String> = decl
            .attributes
            .remove("exclude")
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let matcher = Excludes::new(&exclude).map_err(|error| {
            io::Error::other(format!(
                "{}:{}: {error}",
                decl.source.path, decl.source.line
            ))
        })?;
        // The pre-order walk emits the root directory first.
        let declaration = evaluation.declarations.len();
        let digest = scan(resources, source, inspect, &matcher, |relative, item| {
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
            let file_mode = attributes.remove("file_mode");
            attributes.retain(|key, value| {
                if matches!(key.as_str(), "owner" | "group")
                    || (relative.is_empty() && key == "mode")
                {
                    *value = inherited(std::mem::take(value));
                    true
                } else {
                    relative.is_empty()
                }
            });
            let (kind, content) = match item {
                Item::Directory => {
                    attributes
                        .entry("mode".to_owned())
                        .or_insert_with(|| inherited(TREE_DIRECTORY_MODE.into()));
                    ("directory", None)
                }
                Item::File(mode, bytes) => {
                    attributes.insert(
                        "mode".to_owned(),
                        inherited(file_mode.unwrap_or_else(|| mode.into())),
                    );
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
                module_origin: decl.module_origin.clone(),
                content,
            });
        })
        .map_err(|error| {
            let mut diagnostic = format!(
                "{}:{}: directory source {source:?}: {error}",
                decl.source.path, decl.source.line
            );
            let mut seen = BTreeSet::new();
            for site in call_locations(&decl.feature_calls, decl.module_origin.as_deref()) {
                if seen.insert((&site.path, site.line)) {
                    diagnostic.push_str(&format!("\n  called at {}:{}", site.path, site.line));
                }
            }
            io::Error::other(diagnostic)
        })?;
        let declared_mode = |name: &str| {
            let value = decl.attributes.get(name)?;
            value
                .get("value")
                .unwrap_or(value)
                .as_u64()?
                .try_into()
                .ok()
        };
        let modes = (declared_mode("mode"), declared_mode("file_mode"));
        evaluation.inputs.trees.push(TreeInput {
            declaration: Some(declaration),
            source: source.to_owned(),
            location: decl.source,
            inspect,
            builtin,
            digest,
            exclude,
            modes,
            target: path.to_owned(),
        });
    }
    Ok(())
}

enum Item {
    Directory,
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
    inspect: bool,
    exclude: &Excludes,
    emit: impl FnMut(&str, Item),
) -> io::Result<String> {
    let workspace = File::open(workspace)?;
    let legacy = legacy_tree_path(Path::new(source));
    if open_below(&workspace, legacy.to_str().expect("UTF-8 path"))?.is_some() {
        return Err(legacy_tree_error(&legacy));
    }
    let root = open_below(&workspace, source)?;
    if let Some(file) = &root {
        if !file.metadata()?.is_dir() {
            return Err(io::Error::other("source root must be a real directory"));
        }
    } else if !inspect {
        return Err(io::Error::other("missing directory source"));
    }
    let mut scanner = Scanner {
        inspect,
        hash: Sha256::new(),
        emit,
        exclude,
    };
    // Separate snapshots produced before directory metadata was removed.
    scanner.hash.update(b"ruby-directory-v1");
    scanner.walk("", root)?;
    Ok(format!("{:x}", scanner.hash.finalize()))
}

struct Scanner<'a, F> {
    exclude: &'a Excludes,
    inspect: bool,
    hash: Sha256,
    emit: F,
}

impl<F: FnMut(&str, Item)> Scanner<'_, F> {
    fn walk(&mut self, relative: &str, file: Option<File>) -> io::Result<()> {
        let Some(file) = file else {
            return self.directory(relative, None);
        };
        let stat = file.metadata()?;
        if stat.is_dir() {
            self.directory(relative, Some(file))
        } else if stat.is_file() {
            if Path::new(relative)
                .file_name()
                .is_some_and(|name| name == ".keep")
                && stat.len() == 0
            {
                return self.record(("keep", relative));
            }
            let bytes = if self.inspect {
                Vec::new()
            } else {
                fs::read(fd_path(&file))?
            };
            let mode = tree_file_mode(stat.mode());
            self.record(("file", relative, mode, sha256(&bytes)))?;
            (self.emit)(relative, Item::File(mode, bytes));
            Ok(())
        } else if stat.is_symlink() {
            let target = readlinkat(&file, "")?
                .into_string()
                .map_err(|_| io::Error::other("symlink target must be UTF-8"))?;
            self.record(("link", relative, &target))?;
            (self.emit)(relative, Item::Symlink(target));
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "{relative}: unsupported source entry type"
            )))
        }
    }

    fn directory(&mut self, relative: &str, file: Option<File>) -> io::Result<()> {
        self.record(("dir", relative, file.is_some()))?;
        (self.emit)(relative, Item::Directory);
        let Some(dir) = file else { return Ok(()) };
        let mut names = BTreeSet::new();
        for entry in fs::read_dir(fd_path(&dir))? {
            names.insert(entry?.file_name());
        }
        for name in names {
            let child = Path::new(relative).join(&name);
            if self.exclude.matches(&child) {
                continue;
            }
            let name = name
                .to_str()
                .ok_or_else(|| io::Error::other("directory entry name must be UTF-8"))?;
            let child = if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            };
            let fd = openat(&dir, name, FLAGS, Mode::empty())
                .map_err(|error| io::Error::other(format!("{child}: {error}")))?;
            self.walk(&child, Some(File::from(fd)))?;
        }
        Ok(())
    }

    fn record(&mut self, entry: impl Serialize) -> io::Result<()> {
        self.hash.update(serde_json::to_vec(&entry)?);
        Ok(())
    }
}
