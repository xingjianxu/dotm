use environment::withdrawal::Artifact;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::ops::Bound::{Included, Unbounded};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use nix::fcntl::{OFlag, open, openat};
use nix::libc::{O_DIRECTORY, O_NOFOLLOW};
use nix::sys::stat::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::build::{ContentOrigin, FeatureCall, ModuleOrigin, call_locations};
use crate::bundle::VerifiedBundle;
use crate::config::MachineSettings;
use crate::state::{ManagedResources, ManagedSnapshot};

pub(crate) mod account_sudoers;
pub(crate) mod accounts;
pub mod actions;
pub(crate) mod boot;
pub(crate) mod disks;
pub mod environment;
pub mod inspect;
pub(crate) mod login_shells;
pub(crate) mod package_config;
pub(crate) mod packages;
pub(crate) mod pam;
mod resolve;
pub(crate) mod sensitive;
pub mod sync;
pub mod systemd;
pub(crate) mod sysusers;
pub mod withdrawal;

pub use account_sudoers::DROPIN as ACCOUNT_SUDOERS_DROPIN;
pub use accounts::{
    AccountAttributePlan, AccountCreationPlan, AccountPlan, AccountResult, DeferredResource,
    LingerPlan,
};
pub use boot::native_boot_conflicts;
pub(crate) use disks::DiskDirectoryTask;
pub use disks::first_boot::run as run_disk_directory_initialization;
pub use disks::{
    DiskProvisionBinding, DiskProvisionPartition, DiskReport, FSTAB as DISKS_FSTAB_PATH,
    RemountCandidate, RemountMode, RemountPolicy, RemountResult, RemountStatus,
};
pub use login_shells::{LoginShellOperation, LoginShellPlan};
pub use packages::PackagePlan;
pub(crate) use resolve::check_resource_declarations;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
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

    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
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
    pub module_origin: Option<Box<ModuleOrigin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_origin: Option<ContentOrigin>,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.path, self.line)?;
        let mut seen = BTreeSet::new();
        for site in call_locations(&self.feature_calls, self.module_origin.as_deref()) {
            if seen.insert((&site.path, site.line)) {
                write!(f, " (called at {}:{})", site.path, site.line)?;
            }
        }
        Ok(())
    }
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
            write!(f, " [{source}]")?;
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

    pub(crate) fn at(path: &Path, attribute: &'static str, message: impl Into<String>) -> Self {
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
    Sensitive(sensitive::SensitiveFile),
    Directory,
    Symlink { to: PathBuf },
}

