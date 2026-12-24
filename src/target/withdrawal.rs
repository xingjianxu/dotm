use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Issue, Plan, ResourceKind, descriptor_path, open_parent, open_regular};
use crate::bundle::is_sha256;
use crate::state::WithdrawalRecords;

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Keep,
    Delete,
    Restore,
    Defer,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub path: PathBuf,
    pub action: Decision,
    pub fingerprint: String,
}

#[derive(Debug)]
pub struct Decisions {
    bundle_sha256: String,
    entries: Vec<Confirmation>,
}

impl Decisions {
    pub fn for_bundle(sha256: &str, mut entries: Vec<Confirmation>) -> Result<Self, &'static str> {
        if !is_sha256(sha256) {
            return Err("invalid bundle SHA-256 for deletion decisions");
        }
        for entry in &entries {
            if !valid_path(&entry.path) || !is_sha256(&entry.fingerprint) {
                return Err("invalid deletion path or fingerprint");
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        if entries
            .windows(2)
            .any(|entries| entries[0].path == entries[1].path)
        {
            return Err("duplicate deletion decision path");
        }
        Ok(Self {
            bundle_sha256: sha256.to_owned(),
            entries,
        })
    }

    pub fn entries(&self) -> &[Confirmation] {
        &self.entries
    }

    pub fn bundle_sha256(&self) -> &str {
        &self.bundle_sha256
    }

    pub(crate) fn get(&self, path: &Path) -> Option<&Confirmation> {
        self.entries
            .binary_search_by(|entry| entry.path.as_path().cmp(path))
            .ok()
            .map(|index| &self.entries[index])
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Candidate {
    pub path: PathBuf,
    pub kind: ResourceKind,
    pub fingerprint: String,
    pub locally_modified: Option<bool>,
    pub pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<OriginalCandidate>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct OriginalCandidate {
    pub id: String,
    pub owner: u32,
    pub manifest_digest: String,
    pub kind: Option<ResourceKind>,
    pub location: PathBuf,
    pub unavailable: Option<String>,
}

pub(crate) fn restore_fingerprint(fingerprint: &str, original: &OriginalCandidate) -> String {
    crate::bundle::sha256(
        format!(
            "dotm-restore-v1\0{fingerprint}\0{}\0{}\0{}",
            original.owner, original.id, original.manifest_digest
        )
        .as_bytes(),
    )
}

impl Candidate {
    pub(crate) fn fingerprint_for(&self, action: Decision) -> String {
        if matches!(action, Decision::Restore)
            && let Some(original) = &self.original
        {
            return restore_fingerprint(&self.fingerprint, original);
        }
        self.fingerprint.clone()
    }
}

impl Candidate {
    pub fn confirm(&self, action: Decision) -> Confirmation {
        Confirmation {
            path: self.path.clone(),
            action,
            fingerprint: self.fingerprint_for(action),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Kept,
    Deleted,
    Restored,
    Deferred,
    SkippedChanged,
    Failed,
}

impl Resolution {
    pub fn description(self) -> &'static str {
        match self {
            Self::Kept => "kept and no longer managed",
            Self::Deleted => "deleted",
            Self::Restored => "original restored",
            Self::Deferred => "deletion deferred",
            Self::SkippedChanged => "deletion skipped because the path changed after preflight",
            Self::Failed => "deletion failed",
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct PreviousAttributes {
    pub(crate) target_user: Option<String>,
    pub(crate) content_sha256: Option<String>,
    #[serde(default)]
    pub(crate) boot_managed: bool,
    #[serde(default)]
    pub(crate) environment_origin_recorded: bool,
    to: Option<PathBuf>,
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
}

pub(crate) struct Observed {
    pub parent: File,
    pub metadata: Metadata,
}

impl Observed {
    pub(crate) fn kind(&self) -> ResourceKind {
        ResourceKind::from_metadata(&self.metadata)
    }

    pub(crate) fn metadata_fingerprint(&self) -> String {
        metadata_fingerprint(&self.metadata)
    }

    pub(crate) fn confirmation_fingerprint(&self, path: &Path, bundle_sha256: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(b"dotm-withdrawal-v1\0");
        hash.update(bundle_sha256.as_bytes());
        hash.update(self.metadata_fingerprint().as_bytes());
        hash.update(path.as_os_str().as_encoded_bytes());
        format!("{:x}", hash.finalize())
    }
}

pub(crate) fn metadata_fingerprint(stat: &Metadata) -> String {
    // ctime detects data or attribute edits even if the user restores mtime.
    // Exclude atime so inspecting the candidate does not invalidate a confirmation.
    let mut hash = Sha256::new();
    hash.update(stat.dev().to_le_bytes());
    hash.update(stat.ino().to_le_bytes());
    hash.update(stat.mode().to_le_bytes());
    hash.update(stat.uid().to_le_bytes());
    hash.update(stat.gid().to_le_bytes());
    hash.update(stat.size().to_le_bytes());
    hash.update(stat.mtime().to_le_bytes());
    hash.update(stat.mtime_nsec().to_le_bytes());
    hash.update(stat.ctime().to_le_bytes());
    hash.update(stat.ctime_nsec().to_le_bytes());
    format!("{:x}", hash.finalize())
}

pub(crate) fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some()
        && !path.as_os_str().as_encoded_bytes().contains(&0)
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
        && !path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
}

pub(crate) fn observe(path: &Path) -> io::Result<Option<Observed>> {
    if !valid_path(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid managed path",
        ));
    }
    let Some(parent) = open_parent(path)? else {
        return Ok(None);
    };
    let entry = descriptor_path(&parent).join(path.file_name().expect("validated path"));
    match fs::symlink_metadata(entry) {
        Ok(metadata) => Ok(Some(Observed { parent, metadata })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn collect(
    plan: &mut Plan,
    declared: &BTreeSet<PathBuf>,
    managed: &crate::state::ManagedResources,
    records: Option<&WithdrawalRecords>,
    bundle_sha256: &str,
    key: &super::sensitive::TargetKey,
) {
    for (path, &managed_kind) in managed {
        if declared.contains(path) {
            continue;
        }
        if managed_kind == ResourceKind::Directory {
            plan.retired.insert(path.clone(), managed_kind);
            continue;
        }
        let pending = records.is_some_and(|records| records.pending.contains(path));
        match observe(path) {
            Ok(Some(observed))
                if matches!(observed.kind(), ResourceKind::File | ResourceKind::Symlink) =>
            {
                let locally_modified = if observed.kind() != managed_kind {
                    Some(true)
                } else {
                    records.and_then(|records| {
                        records
                            .fingerprints
                            .get(path)
                            .map(|baseline| baseline != &observed.metadata_fingerprint())
                            .or_else(|| {
                                records.previous.get(path).and_then(|previous| {
                                    changed(&observed, path.file_name()?, previous)
                                })
                            })
                    })
                };
                plan.delete_candidates.push(Candidate {
                    path: path.clone(),
                    kind: observed.kind(),
                    fingerprint: observed.confirmation_fingerprint(path, bundle_sha256),
                    locally_modified,
                    pending,
                    original: records.and_then(|records| records.originals.get(path)).map(
                        |original| {
                            let unavailable = if original.kind.is_none() {
                                None
                            } else {
                                original
                                    .availability(path, key)
                                    .err()
                                    .map(|error| error.to_string())
                            };
                            OriginalCandidate {
                                id: original.id.clone(),
                                owner: original.owner,
                                manifest_digest: original.manifest_digest.clone(),
                                kind: original.kind,
                                location: original.location(),
                                unavailable,
                            }
                        },
                    ),
                });
            }
            Ok(None) => {
                plan.retired.insert(path.clone(), managed_kind);
            }
            Ok(Some(_)) => {
                plan.changed_withdrawals.insert(path.clone(), managed_kind);
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidInput && valid_path(path) => {
                // A symlink or non-directory ancestor has replaced the old path.
                plan.changed_withdrawals.insert(path.clone(), managed_kind);
            }
            Err(error) => plan.incomplete(
                Issue::at(path, "withdrawal", error.to_string()),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
}

fn changed(observed: &Observed, name: &OsStr, previous: &PreviousAttributes) -> Option<bool> {
    let metadata = &observed.metadata;
    if previous
        .mode
        .is_some_and(|mode| mode != metadata.mode() & 0o7777)
        || previous.uid.is_some_and(|uid| uid != metadata.uid())
        || previous.gid.is_some_and(|gid| gid != metadata.gid())
    {
        return Some(true);
    }
    let entry = descriptor_path(&observed.parent).join(name);
    if let Some(to) = &previous.to {
        return Some(fs::read_link(entry).ok()?.as_os_str() != to.as_os_str());
    }
    let baseline = previous.content_sha256.as_ref()?;
    let mut file = open_regular(&entry).ok()?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).ok()?;
    Some(format!("{:x}", hash.finalize()) != *baseline)
}
