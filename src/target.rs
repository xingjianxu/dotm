use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use nix::libc::{O_NOFOLLOW, O_NONBLOCK};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::build::{ContentOrigin, FeatureCall};
use crate::bundle::VerifiedBundle;
use crate::state::ManagedResources;

mod resolve;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    File,
    Directory,
    Symlink,
    Other,
}

impl ResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
            Self::Other => "other",
        }
    }

    fn from_metadata(metadata: &Metadata) -> Self {
        if metadata.is_file() {
            Self::File
        } else if metadata.is_dir() {
            Self::Directory
        } else if metadata.is_symlink() {
            Self::Symlink
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Source {
    pub path: String,
    pub line: u64,
    pub feature_calls: Vec<FeatureCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_origin: Option<ContentOrigin>,
}

#[derive(Debug, Serialize)]
pub struct Issue {
    pub path: Option<PathBuf>,
    pub attribute: Option<&'static str>,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{}: ", path.display())?;
        }
        if let Some(attribute) = self.attribute {
            write!(f, "{attribute}: ")?;
        }
        f.write_str(&self.message)?;
        for source in &self.sources {
            write!(f, " [{}:{}]", source.path, source.line)?;
        }
        Ok(())
    }
}

impl Issue {
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            path: None,
            attribute: None,
            sources: Vec::new(),
            message: message.into(),
        }
    }

    fn at(path: &Path, attribute: &'static str, message: impl Into<String>) -> Self {
        Self {
            path: Some(path.to_owned()),
            attribute: Some(attribute),
            ..Self::message(message)
        }
    }
}

#[derive(Debug)]
pub enum DesiredKind {
    File { content: Option<Vec<u8>> },
    Directory,
    Symlink { to: PathBuf },
}

impl DesiredKind {
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::File { .. } => ResourceKind::File,
            Self::Directory => ResourceKind::Directory,
            Self::Symlink { .. } => ResourceKind::Symlink,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetUser {
    pub name: String,
    pub home: PathBuf,
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug)]
pub struct DesiredResource {
    pub path: PathBuf,
    pub kind: DesiredKind,
    pub user: Option<TargetUser>,
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub sources: BTreeMap<&'static str, Vec<Source>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Add,
    Update,
    TakeOver,
    Unchanged,
    ManagementUnknown,
}

#[derive(Debug, Serialize)]
pub struct Difference {
    pub attribute: &'static str,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug)]
pub struct ResourcePlan {
    pub desired: DesiredResource,
    pub existing: Option<ResourceKind>,
    /// Last recorded kind, if the path was previously taken over.
    pub managed: Option<ResourceKind>,
    pub change: Change,
    pub diff: Vec<Difference>,
    pub backup_path: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub resources: Vec<ResourcePlan>,
    pub incomplete_reasons: Vec<Issue>,
    pub errors: Vec<Issue>,
}

enum PlannedParent {
    NewDirectory,
    NonDirectory,
    Unresolved,
}

/// Compare a verified package to the target. Apply calls this again under its host lock
/// with a known managed snapshot. Pass `None` to retain partial filesystem findings if
/// the caller could not read managed state.
pub fn plan(bundle: &VerifiedBundle, managed: Option<&ManagedResources>) -> Plan {
    let mut report = Plan::default();
    let desired = resolve::resources(bundle, &mut report);
    // Also reserve paths whose declarations could not be resolved.
    let declared = desired.keys().cloned().collect();
    let mut parents = BTreeMap::new();
    for (path, resource) in desired {
        let Some(resource) = resource else {
            parents.insert(path, PlannedParent::Unresolved);
            continue;
        };
        let parent = path
            .ancestors()
            .skip(1)
            .find_map(|path| parents.get(path).map(|kind| (path, kind)));
        let beneath_new_directory = match parent {
            Some((parent, PlannedParent::NonDirectory)) => {
                report.errors.push(Issue::at(
                    &path,
                    "type",
                    format!("declared parent {} is not a directory", parent.display()),
                ));
                continue;
            }
            Some((parent, PlannedParent::Unresolved)) => {
                report.incomplete_reasons.push(Issue::at(
                    &path,
                    "filesystem",
                    format!("could not resolve declared parent {}", parent.display()),
                ));
                continue;
            }
            Some((_, PlannedParent::NewDirectory)) => true,
            None => false,
        };
        match compare(resource, &declared, managed, beneath_new_directory) {
            Ok(Ok(result)) => {
                match result.desired.kind {
                    DesiredKind::Directory if result.existing != Some(ResourceKind::Directory) => {
                        parents.insert(path, PlannedParent::NewDirectory);
                    }
                    DesiredKind::Directory => {}
                    _ => {
                        parents.insert(path, PlannedParent::NonDirectory);
                    }
                }
                report.resources.push(result);
            }
            Ok(Err(issue)) => {
                report.errors.push(issue);
                parents.insert(path, PlannedParent::Unresolved);
            }
            Err(error) => {
                report
                    .incomplete_reasons
                    .push(Issue::at(&path, "filesystem", error.to_string()));
                parents.insert(path, PlannedParent::Unresolved);
            }
        }
    }
    report
}

fn compare(
    resource: DesiredResource,
    declared: &BTreeSet<PathBuf>,
    managed: Option<&ManagedResources>,
    beneath_new_directory: bool,
) -> io::Result<Result<ResourcePlan, Issue>> {
    let path = &resource.path;
    let metadata = if beneath_new_directory {
        None
    } else {
        match fs::symlink_metadata(path) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }
    };
    let existing = metadata.as_ref().map(ResourceKind::from_metadata);
    let wanted = resource.kind.kind();
    if existing == Some(ResourceKind::Other)
        || (existing == Some(ResourceKind::Directory)
            && wanted != ResourceKind::Directory
            && fs::read_dir(path)?.next().transpose()?.is_some())
    {
        let mut issue = Issue::at(
            path,
            "type",
            if existing == Some(ResourceKind::Directory) {
                "refusing to replace a nonempty directory"
            } else {
                "refusing to replace a special filesystem object"
            },
        );
        issue.sources = resource.sources["type"].clone();
        return Ok(Err(issue));
    }