impl DesiredKind {
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::File { .. } | Self::Sensitive(_) => ResourceKind::File,
            Self::Directory => ResourceKind::Directory,
            Self::Symlink { .. } => ResourceKind::Symlink,
        }
    }

    pub(crate) fn file_contents(&self) -> Option<&[u8]> {
        match self {
            Self::File { content } => content.as_deref(),
            Self::Sensitive(contents) => Some(contents.bytes()),
            _ => None,
        }
    }

    pub fn is_sensitive(&self) -> bool {
        matches!(self, Self::Sensitive(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
    pub validate: Option<Vec<String>>,
    pub(crate) hidden_backup: bool,
    pub sources: BTreeMap<&'static str, Vec<Source>>,
}

impl DesiredResource {
    pub(crate) fn new_entry_gid(&self) -> Option<u32> {
        self.gid.or_else(|| self.user.as_ref().map(|user| user.gid))
    }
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

/// Compare only requested POSIX metadata attributes.
fn attribute_differences(
    metadata: Option<&Metadata>,
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
) -> impl Iterator<Item = Difference> {
    [
        ("mode", metadata.map(|entry| entry.mode() & 0o7777), mode),
        ("owner", metadata.map(MetadataExt::uid), uid),
        ("group", metadata.map(MetadataExt::gid), gid),
    ]
    .into_iter()
    .filter_map(|(attribute, before, after)| {
        after
            .filter(|&after| before != Some(after))
            .map(|after| Difference {
                attribute,
                before: json!(before),
                after: json!(after),
            })
    })
}

#[derive(Debug)]
pub struct ResourcePlan {
    pub desired: DesiredResource,
    pub existing: Option<ResourceKind>,
    /// Last recorded kind, if the path was previously taken over.
    pub managed: Option<ResourceKind>,
    pub change: Change,
    pub diff: Vec<Difference>,
    pub overwrites_local_changes: bool,
    pub(crate) preflight_object: Option<PreflightObject>,
    pub(crate) boot_mount: Option<u64>,
    pub backup_path: Option<PathBuf>,
    pub(crate) preserve_original: bool,
    pub(crate) backup_recipient: Option<String>,
}

#[derive(Debug)]
pub(crate) enum PreflightObject {
    Missing,
    File(sync::ContentDigest),
    PackageFile {
        fingerprint: String,
        force_backup: bool,
    },
    Other {
        kind: ResourceKind,
        fingerprint: String,
    },
}

impl PreflightObject {
    pub(crate) fn same_package_config_observation(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Missing, Self::Missing) => true,
            (
                Self::PackageFile {
                    fingerprint: before,
                    ..
                },
                Self::PackageFile {
                    fingerprint: after, ..
                },
            ) => before == after,
            (
                Self::Other {
                    kind: before_kind,
                    fingerprint: before,
                },
                Self::Other {
                    kind: after_kind,
                    fingerprint: after,
                },
            ) => before_kind == after_kind && before == after,
            _ => false,
        }
    }
}

impl ResourcePlan {
    pub fn saves_original(&self) -> bool {
        self.preserve_original
    }

    pub fn encrypted_backup(&self) -> bool {
        self.backup_recipient.is_some()
    }
}

#[derive(Debug, Default)]
pub struct Plan {
    pub(crate) installing: bool,
    pub(crate) boot: Option<boot::BootPlan>,
    pub(crate) disks: Option<disks::DisksPlan>,
    pub(crate) disk_directories: disks::DirectoryPlan,
    pub(crate) installed_disks: Vec<disks::ManagedEntry>,
    pub(crate) installed_package_groups: Option<crate::state::PackageGroups>,
    pub packages: PackagePlan,
    pub accounts: Vec<AccountPlan>,
    pub(crate) sysuser_files: BTreeSet<PathBuf>,
    pub(crate) deferred_early_watches: Vec<actions::EarlyWatch>,
    pub(crate) package_config_files: BTreeSet<PathBuf>,
    pub(crate) package_configs: BTreeMap<PathBuf, package_config::Plan>,
    account_deferred_package_configs: Vec<ResourcePlan>,
    pub login_shells: Vec<LoginShellPlan>,
    pub(crate) login_shell_recovery: BTreeMap<String, login_shells::Recovery>,
    pub actions: Vec<actions::Action>,
    pub systemd_units: Vec<systemd::Unit>,
    pub environment: Vec<environment::EnvironmentPlan>,
    pub(crate) environment_files: BTreeMap<PathBuf, environment::withdrawal::Artifact>,
    pub(crate) neutral_environment_files:
        BTreeMap<PathBuf, (environment::withdrawal::Artifact, String)>,
    pub(crate) inert_environment_files: BTreeSet<PathBuf>,
    pub(crate) pam_retired: BTreeSet<PathBuf>,
    pub(crate) pam_edits: BTreeMap<PathBuf, pam::Edit>,
    sync_declarations: BTreeMap<PathBuf, resolve::Origin>,
    pub pam_login: Option<&'static str>,
    pub deferred_resources: Vec<DeferredResource>,
    pub resources: Vec<ResourcePlan>,
    pub delete_candidates: Vec<withdrawal::Candidate>,
    pub automatic_withdrawals: Vec<withdrawal::Candidate>,
    pub(crate) account_sudoers: Option<account_sudoers::Publication>,
    pub(crate) account_sudoers_missing: bool,
    pub(crate) retired: ManagedResources,
    pub(crate) changed_withdrawals: ManagedResources,
    pub incomplete_reasons: Vec<Issue>,
    pub errors: Vec<Issue>,
    permission_blockers: usize,
}

impl Plan {
    pub fn disk_report(&self) -> Option<DiskReport<'_>> {
        self.disks
            .as_ref()
            .map(|plan| plan.report(&self.disk_directories))
            .or_else(|| DiskReport::installation(&self.disk_directories))
    }

    pub fn remount_candidates(&self) -> &[RemountCandidate] {
        self.disks
            .as_ref()
            .map_or(&[], |disks| disks.remounts.as_slice())
    }

    pub fn preview_packages(
        &mut self,
        bundle: &VerifiedBundle,
        machine: &crate::config::MachineSettings,
    ) {
        packages::plan(bundle, machine, self, false);
        self.finalize_package_configs(true);
        if self.packages.is_empty() {
            accounts::validate_groups(self);
            login_shells::validate_paths(self);
        }
    }

    pub fn package_config_attributes_deferred(&self, path: &Path) -> bool {
        self.package_configs
            .get(path)
            .is_some_and(|plan| plan.waiting)
    }

    pub fn package_config_attributes_source(&self, path: &Path) -> Option<&str> {
        self.package_configs
            .get(path)
            .and_then(package_config::Plan::attributes_source)
    }

    pub(crate) fn original_package_config(&self, path: &Path) -> Option<&ResourcePlan> {
        self.resources
            .iter()
            .chain(&self.account_deferred_package_configs)
            .find(|resource| resource.desired.path == path)
    }

    pub(crate) fn finalize_package_configs(&mut self, before_packages: bool) {
        if before_packages {
            // Account resolution normally hides pending files. Keep the original
            // observation and conditional backup when their package is also
            // going to run before the account database is refreshed.
            self.resources
                .extend(
                    self.account_deferred_package_configs
                        .extract_if(.., |resource| {
                            self.package_configs[&resource.desired.path]
                                .will_install_package(&self.packages)
                        }),
                );
        }
        for resource in &mut self.resources {
            if let Some(config) = self.package_configs.get_mut(&resource.desired.path)
                && let Err(issue) = config.finalize(
                    resource,
                    before_packages.then_some(&self.packages),
                    self.installing,
                )
            {
                self.incomplete_reasons.push(issue);
            }
        }
    }

    pub(crate) fn incomplete(&mut self, issue: Issue, permission_denied: bool) {
        self.permission_blockers += usize::from(permission_denied);
        self.incomplete_reasons.push(issue);
    }

    pub fn needs_privilege(&self) -> bool {
        self.errors.is_empty()
            && self.permission_blockers != 0
            && self.permission_blockers == self.incomplete_reasons.len()
    }
}

enum PlannedParent {
    NewDirectory,
    NonDirectory,
    Unresolved { permission_denied: bool },
}

struct Comparison {
    resource: Option<ResourcePlan>,
    existing: Option<ResourceKind>,
    directory_possible: bool,
    kind: Option<ResourceKind>,
}

struct ObservedPath {
    parent: Option<fs::File>,
    lookup: Option<PathBuf>,
    metadata: Option<Metadata>,
}

impl ObservedPath {
    fn kind(&self) -> Option<ResourceKind> {
        self.metadata.as_ref().map(ResourceKind::from_metadata)
    }
}

/// Compare a verified package to the target. Apply calls this again under its host lock
/// with a known managed snapshot. Pass `None` to retain partial filesystem findings if
/// the caller could not read managed state.
pub fn plan(bundle: &VerifiedBundle, managed: Option<&ManagedResources>) -> Plan {
    let mut plan = plan_resources(
        bundle,
        &sensitive::TargetKey::default(),
        managed,
        None,
        false,
    );
    plan.finalize_package_configs(false);
    plan
}

