use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::accounts::{read_local_account, read_passwd};
use super::actions::identity::{self, Identity};
use super::resolve::{ResolvedResource, source};
use super::withdrawal::{self, Candidate, Observed};
use super::{DesiredKind, DesiredResource, Issue, Plan, PreflightObject, ResourceKind, Source};
use crate::build::Declaration;
use crate::bundle::{ACCOUNT_SUDOERS, BlobContent, VerifiedBundle, sha256};
use crate::state::WithdrawalRecords;

pub const DROPIN: &str = "/etc/sudoers.d/50-dotm-account-sudo";
pub(crate) const DELETION_PREFIX: &str = ".dotm-delete-account-sudoers-";
const MODE: u32 = 0o440;

pub(super) enum PolicyPath {
    Unmanaged,
    Reserved,
    Active(PreflightObject, Publication),
}

#[derive(Debug)]
pub(crate) struct Publication {
    pub(crate) previous_digest: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Pending {
    pub(crate) digest: String,
    identity: String,
}

impl Pending {
    pub(crate) fn new(staged: &File, digest: String) -> io::Result<Self> {
        let identity =
            serde_json::to_string(&Identity::from_file(staged)?).map_err(io::Error::other)?;
        Ok(Self { digest, identity })
    }
}

pub(crate) struct History {
    pub(crate) published: Option<String>,
    pub(crate) pending: Option<Pending>,
}

impl History {
    fn check(&self, path: &Path, observed: &Observed) -> io::Result<String> {
        let digest = match &self.pending {
            Some(pending) if identity::published(path, &pending.identity)? => {
                Some(pending.digest.as_str())
            }
            _ => self.published.as_deref(),
        };
        let metadata = &observed.metadata;
        let actual = observed.metadata_fingerprint();
        if observed.kind() != ResourceKind::File
            || metadata.uid() != 0
            || metadata.gid() != 0
            || metadata.mode() & 0o7777 != MODE
            || metadata.nlink() != 1
        {
            return Err(modified());
        }
        let entry = super::descriptor_path(&observed.parent).join(path.file_name().unwrap());
        let mut file = super::open_regular(&entry)?;
        if withdrawal::metadata_fingerprint(&file.metadata()?) != actual {
            return Err(modified());
        }
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        let current_digest = format!("{:x}", hash.finalize());
        if digest != Some(current_digest.as_str())
            || withdrawal::metadata_fingerprint(&std::fs::symlink_metadata(entry)?) != actual
        {
            return Err(modified());
        }
        Ok(current_digest)
    }
}

fn modified() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "generated sudoers drop-in was modified locally; current entry preserved",
    )
}

fn declaration(bundle: &VerifiedBundle) -> Option<&Declaration<BlobContent>> {
    bundle
        .manifest
        .declarations
        .iter()
        .find(|declaration| declaration.kind == ACCOUNT_SUDOERS)
}

fn check_accounts(
    policy: &Declaration<BlobContent>,
    planned_creation: impl Fn(&str) -> bool,
) -> io::Result<()> {
    let passwd = read_passwd()?;
    for name in &policy.arguments {
        let name = name.as_str().expect("verified sudo username");
        let invalid = |detail| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("account {name:?}: {detail}"),
            )
        };
        let local = read_local_account(&passwd, name)
            .map_err(|error| io::Error::new(error.kind(), format!("account {name:?}: {error}")))?;
        match local {
            Some(local) if local.uid == 0 => {
                return Err(invalid("UID 0 cannot receive generated sudo rules"));
            }
            Some(local)
                if passwd
                    .iter()
                    .any(|other| other.uid == local.uid && other.name != name) =>
            {
                return Err(invalid("UID is shared with another local account"));
            }
            Some(_) => {}
            None if planned_creation(name) => {}
            None => return Err(invalid("required local account is missing")),
        }
    }
    Ok(())
}

pub(crate) fn check_live_accounts(bundle: &VerifiedBundle) -> io::Result<()> {
    let policy = declaration(bundle).expect("generated sudo resource has a declaration");
    check_accounts(policy, |_| false)
}

