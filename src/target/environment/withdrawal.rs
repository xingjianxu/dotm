use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bundle::sha256;
use crate::state::WithdrawalRecords;
use crate::target::actions::{PendingAction, identity};
use crate::target::resolve::ResolvedResource;
use crate::target::{
    DesiredKind, DesiredResource, Issue, Plan, ResourceKind, TargetUser, descriptor_path,
    open_regular, systemd, withdrawal,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Artifact {
    Snapshot,
    Assignments,
    UnitDropIn,
    UnitValues,
    PamSession,
    PamValues,
}

impl Artifact {
    fn neutral(self) -> &'static [u8] {
        match self {
            Self::Snapshot => br#"{"version":1,"vars":{}}"#,
            Self::PamSession => {
                b"session optional pam_env.so conffile=/dev/null readenv=0 user_readenv=0\n"
            }
            Self::Assignments | Self::UnitDropIn | Self::UnitValues | Self::PamValues => b"",
        }
    }

    pub(crate) fn cleanup_order(self) -> u8 {
        match self {
            Self::UnitDropIn => 0,
            Self::PamSession => 3,
            Self::Snapshot | Self::Assignments | Self::UnitValues | Self::PamValues => 4,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Published {
    pub(crate) artifact: Artifact,
    digest: String,
    account: Option<String>,
}

impl Published {
    pub(crate) fn new(artifact: Artifact, resource: &DesiredResource) -> Self {
        let DesiredKind::File {
            content: Some(bytes),
        } = &resource.kind
        else {
            unreachable!("generated environment files have content")
        };
        Self {
            artifact,
            digest: sha256(bytes),
            account: resource.user.as_ref().map(|user| user.name.clone()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub(crate) publication: Published,
    identity: String,
}

impl Pending {
    pub(crate) fn new(publication: Published, staged: &std::fs::File) -> io::Result<Self> {
        let identity = serde_json::to_string(&identity::Identity::from_file(staged)?)
            .map_err(io::Error::other)?;
        Ok(Self {
            publication,
            identity,
        })
    }
}

#[derive(Default)]
pub(crate) struct History {
    pub(crate) published: Option<Published>,
    pub(crate) pending: Option<Pending>,
}

impl History {
    fn actual(&self, path: &Path) -> io::Result<Option<&Published>> {
        if let Some(pending) = &self.pending
            && identity::published(path, &pending.identity)?
        {
            return Ok(Some(&pending.publication));
        }
        Ok(self.published.as_ref())
    }
}

pub(in crate::target) fn plan(
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    history: &WithdrawalRecords,
    pending: &[PendingAction],
    report: &mut Plan,
) -> BTreeSet<PathBuf> {
    // A new account's real home and generated resources are determined after creation.
    if !report.deferred_resources.is_empty() {
        return BTreeSet::new();
    }
    for (path, attrs) in &history.previous {
        if !desired.contains_key(path)
            && !history.environment_files.contains_key(path)
            && attrs.content_sha256.is_some()
            && !attrs.environment_origin_recorded
            && looks_like_old_artifact(path)
            && !matches!(withdrawal::observe(path), Ok(None))
        {
            report.incomplete(Issue::at(path, "environment", "generated ownership was not recorded; reapply the original environment declaration with this version before withdrawing it"), false);
        }
    }
    let outstanding_reload: BTreeSet<_> = pending
        .iter()
        .filter(|action| action.name == systemd::RELOAD_KEY)
        .map(|action| action.path.as_path())
        .collect();
    let mut excluded = BTreeSet::new();
    for (path, record) in &history.environment_files {
        if desired.contains_key(path) {
            continue;
        }
        let result = (|| {
            let Some(published) = record.actual(path)? else {
                return Ok(());
            };
            let Some(object) = withdrawal::observe(path)? else {
                // Also retire a staged publication with no normal managed row.
                report.retired.insert(path.clone(), ResourceKind::File);
                return Ok(());
            };
            let neutral = published.artifact.neutral();
            let neutral_digest = sha256(neutral);
            if published.digest == neutral_digest {
                if outstanding_reload.contains(path.as_path()) {
                    excluded.insert(path.clone());
                } else if checked_digest(path, &object).is_ok_and(|digest| digest == neutral_digest)
                {
                    report.inert_environment_files.insert(path.clone());
                }
                return Ok(());
            }
            if checked_digest(path, &object)? != published.digest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "generated environment file was edited locally; its current content was preserved",
                ));
            }
            let user = published
                .account
                .as_deref()
                .map(|name| {
                    TargetUser::lookup(name)?
                        .filter(|user| user.uid == object.metadata.uid())
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "owner of the generated environment file changed",
                            )
                        })
                })
                .transpose()?;
            report
                .environment_files
                .insert(path.clone(), published.artifact);
            report.neutral_environment_files.insert(
                path.clone(),
                (published.artifact, object.metadata_fingerprint()),
            );
            desired.insert(
                path.clone(),
                Some(ResolvedResource::Complete(DesiredResource {
                    path: path.clone(),
                    kind: DesiredKind::File {
                        content: Some(neutral.to_vec()),
                    },
                    mode: None,
                    uid: None,
                    gid: None,
                    user,
                    validate: None,
                    hidden_backup: false,
                    sources: BTreeMap::from([("type", Vec::new()), ("content", Vec::new())]),
                })),
            );
            Ok(())
        })();
        if let Err(error) = result {
            let issue = Issue::at(path, "environment", error.to_string());
            if error.kind() == io::ErrorKind::InvalidInput {
                report.errors.push(issue);
            } else {
                report.incomplete(issue, error.kind() == io::ErrorKind::PermissionDenied);
            }
        }
    }
    excluded
}

fn checked_digest(path: &Path, object: &withdrawal::Observed) -> io::Result<String> {
    if object.kind() != ResourceKind::File {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "generated environment path no longer contains a regular file",
        ));
    }
    let entry = descriptor_path(&object.parent).join(path.file_name().expect("observed path"));
    let mut bytes = Vec::new();
    open_regular(&entry)?.read_to_end(&mut bytes)?;
    Ok(sha256(&bytes))
}

fn looks_like_old_artifact(path: &Path) -> bool {
    let encoded_name = || {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.len() == 64
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            })
    };
    path == Path::new(super::SYSTEM_FILE)
        || path.ends_with(super::USER_FILE)
        || path == Path::new("/etc/environment.d/60-dotm-system.conf")
        || path.ends_with("environment.d/70-dotm-user.conf")
        || path == Path::new("/etc/pam.d/dotm-env-session")
        || path.starts_with(super::super::pam::DATA)
        || path
            .file_name()
            .is_some_and(|name| name == "60-dotm-environment.conf")
            && path
                .parent()
                .and_then(Path::extension)
                .is_some_and(|extension| extension == "d")
        || path.parent().is_some_and(|parent| {
            parent == systemd::Manager::system().unit_values_dir()
                || parent.ends_with(systemd::USER_UNIT_VALUES_SUBDIR)
        }) && encoded_name()
}