pub fn plan_with_snapshot(
    bundle: &VerifiedBundle,
    _machine: &MachineSettings,
    managed: Option<&ManagedSnapshot>,
) -> Plan {
    plan_with_snapshot_and_key(bundle, managed, &sensitive::TargetKey::default(), false)
}

pub(crate) fn plan_with_snapshot_and_key(
    bundle: &VerifiedBundle,
    managed: Option<&ManagedSnapshot>,
    key: &sensitive::TargetKey,
    installing: bool,
) -> Plan {
    let mut plan = plan_resources(bundle, key, None, managed, installing);
    plan.installed_package_groups = managed
        .and_then(|snapshot| snapshot.installed_packages.as_ref())
        .filter(|installed| installed.bundle_sha256 == bundle.sha256())
        .map(|installed| installed.groups.clone());
    plan
}

pub(crate) fn resolve_bootstrap_package_config(
    bundle: &VerifiedBundle,
    key: &sensitive::TargetKey,
    path: &Path,
) -> Result<DesiredResource, Issue> {
    let mut report = Plan::default();
    let mut resources =
        resolve::resources_filtered(bundle, key, &mut report, |candidate, _| candidate == path);
    if let Some(issue) = report
        .errors
        .pop()
        .or_else(|| report.incomplete_reasons.pop())
    {
        return Err(issue);
    }
    if let Some(issue) = report
        .package_configs
        .get_mut(path)
        .and_then(|plan| plan.missing_accounts.pop())
    {
        return Err(issue);
    }
    match resources.remove(path).flatten() {
        Some(resolve::ResolvedResource::Complete(resource)) => Ok(resource),
        _ => Err(Issue::at(
            path,
            "package_config",
            "could not resolve bootstrap configuration; rerun dotm plan",
        )),
    }
}