pub(super) fn resources(
    bundle: &VerifiedBundle,
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    state: Option<&WithdrawalRecords>,
    report: &mut Plan,
) -> PolicyPath {
    let policy = declaration(bundle);
    let history = state.and_then(|records| records.account_sudoers.as_ref());
    if policy.is_none() && history.is_none() {
        return PolicyPath::Unmanaged;
    }
    let path = Path::new(DROPIN);
    let sources: Vec<_> = policy.iter().map(|policy| source(policy, None)).collect();
    let issue = |message| Issue {
        sources: sources.clone(),
        ..Issue::at(path, ACCOUNT_SUDOERS, message)
    };
    if desired.contains_key(path) {
        report.errors.push(issue(
            "path is reserved for account sudo rules while they are managed".into(),
        ));
        return PolicyPath::Reserved;
    }
    let inspected = (|| {
        let entry = withdrawal::observe(path)?;
        let previous_digest = if let Some(observed) = &entry {
            if state.is_none() {
                return Err(io::Error::new(
                    if geteuid().is_root() {
                        io::ErrorKind::Other
                    } else {
                        io::ErrorKind::PermissionDenied
                    },
                    "managed state is required to verify ownership of the sudoers drop-in",
                ));
            }
            let history = history.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "refusing to take over an unmanaged sudoers drop-in",
                )
            })?;
            Some(history.check(path, observed)?)
        } else {
            None
        };
        Ok::<_, io::Error>((entry, previous_digest))
    })();
    let (observed, previous_digest) = match inspected {
        Ok(observed) => observed,
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            report.errors.push(issue(error.to_string()));
            return PolicyPath::Reserved;
        }
        Err(error) => {
            report.incomplete(
                issue(error.to_string()),
                error.kind() == io::ErrorKind::PermissionDenied,
            );
            return PolicyPath::Reserved;
        }
    };
    let Some(policy) = policy else {
        if let Some(observed) = observed {
            report.automatic_withdrawals.push(Candidate {
                path: path.to_owned(),
                kind: ResourceKind::File,
                fingerprint: observed.confirmation_fingerprint(path, bundle.sha256()),
                locally_modified: Some(false),
                pending: false,
                original: None,
            });
        } else {
            report.account_sudoers_missing = true;
        }
        return PolicyPath::Reserved;
    };
    if let Err(error) = check_accounts(policy, |name| {
        report
            .accounts
            .iter()
            .any(|account| account.create && account.name == name)
    }) {
        if error.kind() == io::ErrorKind::InvalidInput {
            report.errors.push(issue(error.to_string()));
        } else {
            report.incomplete(
                issue(error.to_string()),
                error.kind() == io::ErrorKind::PermissionDenied,
            );
        }
        return PolicyPath::Reserved;
    }
    let mut contents = String::from("# Managed by dotm (account sudo)\n");
    for name in &policy.arguments {
        contents.push_str(name.as_str().expect("verified sudo username"));
        contents.push_str(" ALL=(ALL:ALL) NOPASSWD: ALL\n");
    }
    let parent = path.parent().expect("absolute sudoers path");
    if !desired.contains_key(parent) {
        match withdrawal::observe(parent) {
            Ok(None) => insert(
                desired,
                parent,
                DesiredKind::Directory,
                0o750,
                None,
                &sources,
            ),
            Ok(Some(observed)) if observed.kind() == ResourceKind::Directory => {}
            Ok(Some(_)) => {
                report
                    .errors
                    .push(issue("sudoers drop-in parent must be a directory".into()));
                return PolicyPath::Reserved;
            }
            Err(error) => {
                report.incomplete(
                    issue(error.to_string()),
                    error.kind() == io::ErrorKind::PermissionDenied,
                );
                return PolicyPath::Reserved;
            }
        }
    }
    insert(
        desired,
        path,
        DesiredKind::File {
            content: Some(contents.into_bytes()),
        },
        MODE,
        Some(vec!["/usr/bin/visudo".into(), "-cf".into(), "%s".into()]),
        &sources,
    );
    PolicyPath::Active(
        match observed {
            Some(observed) => PreflightObject::Other {
                kind: ResourceKind::File,
                fingerprint: observed.metadata_fingerprint(),
            },
            None => PreflightObject::Missing,
        },
        Publication { previous_digest },
    )
}

fn insert(
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    path: &Path,
    kind: DesiredKind,
    mode: u32,
    validate: Option<Vec<String>>,
    sources: &[Source],
) {
    desired.insert(
        path.to_owned(),
        Some(ResolvedResource::Complete(DesiredResource {
            path: path.to_owned(),
            kind,
            mode: Some(mode),
            uid: Some(0),
            gid: Some(0),
            user: None,
            validate,
            hidden_backup: false,
            sources: BTreeMap::from([("type", sources.to_vec())]),
        })),
    );
}

pub(crate) fn desired_digest(resource: &DesiredResource) -> String {
    sha256(
        resource
            .kind
            .file_contents()
            .expect("generated sudoers content"),
    )
}