    let mut diff = Vec::new();
    if existing != Some(wanted) {
        diff.push(Difference {
            attribute: "type",
            before: json!(existing),
            after: json!(wanted),
        });
    }
    let known_management = managed.is_some();
    let managed = managed.and_then(|resources| resources.get(path)).copied();
    let unmanaged_file = existing == Some(ResourceKind::File)
        && known_management
        && managed != Some(ResourceKind::File);
    let mut backup_required = unmanaged_file && wanted != ResourceKind::File;
    if backup_required {
        // A later application would have to read this file before replacing it.
        open_regular(path)?;
    }
    match &resource.kind {
        DesiredKind::File {
            content: Some(after),
        } => {
            let before = if existing == Some(ResourceKind::File) {
                Some(read_regular(path)?)
            } else {
                None
            };
            if before.as_ref() != Some(after) {
                diff.push(Difference {
                    attribute: "content",
                    before: before
                        .as_deref()
                        .map(content_preview)
                        .unwrap_or(Value::Null),
                    after: content_preview(after),
                });
                backup_required = unmanaged_file;
            }
        }
        DesiredKind::File { content: None } if existing != Some(ResourceKind::File) => {
            let mut issue = Issue::at(
                path,
                "content",
                "creating or replacing a file requires content",
            );
            issue.sources = resource.sources["type"].clone();
            return Ok(Err(issue));
        }
        DesiredKind::Symlink { to } => {
            let before = if existing == Some(ResourceKind::Symlink) {
                Some(fs::read_link(path)?)
            } else {
                None
            };
            if before.as_deref().map(Path::as_os_str) != Some(to.as_os_str()) {
                diff.push(Difference {
                    attribute: "to",
                    before: json!(before.as_ref().map(|path| path.to_string_lossy())),
                    after: json!(to),
                });
            }
        }
        _ => {}
    }
    let comparable = metadata.as_ref().filter(|_| existing == Some(wanted));
    for (attribute, before, after) in [
        (
            "mode",
            comparable.map(|metadata| metadata.mode() & 0o7777),
            resource.mode,
        ),
        ("owner", comparable.map(MetadataExt::uid), resource.uid),
        ("group", comparable.map(MetadataExt::gid), resource.gid),
    ] {
        if let Some(after) = after
            && before != Some(after)
        {
            diff.push(Difference {
                attribute,
                before: json!(before),
                after: json!(after),
            });
        }
    }

    let change = if existing.is_none() {
        Change::Add
    } else if !diff.is_empty() {
        Change::Update
    } else if !known_management {
        Change::ManagementUnknown
    } else if managed == Some(wanted) {
        Change::Unchanged
    } else {
        Change::TakeOver
    };
    let backup_path = backup_required
        .then(|| first_backup_path(path, declared))
        .transpose()?;
    Ok(Ok(ResourcePlan {
        desired: resource,
        existing,
        managed,
        change,
        diff,
        backup_path,
    }))
}

fn open_regular(path: &Path) -> io::Result<fs::File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("file changed type during preview"));
    }
    Ok(file)
}

fn read_regular(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn content_preview(bytes: &[u8]) -> Value {
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.contains('\0')
        && bytes.len() <= 64 * 1024
    {
        return json!(text);
    }
    json!({ "size": bytes.len(), "sha256": format!("{:x}", Sha256::digest(bytes)) })
}

fn first_backup_path(path: &Path, declared: &BTreeSet<PathBuf>) -> io::Result<PathBuf> {
    for index in 0.. {
        let mut name = path.as_os_str().to_owned();
        name.push(if index == 0 {
            ".bak".to_owned()
        } else {
            format!(".bak.{index}")
        });
        let candidate = PathBuf::from(name);
        if declared.contains(&candidate) {
            continue;
        }
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}