fn plan_resources(
    bundle: &VerifiedBundle,
    key: &sensitive::TargetKey,
    resources: Option<&ManagedResources>,
    snapshot: Option<&ManagedSnapshot>,
    installing: bool,
) -> Plan {
    let managed = snapshot.map(|snapshot| &snapshot.resources).or(resources);
    let withdrawals = snapshot.map(|snapshot| &snapshot.withdrawals);
    let baselines = snapshot.map(|snapshot| &snapshot.sync_baselines);
    let pending_actions = snapshot
        .filter(|_| !installing)
        .map(|snapshot| snapshot.pending_actions.as_slice())
        .unwrap_or_default();
    let login_shell_state = snapshot.map(|snapshot| &snapshot.login_shells);
    let mut report = Plan {
        installing,
        ..Plan::default()
    };
    if !installing && packages::declares_builtin_paru(&bundle.manifest.declarations) {
        report.package_config_files =
            BTreeSet::from([packages::PACMAN_CONF.into(), packages::PARU_CONF.into()]);
    }
    accounts::plan(bundle, &mut report);
    sysusers::plan(bundle, managed, &mut report);
    login_shells::plan(bundle, login_shell_state, &mut report);
    accounts::check_login_shell_conflicts(&mut report);
    let mut desired = resolve::resources(bundle, key, &mut report);
    sysusers::resources(&mut desired, &mut report);
    let layers = environment::resources(bundle, &mut desired, withdrawals, &mut report);
    let units = systemd::collect_units(bundle, &mut report);
    systemd::environment_resources(&layers, &units, &mut desired, &mut report);
    let reserved = pam::resources(bundle, &layers, &mut desired, withdrawals, &mut report);
    let excluded = withdrawals.map_or_else(BTreeSet::new, |history| {
        environment::withdrawal::plan(&mut desired, history, pending_actions, &mut report)
    });
    pam::check_retirement_references(&desired, withdrawals, &mut report);
    boot::resources(bundle, &mut desired, managed, &mut report);
    let fstab = Path::new(disks::FSTAB);
    let disk_history = snapshot.map(|snapshot| &snapshot.disks);
    let account_sudo_path = Path::new(account_sudoers::DROPIN);
    let account_sudoers =
        account_sudoers::resources(bundle, &mut desired, withdrawals, &mut report);
    let reserved_sudoers = !matches!(account_sudoers, account_sudoers::PolicyPath::Unmanaged);
    let mut sudoers_preflight = match account_sudoers {
        account_sudoers::PolicyPath::Active(preflight, publication) => {
            report.account_sudoers = Some(publication);
            Some(preflight)
        }
        _ => None,
    };
    prepare_disk_resources(bundle, disk_history, &units, &mut desired, &mut report);
    let disks_owned = disk_history.is_some_and(|history| history.owns_fstab());
    let managed_fstab = (disks_owned && report.disks.is_some())
        .then(|| ManagedResources::from([(fstab.to_owned(), ResourceKind::File)]));
    let disk_directory_paths: Vec<_> = report.disk_directories.paths().collect();
    if let Some(managed) = managed {
        for path in &disk_directory_paths {
            if let Some(&ResourceKind::Directory) = managed.get(path) {
                report.retired.insert(path.clone(), ResourceKind::Directory);
            }
        }
    }
    // Also reserve paths whose declarations could not be resolved.
    let declared = desired
        .keys()
        .cloned()
        .chain(
            reserved
                .into_iter()
                .filter(|path| !report.inert_environment_files.contains(path)),
        )
        .chain(excluded)
        .chain(reserved_sudoers.then(|| account_sudo_path.to_owned()))
        .chain(
            withdrawals
                .into_iter()
                .flat_map(|records| &records.previous)
                .filter(|(path, previous)| previous.boot_managed && boot::retained_path(path))
                .map(|(path, _)| path.clone()),
        )
        .chain(report.pam_retired.iter().cloned())
        .chain(disk_directory_paths)
        .chain((disks_owned || !report.installed_disks.is_empty()).then(|| fstab.to_owned()))
        .chain(
            report
                .deferred_resources
                .iter()
                .filter(|resource| resource.path.is_absolute())
                .map(|resource| resource.path.clone()),
        )
        .collect();
    let deferred_paths: BTreeMap<_, _> = report
        .deferred_resources
        .iter()
        .filter(|resource| resource.path.is_absolute())
        .map(|resource| (resource.path.clone(), resource.account.clone()))
        .collect();
    let mut parents = BTreeMap::new();
    for (path, resource) in desired {
        if path.starts_with(crate::state::originals::SYSTEM_ORIGINALS) {
            report.errors.push(Issue::at(
                &path,
                "type",
                "path is reserved for dotm originals",
            ));
            continue;
        }
        let Some(resource) = resource else {
            parents.insert(
                path,
                PlannedParent::Unresolved {
                    permission_denied: false,
                },
            );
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
            Some((parent, PlannedParent::Unresolved { permission_denied })) => {
                report.incomplete(
                    Issue::at(
                        &path,
                        "filesystem",
                        format!("could not resolve declared parent {}", parent.display()),
                    ),
                    *permission_denied,
                );
                parents.insert(
                    path,
                    PlannedParent::Unresolved {
                        permission_denied: *permission_denied,
                    },
                );
                continue;
            }
            Some((_, PlannedParent::NewDirectory)) => true,
            None => false,
        };
        let neutral = report.neutral_environment_files.contains_key(&path);
        let backup = SensitiveBackup {
            prior: withdrawals
                .and_then(|entries| entries.sensitive.get(&path))
                .map(String::as_str),
            recipient: bundle.manifest.age_recipient.as_deref(),
            key,
            baseline: baselines.and_then(|state| state.get(&bundle.manifest.workspace_id, &path)),
            protected: baselines.is_some_and(|state| state.is_protected(&path)),
            fingerprint: withdrawals.and_then(|state| state.fingerprints.get(&path)),
        };
        match compare_resource(
            &path,
            resource,
            &declared,
            if path == fstab {
                managed_fstab.as_ref().or(managed)
            } else {
                managed
            },
            beneath_new_directory,
            (
                &backup,
                !neutral
                    && path != account_sudo_path
                    && !(path == fstab && report.disks.is_some())
                    && !report.pam_edits.contains_key(&path)
                    && !report.environment_files.contains_key(&path)
                    && !report
                        .boot
                        .as_ref()
                        .is_some_and(|boot| boot.contains(&path)),
            ),
            report.package_configs.get_mut(&path).map(|plan| {
                let previous =
                    snapshot.and_then(|snapshot| snapshot.package_config_baselines.get(&path));
                (plan, previous)
            }),
        ) {
            Ok(Ok(result)) => {
                if let Some(mut resource) = result.resource {
                    if path == fstab
                        && let Some(plan) = &report.disks
                    {
                        resource.preflight_object = Some(match &plan.original {
                            Some(bytes) => {
                                PreflightObject::File(sync::ContentDigest(sync::digest(bytes)))
                            }
                            None => PreflightObject::Missing,
                        });
                    }
                    if path == account_sudo_path
                        && let Some(preflight) = sudoers_preflight.take()
                    {
                        if matches!(preflight, PreflightObject::Other { .. }) {
                            // A verified interrupted publication is already ours,
                            // even before the general managed-file row exists.
                            resource.managed = Some(ResourceKind::File);
                            if resource.change == Change::TakeOver {
                                resource.change = Change::Unchanged;
                            }
                            resource.backup_path = None;
                            resource.backup_recipient = None;
                        }
                        resource.preflight_object = Some(preflight);
                    }
                    if let Some(boot) = &report.boot
                        && boot.contains(&path)
                    {
                        resource.boot_mount = Some(boot.mount_id());
                        if resource.existing == Some(ResourceKind::File)
                            && resource.managed != Some(ResourceKind::File)
                        {
                            if !resource.diff.is_empty() {
                                let mut issue = Issue::at(
                                    &path,
                                    "boot",
                                    "unmanaged boot configuration changed during planning",
                                );
                                issue.sources.clone_from(&resource.desired.sources["type"]);
                                report.errors.push(issue);
                                continue;
                            }
                            let content = resource
                                .desired
                                .kind
                                .file_contents()
                                .expect("boot file content is known");
                            resource.preflight_object = Some(PreflightObject::File(
                                sync::ContentDigest(sync::digest(content)),
                            ));
                        } else if resource.existing.is_none() {
                            resource.preflight_object = Some(PreflightObject::Missing);
                        }
                    }
                    if neutral {
                        resource.backup_path = None;
                        resource.managed = Some(ResourceKind::File);
                    }
                    let dependency = path
                        .ancestors()
                        .find_map(|path| deferred_paths.get(path).map(|account| (path, account)));
                    if let Some((parent, account)) = dependency {
                        if report.sysuser_files.contains(&path) {
                            let mut issue = Issue::at(
                                &path,
                                "systemd_sysuser",
                                format!(
                                    "configuration path depends on pending account {account:?}"
                                ),
                            );
                            issue.sources.clone_from(&resource.desired.sources["type"]);
                            report.errors.push(issue);
                        } else if parent != path {
                            report.deferred_resources.push(DeferredResource {
                                account: account.clone(),
                                path: path.clone(),
                                attribute: "parent",
                                sources: resource.desired.sources["type"].clone(),
                            });
                        }
                        if !report.sysuser_files.contains(&path)
                            && let Some(config) = report.package_configs.get_mut(&path)
                        {
                            config.account_deferred();
                            report.account_deferred_package_configs.push(resource);
                        }
                    } else {
                        report.resources.push(resource);
                    }
                }
                if !result.directory_possible {
                    parents.insert(path, PlannedParent::NonDirectory);
                } else if result.kind == Some(ResourceKind::Directory)
                    && result.existing != result.kind
                {
                    parents.insert(path, PlannedParent::NewDirectory);
                }
            }
            Ok(Err(issue)) => {
                report.errors.push(issue);
                parents.insert(
                    path,
                    PlannedParent::Unresolved {
                        permission_denied: false,
                    },
                );
            }
            Err(error) => {
                let issue = Issue::at(&path, "filesystem", error.to_string());
                let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
                if error.kind() == io::ErrorKind::InvalidInput {
                    report.errors.push(issue);
                } else {
                    report.incomplete(issue, permission_denied);
                }
                parents.insert(path, PlannedParent::Unresolved { permission_denied });
            }
        }
    }
    if let Some(managed) = managed
        && report.errors.is_empty()
        && report.incomplete_reasons.is_empty()
        && report.deferred_resources.is_empty()
    {
        withdrawal::collect(
            &mut report,
            &declared,
            managed,
            withdrawals,
            bundle.sha256(),
            key,
        );
    }
    if !report.pam_edits.is_empty() {
        report.pam_login = Some(pam::STAGE_DESCRIPTION);
    }
    if !report.pam_edits.is_empty()
        || !report.neutral_environment_files.is_empty()
        || report
            .environment_files
            .values()
            .any(|artifact| *artifact == Artifact::UnitValues)
    {
        report.resources.sort_by_cached_key(|resource| {
            let path = &resource.desired.path;
            if let Some((artifact, _)) = report.neutral_environment_files.get(path) {
                return (artifact.cleanup_order(), path.clone(), 1);
            }
            let order = pam::publication_order(path, &report.pam_edits);
            if report.environment_files.get(path) == Some(&Artifact::UnitValues) {
                // Publish the values after any declared ancestor but before
                // the adjacent drop-in that references them.
                return (order, path.with_file_name(systemd::ENVIRONMENT_DROP_IN), 0);
            }
            (order, path.clone(), 1)
        });
    }
    if report.boot.is_some() {
        report.resources.sort_by_key(|resource| {
            let path = &resource.desired.path;
            u8::from(resource.boot_mount.is_some())
                + u8::from(path == Path::new("/boot/loader/loader.conf"))
        });
    }
    actions::plan(bundle, pending_actions, &mut report);
    systemd::plan(units, withdrawals, pending_actions, &mut report);
    report
}

fn prepare_disk_resources(
    bundle: &VerifiedBundle,
    history: Option<&crate::state::disks::History>,
    units: &systemd::UnitDeclarations<'_>,
    desired: &mut BTreeMap<PathBuf, Option<resolve::ResolvedResource>>,
    report: &mut Plan,
) {
    let fstab = Path::new(disks::FSTAB);
    let config = match bundle.manifest.disks_config() {
        Ok(config) => config,
        Err(error) => {
            report.errors.push(Issue::at(fstab, "disks", error));
            return;
        }
    };
    if config.is_none() && !history.is_some_and(|history| history.owns_fstab()) {
        return;
    }
    let source = config.as_ref().map(|config| Source {
        path: config.source.path.clone(),
        line: config.source.line,
        feature_calls: Vec::new(),
        module_origin: None,
        content_origin: None,
    });
    let issue = |message: String| {
        let mut issue = Issue::at(fstab, "disks", message);
        issue.sources.extend(source.clone());
        issue
    };
    let result = (|| -> io::Result<()> {
        if report.installing {
            if let Some(config) = &config {
                let (entries, directories) =
                    disks::installed_entries(config, &bundle.manifest.host)?;
                report.installed_disks = entries;
                prepare_disk_directories(
                    directories,
                    &BTreeSet::new(),
                    &BTreeSet::new(),
                    desired,
                    source.as_ref(),
                    report,
                )?;
            }
            return Ok(());
        }
        if desired.contains_key(fstab) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "withdraw disks ownership in a separate apply before declaring /etc/fstab as a file",
            ));
        }
        let mut recovered = None;
        let previous = if let Some(history) = history {
            if history.has_unfinished_write() {
                recovered = Some(disks::read_fstab()?);
                history.effective_entries(recovered.as_ref().and_then(Option::as_deref))?
            } else {
                &history.entries
            }
        } else {
            &[]
        };
        if config.is_none() && previous.is_empty() {
            return Ok(());
        }
        let system_unit_dir = systemd::Manager::system().unit_dir();
        let declared_mounts = units
            .keys()
            .filter(|(uid, name)| {
                uid.is_none() && (name.ends_with(".mount") || name.ends_with(".automount"))
            })
            .map(|(_, name)| name.clone());
        let declared_mount_files = desired.keys().filter_map(|path| {
            let parent = path.parent()?;
            let known_dir = parent == system_unit_dir
                || matches!(
                    parent.to_str(),
                    Some(
                        "/run/systemd/system"
                            | "/usr/local/lib/systemd/system"
                            | "/usr/lib/systemd/system"
                    )
                );
            let name = path.file_name()?.to_str()?;
            (known_dir && (name.ends_with(".mount") || name.ends_with(".automount")))
                .then(|| name.to_owned())
        });
        let plan = disks::plan(
            config.as_ref(),
            &bundle.manifest.host,
            previous,
            declared_mounts.chain(declared_mount_files).collect(),
        )?;
        if recovered.is_some_and(|bytes| bytes != plan.original) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "/etc/fstab changed during disks preflight; rerun dotm plan",
            ));
        }
        let directory_activations = plan
            .starts
            .iter()
            .filter_map(|entry| entry.mountpoint.as_deref())
            .collect();
        let directory_remounts = plan
            .remounts
            .iter()
            .map(|entry| entry.mountpoint.as_str())
            .collect();
        prepare_disk_directories(
            plan.directory_plan()?,
            &directory_activations,
            &directory_remounts,
            desired,
            source.as_ref(),
            report,
        )?;
        for target in plan
            .starts
            .iter()
            .filter_map(|entry| entry.mountpoint.as_deref())
        {
            let target = Path::new(target);
            if let Some((path, _)) = desired
                .iter()
                .filter(|(path, _)| path.starts_with(target))
                .find(|(path, resource)| {
                    *path != target
                        || !matches!(
                            resource,
                            Some(resolve::ResolvedResource::Complete(resource))
                                if resource.kind.kind() == ResourceKind::Directory
                        )
                })
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "automatic mount at {} could hide the resource {}",
                        target.display(),
                        path.display()
                    ),
                ));
            }
        }
        if plan.entries.is_empty()
            && !plan.withdrawing
            && plan.original.as_deref() == Some(&plan.contents)
        {
            return Ok(());
        }
        let sources: Vec<_> = source.iter().cloned().collect();
        desired.insert(
            fstab.to_owned(),
            Some(resolve::ResolvedResource::Complete(DesiredResource {
                path: fstab.to_owned(),
                kind: DesiredKind::File {
                    content: Some(plan.contents.clone()),
                },
                user: None,
                mode: Some(0o644),
                uid: Some(0),
                gid: Some(0),
                validate: None,
                hidden_backup: false,
                sources: BTreeMap::from([("type", sources.clone()), ("content", sources)]),
            })),
        );
        report.disks = Some(plan);
        Ok(())
    })();
    if let Err(error) = result {
        if error.kind() == io::ErrorKind::PermissionDenied {
            report.incomplete(issue(error.to_string()), true);
        } else {
            report.errors.push(issue(error.to_string()));
        }
    }
}

fn prepare_disk_directories(
    mut directories: disks::DirectoryPlan,
    activations: &BTreeSet<&str>,
    remounts: &BTreeSet<&str>,
    desired: &BTreeMap<PathBuf, Option<resolve::ResolvedResource>>,
    source: Option<&Source>,
    report: &mut Plan,
) -> io::Result<()> {
    let Some(source) = source else {
        return Ok(());
    };
    for path in directories.paths() {
        if let Some(reason) = resolve::reserved_workspace_path(&path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("disk directory {}: {reason}", path.display()),
            ));
        }
        if path == Path::new(disks::FSTAB)
            || path.starts_with(crate::state::originals::SYSTEM_ORIGINALS)
            || desired.contains_key(&path)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "disk directory {} conflicts with another resource",
                    path.display()
                ),
            ));
        }
        if let Some(parent) = path.ancestors().skip(1).find(|parent| {
            matches!(
                desired.get(*parent),
                Some(Some(resolve::ResolvedResource::Complete(resource)))
                    if resource.kind.kind() != ResourceKind::Directory
            )
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "disk directory {} has a non-directory resource at {}",
                    path.display(),
                    parent.display()
                ),
            ));
        }
    }
    directories.inspect(activations, remounts, source, report)?;
    report.disk_directories = directories;
    Ok(())
}

struct SensitiveBackup<'a> {
    prior: Option<&'a str>,
    recipient: Option<&'a str>,
    key: &'a sensitive::TargetKey,
    baseline: Option<&'a crate::state::sync::Record>,
    protected: bool,
    fingerprint: Option<&'a String>,
}

fn compare_resource(
    path: &Path,
    resource: resolve::ResolvedResource,
    declared: &BTreeSet<PathBuf>,
    managed: Option<&ManagedResources>,
    beneath_new_directory: bool,
    (backup, ordinary): (&SensitiveBackup<'_>, bool),
    config: Option<(
        &mut package_config::Plan,
        Option<&crate::state::package_config::Baseline>,
    )>,
) -> io::Result<Result<Comparison, Issue>> {
    let observed = observe_path(path, beneath_new_directory)?;
    let existing = observed.kind();
    let (kind, directory_possible, sources) = match &resource {
        resolve::ResolvedResource::Complete(resource) => {
            let kind = resource.kind.kind();
            (
                Some(kind),
                kind == ResourceKind::Directory,
                &resource.sources["type"],
            )
        }
        resolve::ResolvedResource::TypeOnly(shape) => {
            (shape.kind, shape.directory_possible, &shape.sources)
        }
    };
    let is_directory = existing == Some(ResourceKind::Directory);
    if existing == Some(ResourceKind::Other)
        || (is_directory
            && !directory_possible
            && directory_has_entries(
                observed
                    .lookup
                    .as_deref()
                    .expect("observed directory has a path"),
            )?)
    {
        let mut issue = Issue::at(
            path,
            "type",
            if is_directory {
                "refusing to replace a nonempty directory"
            } else {
                "refusing to replace a special filesystem object"
            },
        );
        issue.sources.clone_from(sources);
        return Ok(Err(issue));
    }

    let resource = match resource {
        resolve::ResolvedResource::Complete(mut resource) => {
            let prospective_package = if let Some((config, previous)) = config {
                config.observe(&mut resource, observed.metadata.as_ref(), previous)?;
                config.declaration.package.is_some()
            } else {
                false
            };
            match compare(
                resource,
                declared,
                managed,
                observed,
                backup,
                prospective_package,
                ordinary,
            )? {
                Ok(resource) => Some(resource),
                Err(issue) => return Ok(Err(issue)),
            }
        }
        resolve::ResolvedResource::TypeOnly(_) => None,
    };
    Ok(Ok(Comparison {
        resource,
        existing,
        directory_possible,
        kind,
    }))
}

fn observe_path(path: &Path, beneath_new_directory: bool) -> io::Result<ObservedPath> {
    let parent = if beneath_new_directory {
        None
    } else {
        open_parent(path)?
    };
    let lookup = parent
        .as_ref()
        .map(|parent| descriptor_path(parent).join(path.file_name().unwrap_or(OsStr::new("."))));
    let metadata = match lookup.as_ref().map(fs::symlink_metadata).transpose() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Ok(ObservedPath {
        parent,
        lookup,
        metadata,
    })
}

fn compare(
    resource: DesiredResource,
    declared: &BTreeSet<PathBuf>,
    managed: Option<&ManagedResources>,
    observed: ObservedPath,
    backup: &SensitiveBackup<'_>,
    prospective_package: bool,
    ordinary: bool,
) -> io::Result<Result<ResourcePlan, Issue>> {
    let path = &resource.path;
    let existing = observed.kind();
    let wanted = resource.kind.kind();
    let package_config = resource.sources.contains_key(package_config::ATTRIBUTE);
    let current_path = || {
        observed
            .lookup
            .as_deref()
            .expect("existing resource has an open parent")
    };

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
    let preserve_original = ordinary
        && known_management
        && managed.is_none()
        && wanted != ResourceKind::Directory
        && existing != Some(ResourceKind::Directory);
    let guard_file =
        managed.is_some() && [managed, existing, Some(wanted)].contains(&Some(ResourceKind::File));
    let guard_contents =
        guard_file && !matches!(resource.kind, DesiredKind::File { content: None });
    let unmanaged_file = existing == Some(ResourceKind::File)
        && known_management
        && managed != Some(ResourceKind::File);
    let mut backup_required = unmanaged_file && wanted != ResourceKind::File;
    if backup_required {
        // A later application would have to read this file before replacing it.
        open_regular(current_path())?;
    }
    let sensitive = resource.kind.is_sensitive() || backup.prior.is_some();
    let mut modifies_content = existing != Some(wanted);
    let mut live_digest = None;
    // A hidden backup can contain credentials from an unmanaged file.
    match &resource.kind {
        kind if (sensitive || backup.protected || resource.hidden_backup)
            && kind.file_contents().is_some() =>
        {
            let after = kind.file_contents().expect("file contents known");
            let same = existing == Some(ResourceKind::File)
                && sensitive::matches_bytes(open_regular(current_path())?, after)?;
            if guard_contents && existing == Some(ResourceKind::File) {
                live_digest = Some(if same {
                    sync::digest(after)
                } else {
                    sync::digest_reader(open_regular(current_path())?)?
                });
            }
            if !same {
                modifies_content = true;
                diff.push(Difference {
                    attribute: "content",
                    before: if existing == Some(ResourceKind::File) {
                        json!("redacted")
                    } else {
                        Value::Null
                    },
                    after: if sensitive {
                        json!("redacted")
                    } else {
                        content_preview(after)
                    },
                });
                backup_required = unmanaged_file;
            }
        }
        DesiredKind::File {
            content: Some(after),
        } => {
            let before = if existing == Some(ResourceKind::File) {
                Some(read_regular(current_path())?)
            } else {
                None
            };
            if guard_contents {
                live_digest = before.as_deref().map(sync::digest);
            }
            if before.as_ref() != Some(after) {
                modifies_content = true;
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
        DesiredKind::File { content: None }
            if existing != Some(ResourceKind::File) && !package_config =>
        {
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
                Some(fs::read_link(current_path())?)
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
    let comparable = observed
        .metadata
        .as_ref()
        .filter(|_| existing == Some(wanted));
    diff.extend(attribute_differences(
        comparable,
        resource.mode,
        resource.uid,
        if comparable.is_some() {
            resource.gid
        } else {
            resource.new_entry_gid()
        },
    ));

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
    backup_required |=
        prospective_package && existing.is_none() && resource.kind.file_contents().is_some();
    if preserve_original {
        backup_required = matches!(existing, Some(ResourceKind::File | ResourceKind::Symlink))
            || prospective_package;
        if existing == Some(ResourceKind::File) {
            open_regular(current_path())?;
        }
    } else if ordinary && managed.is_some() {
        backup_required = false;
    }
    let mut backup_recipient = None;
    if backup_required {
        let recipient = match &resource.kind {
            DesiredKind::Sensitive(contents) => Some(contents.backup_recipient.as_str()),
            _ => match (backup.prior, backup.recipient) {
                (Some(prior), Some(current)) if prior != current => {
                    backup.key.get(current)?;
                    Some(current)
                }
                (prior, _) => prior,
            },
        };
        if let Some(recipient) = recipient {
            if let Err(error) = crate::secrets::workspace::validate_recipient(recipient) {
                let mut issue = Issue::at(
                    path,
                    "backup",
                    format!("cannot encrypt backup using the workspace public key: {error}"),
                );
                issue.sources = resource.sources.get("content").cloned().unwrap_or_default();
                return Ok(Err(issue));
            }
            backup_recipient = Some(recipient.to_owned());
        }
    }
    let backup_path = backup_required
        .then(|| {
            if preserve_original {
                Ok(crate::apply::originals::preview_directory())
            } else if let Some(parent) = &observed.parent {
                first_backup_path(
                    path,
                    &descriptor_path(parent),
                    declared,
                    resource.hidden_backup,
                )
            } else {
                Ok(backup_candidates(path, declared, resource.hidden_backup)
                    .next()
                    .expect("backup candidate names are unbounded"))
            }
        })
        .transpose()?;
    if guard_contents && existing == Some(ResourceKind::File) && live_digest.is_none() {
        live_digest = Some(sync::digest_reader(open_regular(current_path())?)?);
    }
    let overwrites_local_changes = if modifies_content {
        sync::overwrites_local_changes(managed, &observed, live_digest.as_deref(), backup)?
    } else {
        false
    };
    let preflight_object = if package_config {
        let initial = observed
            .metadata
            .as_ref()
            .map(withdrawal::metadata_fingerprint);
        if let Some(current_path) = observed.lookup.as_deref() {
            let current = match fs::symlink_metadata(current_path) {
                Ok(metadata) => Some(withdrawal::metadata_fingerprint(&metadata)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            if current != initial {
                return Err(io::Error::other(
                    "package configuration changed during planning; rerun dotm plan",
                ));
            }
        }
        Some(match (existing, initial) {
            (Some(ResourceKind::File), Some(fingerprint)) => PreflightObject::PackageFile {
                fingerprint,
                force_backup: false,
            },
            (Some(kind), Some(fingerprint)) => PreflightObject::Other { kind, fingerprint },
            _ => PreflightObject::Missing,
        })
    } else if preserve_original {
        Some(match &observed.metadata {
            Some(metadata) => PreflightObject::Other {
                kind: existing.expect("known original type"),
                fingerprint: withdrawal::metadata_fingerprint(metadata),
            },
            None => PreflightObject::Missing,
        })
    } else {
        guard_file.then(|| match (existing, live_digest) {
            (Some(ResourceKind::File), Some(digest)) => {
                PreflightObject::File(sync::ContentDigest(digest))
            }
            (Some(kind), _) => PreflightObject::Other {
                kind,
                fingerprint: withdrawal::metadata_fingerprint(observed.metadata.as_ref().unwrap()),
            },
            (None, _) => PreflightObject::Missing,
        })
    };
    Ok(Ok(ResourcePlan {
        desired: resource,
        existing,
        managed,
        change,
        diff,
        overwrites_local_changes,
        preflight_object,
        boot_mount: None,
        preserve_original,
        backup_path,
        backup_recipient,
    }))
}

pub(crate) fn open_parent(path: &Path) -> io::Result<Option<fs::File>> {
    let flags = OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut directory: fs::File = open("/", flags, Mode::empty())?.into();
    let mut logical = PathBuf::from("/");
    for component in path.parent().unwrap_or(Path::new("/")).components() {
        let Component::Normal(name) = component else {
            continue;
        };
        logical.push(name);
        directory = match openat(&directory, name, flags, Mode::empty()) {
            Ok(child) => child.into(),
            Err(nix::errno::Errno::ENOENT) => return Ok(None),
            Err(nix::errno::Errno::ENOTDIR | nix::errno::Errno::ELOOP) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "{}: ancestor is not a directory or is a symbolic link",
                        logical.display()
                    ),
                ));
            }
            Err(error) => return Err(error.into()),
        };
        crate::config::protect_system_parent(&directory, &logical, path)?;
    }
    Ok(Some(directory))
}

pub(crate) fn descriptor_path(file: &fs::File) -> PathBuf {
    PathBuf::from("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn directory_has_entries(path: &Path) -> io::Result<bool> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW)
        .open(path)?;
    Ok(fs::read_dir(descriptor_path(&directory))?
        .next()
        .transpose()?
        .is_some())
}

pub(crate) fn open_regular(path: &Path) -> io::Result<fs::File> {
    let flags = OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let handle: fs::File = open(path, flags, Mode::empty())?.into();
    if !handle.metadata()?.is_file() {
        return Err(io::Error::other("file changed type during preview"));
    }
    fs::File::open(descriptor_path(&handle))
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

fn plan_paru_backup(report: &mut Plan) -> io::Result<()> {
    let declared = report
        .resources
        .iter()
        .map(|resource| resource.desired.path.clone())
        .chain(
            report
                .deferred_resources
                .iter()
                .filter(|resource| resource.path.is_absolute())
                .map(|resource| resource.path.clone()),
        )
        .collect();
    let resource = report
        .resources
        .iter_mut()
        .find(|resource| resource.desired.path == Path::new(packages::PARU_CONF))
        .expect("paru bootstrap requires the builtin resource");
    if resource.existing.is_none() {
        resource.preflight_object = Some(PreflightObject::Missing);
        if resource.backup_path.is_none() && resource.managed != Some(ResourceKind::File) {
            if resource.preserve_original {
                resource.backup_path = Some(crate::apply::originals::preview_directory());
                return Ok(());
            }
            let path = &resource.desired.path;
            let parent = open_parent(path)?
                .ok_or_else(|| io::Error::other("paru configuration parent disappeared"))?;
            resource.backup_path = Some(first_backup_path(
                path,
                &descriptor_path(&parent),
                &declared,
                resource.desired.hidden_backup,
            )?);
        }
    }
    Ok(())
}

fn first_backup_path(
    path: &Path,
    parent: &Path,
    declared: &BTreeSet<PathBuf>,
    hidden: bool,
) -> io::Result<PathBuf> {
    for candidate in backup_candidates(path, declared, hidden) {
        match fs::symlink_metadata(parent.join(candidate.file_name().unwrap())) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

pub(crate) fn backup_candidates<'a>(
    path: &'a Path,
    declared: &'a BTreeSet<PathBuf>,
    hidden: bool,
) -> impl Iterator<Item = PathBuf> + 'a {
    let mut base = OsString::from(if hidden { "." } else { "" });
    base.push(path.file_name().expect("backup path has a file name"));
    (0..)
        .map(move |index| {
            let mut name = base.clone();
            if index == 0 {
                name.push(".bak");
            } else {
                name.push(format!(".bak.{index}"));
            }
            path.with_file_name(name)
        })
        .filter(move |candidate| {
            // A declared descendant can also need this name as an implicit directory.
            !declared
                .range::<Path, _>((Included(candidate.as_path()), Unbounded))
                .next()
                .is_some_and(|path| path.starts_with(candidate))
        })
}
