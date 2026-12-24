use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nix::unistd::{Uid, User};
use serde::Serialize;
use serde_json::Value;

use crate::build::Declaration;
use crate::bundle::{BlobContent, VerifiedBundle};
use crate::state::WithdrawalRecords;

use super::actions::{Action, ActionStatus, PendingAction, identity};
use super::{DeferredResource, Issue, Plan, ResourceKind, Source, TargetUser, resolve};

mod environment;
mod manager;
pub(super) use environment::{
    DROP_IN as ENVIRONMENT_DROP_IN, UNIT_VALUES, resources as environment_resources,
};
pub use manager::Manager;

// Private journal keys. User action names cannot contain NUL.
pub(crate) const RELOAD_KEY: &str = "\0systemd-daemon-reload";
pub(crate) const TMPFILES_KEY: &str = "\0systemd-tmpfiles-create";
pub(crate) const UNIT_CHANGE_KEY_PREFIX: &str = "\0systemd-unit-change:";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum UnitReloadMode {
    Reload,
    TryRestart,
    Restart,
}

impl UnitReloadMode {
    pub(crate) fn systemctl_arg(self) -> &'static str {
        match self {
            Self::Reload => "reload",
            Self::TryRestart => "try-restart",
            Self::Restart => "restart",
        }
    }

    fn from_attribute(attribute: &str) -> Option<Self> {
        match attribute {
            "reload_on" => Some(Self::Reload),
            "try_restart_on" => Some(Self::TryRestart),
            "restart_on" => Some(Self::Restart),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum BuiltinAction {
    DaemonReload(Manager),
    TmpfilesCreate(Manager),
    UnitChange {
        manager: Manager,
        unit: String,
        triggers: BTreeMap<PathBuf, UnitReloadMode>,
        key: String,
        start_guard: BTreeSet<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct Setting {
    pub before: Option<bool>,
    pub after: bool,
    pub sources: Vec<Source>,
}

#[derive(Debug, Default)]
struct StartGuard {
    services: BTreeSet<String>,
    sources: Vec<Source>,
}

#[derive(Debug, Serialize)]
pub struct Unit {
    pub name: String,
    pub account: Option<String>,
    pub enabled: Option<Setting>,
    pub running: Option<Setting>,
    pub manager_online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_status: Option<ActionStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enablement_status: Option<&'static str>,
    #[serde(skip)]
    pub(crate) manager: Manager,
    #[serde(skip)]
    start_guard: StartGuard,
    #[serde(skip)]
    triggers: BTreeMap<PathBuf, UnitReloadMode>,
    #[serde(skip)]
    trigger_sources: Vec<Source>,
}

impl Unit {
    pub(crate) fn issue(&self, attribute: &'static str, message: impl std::fmt::Display) -> Issue {
        Issue {
            path: None,
            attribute: Some(attribute),
            message: format!(
                "systemd unit {} ({}): {message}",
                self.name,
                self.manager.name()
            ),
            sources: match attribute {
                "enabled" => self.enabled.as_ref().map(|setting| &setting.sources),
                "running" => self.running.as_ref().map(|setting| &setting.sources),
                "refuse_if_active" => Some(&self.start_guard.sources),
                _ => None,
            }
            .cloned()
            .unwrap_or_default(),
        }
    }

    pub(crate) fn check_start_conflicts(&self) -> io::Result<()> {
        check_active_conflicts(&self.manager, &self.start_guard.services)
    }

    fn check_install_conflicts(&self, units: &[Self]) -> io::Result<()> {
        if !self.enabled.as_ref().is_some_and(|setting| setting.after) {
            return Ok(());
        }
        for other in &self.start_guard.services {
            let planned = units
                .iter()
                .find(|unit| unit.account == self.account && unit.name == *other)
                .and_then(|unit| unit.enabled.as_ref());
            if match planned {
                Some(setting) => setting.after,
                None => self.manager.enabled(other)?,
            } {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to enable alongside enabled unit {other}"),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn change_enablement(
        &mut self,
        installing: bool,
        prepare: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(setting) = &mut self.enabled else {
            return Ok(());
        };
        let enabled = self.manager.enabled(&self.name)?;
        setting.before = Some(enabled);
        if enabled == setting.after {
            self.enablement_status = installing.then_some("on_boot");
            return Ok(());
        }
        let desired = setting.after;
        if desired && !installing {
            self.check_start_conflicts()?;
        }
        prepare()?;
        let operation = if desired { "enable" } else { "disable" };
        manager::checked(
            operation,
            self.manager
                .command(true)?
                .args(["--no-reload", operation, "--", &self.name])
                .output()?,
        )?;
        if self.manager.enabled(&self.name)? != desired {
            return Err(io::Error::other(
                "systemctl did not attain requested enablement",
            ));
        }
        self.enablement_status = installing.then_some("on_boot");
        Ok(())
    }

    pub(crate) fn change_running(&mut self) -> io::Result<()> {
        let Some(setting) = &mut self.running else {
            return Ok(());
        };
        self.running_status = None;
        let online = self.manager.online()?;
        self.manager_online = Some(online);
        if !online {
            setting.before = Some(false);
            if setting.after {
                self.running_status = Some(ActionStatus::SkippedOffline);
            }
            return Ok(());
        }
        let running = self.manager.running(&self.name)?;
        setting.before = Some(running);
        if running == setting.after {
            return Ok(());
        }
        let desired = setting.after;
        if desired {
            self.check_start_conflicts()?;
        }
        let operation = if desired { "start" } else { "stop" };
        let mut command = self.manager.command(false)?;
        if desired && !self.start_guard.services.is_empty() {
            command.arg("--job-mode=lenient");
        }
        manager::checked(
            operation,
            command.args([operation, "--", &self.name]).output()?,
        )?;
        if self.manager.running(&self.name)? != desired {
            return Err(io::Error::other(
                "systemctl did not attain requested active state",
            ));
        }
        self.running_status = Some(ActionStatus::Succeeded);
        Ok(())
    }
}

pub(crate) fn check_active_conflicts(
    manager: &Manager,
    services: &BTreeSet<String>,
) -> io::Result<()> {
    let mut conflicts = Vec::new();
    for other in services {
        let state = manager.active_state(other)?;
        match state.as_str() {
            "active" | "activating" | "reloading" | "refreshing" => {
                conflicts.push(format!("{other} ({state})"))
            }
            "inactive" | "failed" | "deactivating" | "maintenance" => {}
            _ => {
                return Err(io::Error::other(format!(
                    "unknown active state for {other}: {state:?}"
                )));
            }
        }
    }
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "refusing to enable or start due to active units: {}",
                conflicts.join(", ")
            ),
        ))
    }
}

pub(super) type UnitDeclarations<'a> =
    BTreeMap<(Option<u32>, String), (Manager, Vec<&'a Declaration<BlobContent>>)>;

pub(super) fn plan(
    units: UnitDeclarations<'_>,
    withdrawals: Option<&WithdrawalRecords>,
    pending: &[PendingAction],
    report: &mut Plan,
) {
    let mut managers = BTreeMap::from([(None, Manager::system_for_mode(report.installing))]);
    managers.extend(
        units
            .iter()
            .map(|((uid, _), (manager, _))| (*uid, manager.clone())),
    );
    let user_names: BTreeSet<_> = report
        .resources
        .iter()
        .filter(|resource| could_be_user_path(&resource.desired.path))
        .filter_map(|resource| {
            resource
                .desired
                .user
                .as_ref()
                .map(|user| user.name.as_str())
        })
        .chain(withdrawals.into_iter().flat_map(|previous| {
            previous
                .previous
                .iter()
                .filter(|(path, _)| could_be_user_path(path))
                .filter_map(|(_, attrs)| attrs.target_user.as_deref())
        }))
        .chain(
            pending
                .iter()
                .filter(|entry| {
                    (matches!(entry.name.as_str(), RELOAD_KEY | TMPFILES_KEY)
                        || entry.name.starts_with(UNIT_CHANGE_KEY_PREFIX))
                        && !entry.account.is_empty()
                })
                .map(|entry| entry.account.as_str()),
        )
        .collect();
    let system_environment = Path::new(environment::SYSTEM_ENVIRONMENT);
    let refresh_user_environment = report.resources.iter().any(|item| {
        item.desired.path == system_environment
            && item
                .diff
                .iter()
                .any(|diff| matches!(diff.attribute, "type" | "content" | "to"))
    }) || report.delete_candidates.iter().any(|item| {
        item.path == system_environment && !report.inert_environment_files.contains(&item.path)
    });
    if refresh_user_environment && !report.installing {
        // User instances with no per-user declarations also consume the
        // system environment.d layer.
        if let Ok(entries) = std::fs::read_dir("/run/user") {
            for entry in entries.flatten() {
                let Some(uid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse().ok())
                else {
                    continue;
                };
                if let std::collections::btree_map::Entry::Vacant(slot) = managers.entry(Some(uid))
                    && let Ok(Some(account)) = User::from_uid(Uid::from_raw(uid))
                    && let Ok(Some(manager)) =
                        Manager::account_for_mode(&account.name, report.installing)
                {
                    slot.insert(manager);
                }
            }
        }
    }
    for name in user_names {
        if let Ok(Some(user)) = TargetUser::lookup(name) {
            managers
                .entry(Some(user.uid))
                .or_insert_with(|| Manager::user_for_mode(user, report.installing));
        }
    }
    for ((_, name), (manager, declarations)) in units {
        if let Some(unit) = observe(name, manager, &declarations, report) {
            report.systemd_units.push(unit);
        }
    }
    if report.installing {
        for unit in &report.systemd_units {
            if let Err(error) = unit.check_install_conflicts(&report.systemd_units) {
                let issue = unit.issue("refuse_if_active", &error);
                if error.kind() == io::ErrorKind::AlreadyExists {
                    report.errors.push(issue);
                } else {
                    report.incomplete_reasons.push(issue);
                }
            }
        }
    }
    let mut reloads = BTreeMap::new();
    let mut tmpfiles = BTreeMap::new();
    for resource in &report.resources {
        let path = &resource.desired.path;
        if path == Path::new(super::disks::FSTAB) && report.disks.is_none() {
            continue;
        }
        // A retired EnvironmentFile stays present until the manager has
        // reloaded the drop-in removal. Clearing it then needs no reload.
        if resource.desired.kind.kind() != ResourceKind::Directory
            && !report
                .neutral_environment_files
                .get(path)
                .is_some_and(|(artifact, _)| {
                    *artifact == super::environment::withdrawal::Artifact::UnitValues
                })
        {
            let changed = resource
                .diff
                .iter()
                .any(|diff| matches!(diff.attribute, "type" | "content" | "to"));
            watch(
                &mut reloads,
                &mut managers,
                path,
                changed,
                report.installing,
            );
            watch_tmpfiles(
                &mut tmpfiles,
                &mut managers,
                path,
                changed,
                report.installing,
            );
        }
    }
    for candidate in &report.delete_candidates {
        if report.inert_environment_files.contains(&candidate.path) {
            continue;
        }
        watch(
            &mut reloads,
            &mut managers,
            &candidate.path,
            false,
            report.installing,
        );
    }
    for unit in &report.systemd_units {
        if let Some(setting) = &unit.enabled {
            let action = reload(&mut reloads, &unit.manager);
            let path = unit.manager.unit_dir().join(&unit.name);
            action.watch.insert(path.clone());
            if setting.before != Some(setting.after) {
                action.add_trigger(&path, ActionStatus::Pending);
            }
        }
    }
    for entry in pending.iter().filter(|entry| entry.name == RELOAD_KEY) {
        let Some(manager) = managers.values().find(|manager| {
            manager.user.as_ref().map_or("", |user| user.name.as_str()) == entry.account
        }) else {
            continue;
        };
        let action = reload(&mut reloads, manager);
        action.watch.insert(entry.path.clone());
        if let Some(recorded) = &entry.identity {
            match identity::published(&entry.path, recorded) {
                Ok(true) => (),
                Ok(false) => continue,
                Err(error) => {
                    report.incomplete(
                        Issue::message(format!(
                            "cannot recover systemd reload of {} after writing {}: {error}",
                            manager.name(),
                            entry.path.display()
                        )),
                        error.kind() == io::ErrorKind::PermissionDenied,
                    );
                    continue;
                }
            }
        }
        action.add_trigger(&entry.path, entry.status);
    }
    for entry in pending.iter().filter(|entry| entry.name == TMPFILES_KEY) {
        let Some(manager) = managers.values().find(|manager| {
            manager.user.as_ref().map_or("", |user| user.name.as_str()) == entry.account
        }) else {
            continue;
        };
        let action = tmpfiles_create(&mut tmpfiles, manager);
        action.watch.insert(entry.path.clone());
        if let Some(recorded) = &entry.identity {
            match identity::published(&entry.path, recorded) {
                Ok(true) => (),
                Ok(false) => continue,
                Err(error) => {
                    report.incomplete(
                        Issue::message(format!(
                            "cannot recover systemd-tmpfiles of {} after writing {}: {error}",
                            manager.name(),
                            entry.path.display()
                        )),
                        error.kind() == io::ErrorKind::PermissionDenied,
                    );
                    continue;
                }
            }
        }
        action.add_trigger(&entry.path, entry.status);
    }
    for mut action in reloads.into_values().chain(tmpfiles.into_values()) {
        if report.installing {
            // Include even unchanged files on retry so the report retains the same sources.
            action.paths.clone_from(&action.watch);
            action.status = Some(ActionStatus::SkippedInstall);
            action.sources = report
                .resources
                .iter()
                .filter(|resource| action.watch.contains(&resource.desired.path))
                .flat_map(|resource| resource.desired.sources.values().flatten().cloned())
                .chain(
                    report
                        .systemd_units
                        .iter()
                        .filter(|unit| {
                            action.account == unit.account
                                && action
                                    .watch
                                    .contains(&unit.manager.unit_dir().join(&unit.name))
                        })
                        .flat_map(|unit| {
                            unit.enabled
                                .iter()
                                .flat_map(|setting| setting.sources.iter().cloned())
                        }),
                )
                .collect();
        }
        report.actions.push(action);
    }
    let changed = super::actions::changed_paths(report);
    let mut unit_actions = Vec::new();
    let mut recovery_issues = Vec::new();
    for unit in &report.systemd_units {
        if unit.triggers.is_empty() {
            continue;
        }
        let key = format!("{UNIT_CHANGE_KEY_PREFIX}{}", unit.name);
        let account_key = unit.account.as_deref().unwrap_or_default();
        let watch: BTreeSet<PathBuf> = unit.triggers.keys().cloned().collect();
        let mut action = Action {
            name: String::new(),
            account: unit.account.clone(),
            paths: BTreeSet::new(),
            status: None,
            timeout: 120,
            sources: vec![Source {
                path: String::new(),
                line: 0,
                feature_calls: Vec::new(),
                module_origin: None,
                content_origin: None,
            }],
            watch,
            command: vec![],
            user: unit.manager.user.clone(),
            systemd_builtin: Some(BuiltinAction::UnitChange {
                manager: unit.manager.clone(),
                unit: unit.name.clone(),
                triggers: unit.triggers.clone(),
                key: key.clone(),
                start_guard: unit.start_guard.services.clone(),
            }),
            run_on_install: false,
        };
        if report.installing {
            action.paths.clone_from(&action.watch);
            action.status = Some(ActionStatus::SkippedInstall);
            action.sources = unit.trigger_sources.clone();
        } else {
            for entry in pending
                .iter()
                .filter(|entry| entry.name == key && entry.account == account_key)
            {
                if !action.watch.contains(&entry.path) {
                    continue;
                }
                if let Some(recorded) = &entry.identity {
                    match identity::published(&entry.path, recorded) {
                        Ok(true) => (),
                        Ok(false) => continue,
                        Err(error) => {
                            recovery_issues.push((
                                Issue::message(format!(
                                    "cannot recover systemd trigger for {} ({}) after writing {}: {error}",
                                    unit.name,
                                    unit.manager.name(),
                                    entry.path.display()
                                )),
                                error.kind() == io::ErrorKind::PermissionDenied,
                            ));
                            continue;
                        }
                    }
                }
                action.add_trigger(&entry.path, entry.status);
            }
            for path in &changed {
                if action.watch.contains(path) {
                    action.add_trigger(path, ActionStatus::Pending);
                }
            }
        }
        let mode = if action.paths.is_empty() {
            unit.triggers.values().copied().max()
        } else {
            action
                .paths
                .iter()
                .filter_map(|path| unit.triggers.get(path))
                .copied()
                .max()
        }
        .unwrap_or(UnitReloadMode::Reload);
        action.name = format!("{} {}", mode.systemctl_arg(), unit.name);
        unit_actions.push(action);
    }
    for (issue, permission_denied) in recovery_issues {
        report.incomplete(issue, permission_denied);
    }
    report.actions.extend(unit_actions);
}

pub(super) fn tmpfiles_path(
    declaration: &Declaration<BlobContent>,
    report: &mut Plan,
) -> Option<(PathBuf, Option<super::TargetUser>)> {
    let invalid = |report: &mut Plan, message| {
        resolve::invalid(report, declaration, None, "systemd_tmpfiles", message);
    };
    let [Value::String(name)] = declaration.arguments.as_slice() else {
        invalid(report, "expected one tmpfiles .conf filename");
        return None;
    };
    if !valid_fragment(name) {
        invalid(report, "invalid tmpfiles filename");
        return None;
    }
    if declaration.attributes.len() != 1
        || !declaration
            .content
            .as_ref()
            .is_some_and(|content| matches!(content.data, crate::bundle::BlobData::Plain { .. }))
    {
        invalid(report, "expected generated tmpfiles content and scope");
        return None;
    }
    let manager = match declaration.attributes.get("scope").and_then(Value::as_str) {
        Some("system") if declaration.target_user.is_none() => {
            Manager::system_for_mode(report.installing)
        }
        Some("user") if declaration.target_user.is_some() => {
            let user = resolve::resolve_user(
                declaration,
                &Path::new("~/.config/user-tmpfiles.d").join(name),
                report,
            )??;
            Manager::user_for_mode(user, report.installing)
        }
        _ => {
            invalid(
                report,
                "systemd tmpfiles requires system scope or a target user",
            );
            return None;
        }
    };
    let path = manager.tmpfiles_dir().join(name);
    let Some(path) = path
        .to_str()
        .and_then(|path| resolve::absolute_path(path, None))
    else {
        invalid(
            report,
            "the systemd tmpfiles path must be a valid UTF-8 absolute path",
        );
        return None;
    };
    if let Err(error) = manager.validate_config_home() {
        let mut issue = Issue::at(manager.config_home(), "systemd_tmpfiles", error.to_string());
        issue.sources.push(resolve::source(declaration, None));
        if error.kind() == io::ErrorKind::PermissionDenied {
            report.incomplete(issue, true);
        } else {
            report.errors.push(issue);
        }
        return None;
    }
    Some((path, manager.user))
}

pub(super) fn unit_file_path(
    declaration: &Declaration<BlobContent>,
    report: &mut Plan,
) -> Option<(PathBuf, Option<super::TargetUser>)> {
    let service_only = declaration.kind == "systemd_service";
    let attribute = if service_only {
        "systemd_service"
    } else {
        "systemd_unit_file"
    };
    let invalid = |report: &mut Plan, message| {
        resolve::invalid(report, declaration, None, attribute, message);
    };
    let (name, fragment) = match declaration.arguments.as_slice() {
        [Value::String(name)] => (name, None),
        [Value::String(name), Value::String(fragment)] => (name, Some(fragment)),
        _ => {
            invalid(report, "expected a unit name and optional drop-in filename");
            return None;
        }
    };
    if name.starts_with('.') || !valid_name(name) || (service_only && !name.ends_with(".service")) {
        invalid(
            report,
            if service_only {
                "invalid service name"
            } else {
                "invalid systemd unit name"
            },
        );
        return None;
    }
    let relative = if let Some(fragment) = fragment {
        if name.len() > 253 || !valid_fragment(fragment) {
            invalid(report, "invalid systemd drop-in filename");
            return None;
        }
        if name.ends_with(".service") && fragment == environment::DROP_IN {
            invalid(
                report,
                "drop-in filename is reserved for the generated systemd environment file",
            );
            return None;
        }
        PathBuf::from(format!("{name}.d")).join(fragment)
    } else {
        PathBuf::from(name)
    };
    if declaration.attributes.len() != 1
        || !declaration
            .content
            .as_ref()
            .is_some_and(|content| matches!(content.data, crate::bundle::BlobData::Plain { .. }))
    {
        invalid(report, "expected generated unit file content and scope");
        return None;
    }

    let scope = declaration.attributes.get("scope").and_then(Value::as_str);
    if system_only_unit(name) && scope != Some("system") {
        invalid(report, "this systemd unit type requires system scope");
        return None;
    }
    let manager = match scope {
        Some("system") if declaration.target_user.is_none() => {
            Manager::system_for_mode(report.installing)
        }
        Some("user") if declaration.target_user.is_some() => {
            let user = resolve::resolve_user(
                declaration,
                &Path::new("~/.config/systemd/user").join(&relative),
                report,
            )??;
            Manager::user_for_mode(user, report.installing)
        }
        _ => {
            invalid(
                report,
                "systemd unit file requires system scope or a target user",
            );
            return None;
        }
    };
    let directory = manager.unit_dir();
    let path = directory.join(relative);
    let Some(path) = path
        .to_str()
        .and_then(|path| resolve::absolute_path(path, None))
    else {
        invalid(
            report,
            "the systemd configuration path must be a valid UTF-8 absolute path",
        );
        return None;
    };
    if let Err(error) = manager.validate_config_home() {
        let mut issue = Issue::at(manager.config_home(), attribute, error.to_string());
        issue.sources.push(resolve::source(declaration, None));
        if error.kind() == io::ErrorKind::PermissionDenied {
            report.incomplete(issue, true);
        } else {
            report.errors.push(issue);
        }
        return None;
    }
    Some((path, manager.user))
}

fn valid_fragment(name: &str) -> bool {
    name.len() <= 255
        && name.strip_suffix(".conf").is_some_and(|stem| {
            !stem.is_empty()
                && !stem.starts_with('.')
                && stem
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        })
}

pub(super) fn collect_units<'a>(
    bundle: &'a VerifiedBundle,
    report: &mut Plan,
) -> UnitDeclarations<'a> {
    let mut units = BTreeMap::new();
    let mut users = BTreeMap::new();
    for declaration in bundle
        .manifest
        .declarations
        .iter()
        .filter(|declaration| declaration.kind == "systemd_unit")
    {
        let source = resolve::source(declaration, None);
        let invalid = |report: &mut Plan, message| {
            report.errors.push(Issue {
                attribute: Some("systemd_unit"),
                sources: vec![source.clone()],
                ..Issue::message(message)
            })
        };
        let [Value::String(name)] = declaration.arguments.as_slice() else {
            invalid(report, "systemd_unit requires one systemd unit name");
            continue;
        };
        if !valid_name(name)
            || declaration.attributes.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "scope"
                        | "enabled"
                        | "running"
                        | "environment"
                        | "refuse_if_active"
                        | "restart_on"
                        | "reload_on"
                        | "try_restart_on"
                )
            })
        {
            invalid(report, "invalid systemd unit name or attribute");
            continue;
        }
        if let Some(values) = declaration.attributes.get("environment") {
            if !name.ends_with(".service") || name.len() > 253 {
                invalid(
                    report,
                    "systemd environment requires a .service with a valid drop-in name",
                );
                continue;
            }
            let Some(values) = values.as_object() else {
                invalid(report, "systemd environment must be a map of named values");
                continue;
            };
            if let Some(key) = values.iter().find_map(|(key, raw)| {
                super::environment::literal(key, raw)
                    .is_none()
                    .then_some(key)
            }) {
                report.errors.push(Issue {
                    attribute: Some("systemd_unit"),
                    sources: vec![source],
                    ..Issue::message(format!(
                        "invalid systemd environment value for {key:?} in {name}"
                    ))
                });
                continue;
            }
        }
        let account = declaration.target_user.as_deref();
        let scope = declaration.attributes.get("scope").and_then(Value::as_str);
        if let Some(guard) = declaration.attributes.get("refuse_if_active")
            && !(scope == Some("system")
                && concrete_service(name)
                && ["enabled", "running"].iter().all(|attribute| {
                    declaration
                        .attributes
                        .get(*attribute)
                        .and_then(resolve::prioritized)
                        .is_some_and(|(value, _)| value == &Value::Bool(true))
                })
                && guard.as_array().is_some_and(|services| {
                    !services.is_empty()
                        && services.iter().all(|service| {
                            service
                                .as_str()
                                .is_some_and(|other| other != name && concrete_service(other))
                        })
                }))
        {
            invalid(
                report,
                "refuse_if_active requires system .service enablement and a nonempty list of other concrete .service units",
            );
            continue;
        }
        let has_triggers = ["restart_on", "reload_on", "try_restart_on"]
            .iter()
            .any(|key| declaration.attributes.contains_key(*key));
        if has_triggers {
            let concrete_unit = name
                .rsplit_once('.')
                .is_some_and(|(stem, _)| !stem.ends_with('@'));
            let enables = ["enabled", "running"].iter().all(|attribute| {
                declaration
                    .attributes
                    .get(*attribute)
                    .and_then(resolve::prioritized)
                    .is_some_and(|(value, _)| value == &Value::Bool(true))
            });
            let valid_lists = ["restart_on", "reload_on", "try_restart_on"]
                .iter()
                .filter_map(|key| declaration.attributes.get(*key))
                .all(|value| {
                    value.as_array().is_some_and(|paths| {
                        !paths.is_empty()
                            && paths.iter().all(|entry| {
                                entry.as_str().is_some_and(|path| {
                                    !path.contains('\0')
                                        && super::actions::valid_watch(path, scope == Some("user"))
                                })
                            })
                    })
                });
            if !concrete_unit || !enables || !valid_lists {
                invalid(
                    report,
                    "restart_on/reload_on/try_restart_on require concrete unit enablement and nonempty lists of valid watch paths",
                );
                continue;
            }
        }
        if system_only_unit(name) && scope != Some("system") {
            invalid(report, "this systemd unit type requires system scope");
            continue;
        }
        let manager = match scope {
            Some("system") => Some(Manager::system_for_mode(report.installing)),
            Some("user")
                if account.is_some_and(|name| !name.is_empty() && !name.contains('\0')) =>
            {
                let account = account.expect("user unit has an account");
                if !users.contains_key(account) {
                    match Manager::account_for_mode(account, report.installing) {
                        Ok(found) => {
                            users.insert(account, found);
                        }
                        Err(error) => {
                            report.incomplete(
                                Issue {
                                    attribute: Some("systemd_unit"),
                                    sources: vec![source.clone()],
                                    ..Issue::message(format!(
                                        "cannot resolve account {account:?} for {name}: {error}"
                                    ))
                                },
                                error.kind() == io::ErrorKind::PermissionDenied,
                            );
                            continue;
                        }
                    }
                }
                match users[account].clone() {
                    Some(manager) => Some(manager),
                    None if report
                        .accounts
                        .iter()
                        .any(|pending| pending.name == account && pending.create) =>
                    {
                        for path in &report.package_config_files {
                            let watches_path = declaration
                                .attributes
                                .iter()
                                .filter(|(attribute, _)| {
                                    UnitReloadMode::from_attribute(attribute).is_some()
                                })
                                .filter_map(|(_, value)| value.as_array())
                                .flatten()
                                .filter_map(Value::as_str)
                                .any(|watch| {
                                    super::actions::matches_prospective_watch(path, watch)
                                });
                            if watches_path {
                                report
                                    .deferred_early_watches
                                    .push(super::actions::EarlyWatch {
                                        account: account.to_owned(),
                                        action: format!("{UNIT_CHANGE_KEY_PREFIX}{name}"),
                                        path: path.clone(),
                                        // A resolved systemd unit trigger uses the empty source key.
                                        source_paths: vec![String::new()],
                                    });
                            }
                        }
                        report.deferred_resources.push(DeferredResource {
                            account: account.to_owned(),
                            path: PathBuf::from(name),
                            attribute: "systemd_unit",
                            sources: vec![source],
                        });
                        None
                    }
                    None => {
                        report.incomplete(
                            Issue {
                                attribute: Some("systemd_unit"),
                                sources: vec![source],
                                ..Issue::message(format!(
                                    "account {account:?} for unit {name} does not exist"
                                ))
                            },
                            false,
                        );
                        None
                    }
                }
            }
            _ => {
                invalid(
                    report,
                    "systemd_unit requires system scope or a target user",
                );
                None
            }
        };
        if let Some(manager) = manager {
            units
                .entry((manager.user.as_ref().map(|user| user.uid), name.clone()))
                .or_insert_with(|| (manager, Vec::new()))
                .1
                .push(declaration);
        }
    }
    units
}

fn observe(
    name: String,
    manager: Manager,
    declarations: &[&Declaration<BlobContent>],
    report: &mut Plan,
) -> Option<Unit> {
    let mut sources = BTreeMap::new();
    let path = Path::new(&name);
    let mut select = |attribute| {
        let candidates = resolve::attributes(
            declarations,
            path,
            attribute,
            |value| {
                value
                    .as_bool()
                    .ok_or_else(|| "expected true or false".into())
            },
            report,
        );
        let after = *resolve::select(&candidates, path, attribute, &mut sources, report)?;
        Some(Setting {
            before: None,
            after,
            sources: sources.remove(attribute).unwrap_or_default(),
        })
    };
    let enabled = select("enabled");
    let running = select("running");
    if enabled.is_none() && running.is_none() {
        return None;
    }
    let mut start_guard = StartGuard::default();
    if enabled.as_ref().is_some_and(|setting| setting.after)
        || running.as_ref().is_some_and(|setting| setting.after)
    {
        for declaration in declarations {
            if let Some(services) = declaration
                .attributes
                .get("refuse_if_active")
                .and_then(Value::as_array)
            {
                start_guard
                    .services
                    .extend(services.iter().filter_map(Value::as_str).map(str::to_owned));
                start_guard.sources.push(resolve::source(declaration, None));
            }
        }
    }
    let mut triggers = BTreeMap::<PathBuf, UnitReloadMode>::new();
    let mut trigger_sources = Vec::new();
    if enabled.as_ref().is_some_and(|setting| setting.after)
        || running.as_ref().is_some_and(|setting| setting.after)
    {
        for declaration in declarations {
            let mut matched = false;
            for (attribute, value) in &declaration.attributes {
                let Some(mode) = UnitReloadMode::from_attribute(attribute) else {
                    continue;
                };
                let Some(paths) = value.as_array() else {
                    continue;
                };
                matched = true;
                for raw in paths.iter().filter_map(Value::as_str) {
                    if let Some(resolved) = resolve::absolute_path(raw, manager.user.as_ref())
                        .filter(|path| path.parent().is_some())
                    {
                        triggers
                            .entry(resolved)
                            .and_modify(|existing| *existing = (*existing).max(mode))
                            .or_insert(mode);
                    } else {
                        report.errors.push(Issue {
                            attribute: Some("systemd_unit"),
                            sources: vec![resolve::source(declaration, None)],
                            ..Issue::message(format!(
                                "invalid {attribute} path {raw:?} for unit {name}"
                            ))
                        });
                    }
                }
            }
            if matched {
                trigger_sources.push(resolve::source(declaration, None));
            }
        }
    }
    let mut unit = Unit {
        name,
        account: manager.user.as_ref().map(|user| user.name.clone()),
        enabled,
        running,
        manager_online: None,
        running_status: None,
        enablement_status: None,
        manager,
        start_guard,
        triggers,
        trigger_sources,
    };
    if !report.installing
        && let Err(error) = unit.check_start_conflicts()
    {
        let issue = unit.issue("refuse_if_active", &error);
        if error.kind() == io::ErrorKind::AlreadyExists {
            report.errors.push(issue);
        } else {
            report.incomplete(issue, error.kind() == io::ErrorKind::PermissionDenied);
        }
    }
    if let Some(setting) = &mut unit.enabled {
        match unit.manager.enabled(&unit.name) {
            Ok(enabled) => setting.before = Some(enabled),
            Err(error) => report.incomplete(
                unit.issue("enabled", &error),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
    if report.installing {
        unit.running_status = unit.running.as_ref().map(|_| ActionStatus::SkippedInstall);
    } else if let Some(setting) = &mut unit.running {
        match unit.manager.online().and_then(|online| {
            unit.manager_online = Some(online);
            if online {
                unit.manager.running(&unit.name)
            } else {
                if setting.after {
                    unit.running_status = Some(ActionStatus::SkippedOffline);
                }
                Ok(false)
            }
        }) {
            Ok(running) => setting.before = Some(running),
            Err(error) => report.incomplete(
                unit.issue("running", &error),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
    Some(unit)
}

fn reload<'a>(reloads: &'a mut BTreeMap<Option<u32>, Action>, manager: &Manager) -> &'a mut Action {
    reloads
        .entry(manager.user.as_ref().map(|user| user.uid))
        .or_insert_with(|| Action {
            name: "daemon-reload".to_owned(),
            account: manager.user.as_ref().map(|user| user.name.clone()),
            paths: BTreeSet::new(),
            status: None,
            timeout: 120,
            sources: vec![Source {
                path: String::new(),
                line: 0,
                feature_calls: Vec::new(),
                module_origin: None,
                content_origin: None,
            }],
            watch: BTreeSet::new(),
            command: vec![],
            user: manager.user.clone(),
            systemd_builtin: Some(BuiltinAction::DaemonReload(manager.clone())),
            run_on_install: false,
        })
}

fn tmpfiles_create<'a>(
    tmpfiles: &'a mut BTreeMap<Option<u32>, Action>,
    manager: &Manager,
) -> &'a mut Action {
    tmpfiles
        .entry(manager.user.as_ref().map(|user| user.uid))
        .or_insert_with(|| Action {
            name: "systemd-tmpfiles-create".to_owned(),
            account: manager.user.as_ref().map(|user| user.name.clone()),
            paths: BTreeSet::new(),
            status: None,
            timeout: 120,
            sources: vec![Source {
                path: String::new(),
                line: 0,
                feature_calls: Vec::new(),
                module_origin: None,
                content_origin: None,
            }],
            watch: BTreeSet::new(),
            command: vec![],
            user: manager.user.clone(),
            systemd_builtin: Some(BuiltinAction::TmpfilesCreate(manager.clone())),
            run_on_install: false,
        })
}

fn discover_user_manager(
    managers: &mut BTreeMap<Option<u32>, Manager>,
    path: &Path,
    installing: bool,
) {
    let home_owner = path
        .ancestors()
        .find(|part| part.file_name().is_some_and(|name| name == ".config"))
        .and_then(Path::parent)
        .and_then(|home| std::fs::metadata(home).ok())
        .map(|metadata| metadata.uid());
    let file_owner = || {
        super::withdrawal::observe(path)
            .ok()
            .flatten()
            .map(|object| object.metadata.uid())
    };
    if let Some(uid) = home_owner.or_else(file_owner)
        && let std::collections::btree_map::Entry::Vacant(slot) = managers.entry(Some(uid))
        && let Ok(Some(user)) = User::from_uid(Uid::from_raw(uid))
        && let Ok(Some(manager)) = Manager::account_for_mode(&user.name, installing)
    {
        slot.insert(manager);
    }
}

fn watch(
    reloads: &mut BTreeMap<Option<u32>, Action>,
    managers: &mut BTreeMap<Option<u32>, Manager>,
    path: &Path,
    changed: bool,
    installing: bool,
) {
    if installing && path == Path::new(super::disks::FSTAB) {
        return;
    }
    if path != Path::new(environment::SYSTEM_ENVIRONMENT)
        && could_be_user_path(path)
        && !managers.values().any(|manager| affects(manager, path))
    {
        discover_user_manager(managers, path, installing);
    }
    for manager in managers.values().filter(|manager| affects(manager, path)) {
        let action = reload(reloads, manager);
        action.watch.insert(path.to_owned());
        if changed {
            action.add_trigger(path, ActionStatus::Pending);
        }
    }
}

fn watch_tmpfiles(
    tmpfiles: &mut BTreeMap<Option<u32>, Action>,
    managers: &mut BTreeMap<Option<u32>, Manager>,
    path: &Path,
    changed: bool,
    installing: bool,
) {
    if could_be_user_path(path)
        && !managers
            .values()
            .any(|manager| affects_tmpfiles(manager, path))
    {
        discover_user_manager(managers, path, installing);
    }
    for manager in managers
        .values()
        .filter(|manager| affects_tmpfiles(manager, path))
    {
        let action = tmpfiles_create(tmpfiles, manager);
        action.watch.insert(path.to_owned());
        if changed {
            action.add_trigger(path, ActionStatus::Pending);
        }
    }
}

fn affects_tmpfiles(manager: &Manager, path: &Path) -> bool {
    path.parent() == Some(manager.tmpfiles_dir().as_path())
        && path
            .extension()
            .is_some_and(|extension| extension == "conf")
}

fn could_be_user_path(path: &Path) -> bool {
    path.parent().is_some_and(|parent| {
        parent.ends_with("systemd/user")
            || parent.ends_with("environment.d")
            || parent.ends_with("user-tmpfiles.d")
            || parent
                .parent()
                .is_some_and(|path| path.ends_with("systemd/user"))
    })
}

fn affects(manager: &Manager, path: &Path) -> bool {
    if path == Path::new(super::disks::FSTAB) {
        return manager.user.is_none();
    }
    if path == Path::new(environment::SYSTEM_ENVIRONMENT) {
        return manager.user.is_some();
    }
    if manager.user.is_some()
        && path.parent() == Some(manager.config_home().join("environment.d").as_path())
    {
        return path
            .extension()
            .is_some_and(|extension| extension == "conf");
    }
    let unit_dir = manager.unit_dir();
    let Some(parent) = path.parent() else {
        return false;
    };
    if parent == unit_dir {
        return path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(unit_suffix);
    }
    if parent.parent() != Some(unit_dir.as_path()) {
        return false;
    }
    let Some((unit, directory_type)) = parent
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once('.'))
    else {
        return false;
    };
    if !unit_suffix(unit.rsplit('.').next().unwrap_or(unit)) {
        return false;
    }
    let extension = path.extension().and_then(|extension| extension.to_str());
    match directory_type {
        "d" => {
            extension == Some("conf")
                || unit.ends_with(".service")
                    && path.file_name().is_some_and(|name| name == UNIT_VALUES)
                    && parent == manager.unit_values_dir(unit)
        }
        "wants" | "requires" | "upholds" => extension.is_some_and(unit_suffix),
        _ => false,
    }
}

fn unit_suffix(suffix: &str) -> bool {
    matches!(
        suffix,
        "service"
            | "timer"
            | "socket"
            | "target"
            | "mount"
            | "automount"
            | "swap"
            | "slice"
            | "scope"
            | "path"
            | "device"
    )
}

fn system_only_unit(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, suffix)| matches!(suffix, "mount" | "automount" | "swap"))
}

pub(crate) fn concrete_service(name: &str) -> bool {
    name.ends_with(".service") && !name.ends_with("@.service") && valid_name(name)
}

fn valid_name(name: &str) -> bool {
    let Some((base, suffix)) = name.rsplit_once('.') else {
        return false;
    };
    if !matches!(
        suffix,
        "service"
            | "timer"
            | "socket"
            | "path"
            | "target"
            | "slice"
            | "mount"
            | "automount"
            | "swap"
    ) || name.len() > 255
        || base.is_empty()
        || base.starts_with('.')
        || base.starts_with('@')
        || base.bytes().filter(|byte| *byte == b'@').count() > 1
    {
        return false;
    }
    let mut bytes = base.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'\\' {
            if bytes.next() != Some(b'x')
                || !bytes.next().is_some_and(|byte| byte.is_ascii_hexdigit())
                || !bytes.next().is_some_and(|byte| byte.is_ascii_hexdigit())
            {
                return false;
            }
        } else if !byte.is_ascii_alphanumeric() && !matches!(byte, b'.' | b'_' | b':' | b'@' | b'-')
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::{Change, DesiredKind, DesiredResource, Difference, ResourcePlan};

    fn file_resource(path: &Path, attr: &'static str) -> ResourcePlan {
        ResourcePlan {
            desired: DesiredResource {
                path: path.to_owned(),
                kind: DesiredKind::File {
                    content: Some(b"data".to_vec()),
                },
                user: None,
                mode: None,
                uid: None,
                gid: None,
                validate: None,
                hidden_backup: false,
                sources: BTreeMap::new(),
            },
            existing: Some(ResourceKind::File),
            managed: Some(ResourceKind::File),
            change: Change::Update,
            diff: vec![Difference {
                attribute: attr,
                before: Value::Null,
                after: Value::Null,
            }],
            overwrites_local_changes: false,
            preflight_object: None,
            boot_mount: None,
            preserve_original: false,
            backup_path: None,
            backup_recipient: None,
        }
    }

    fn unit_with_triggers(name: &str, triggers: BTreeMap<PathBuf, UnitReloadMode>) -> Unit {
        Unit {
            name: name.to_owned(),
            account: None,
            enabled: Some(Setting {
                before: Some(true),
                after: true,
                sources: Vec::new(),
            }),
            running: Some(Setting {
                before: Some(true),
                after: true,
                sources: Vec::new(),
            }),
            manager_online: Some(true),
            running_status: None,
            enablement_status: None,
            manager: Manager::system_for_mode(false),
            start_guard: StartGuard::default(),
            triggers,
            trigger_sources: vec![Source {
                path: "hosts/lab.rb".to_owned(),
                line: 1,
                feature_calls: Vec::new(),
                module_origin: None,
                content_origin: None,
            }],
        }
    }

    #[test]
    fn unit_change_merges_modes_and_ignores_metadata_only_diffs() {
        let reload_path = PathBuf::from("/etc/app/reload.conf");
        let try_path = PathBuf::from("/etc/app/try.conf");
        let restart_path = PathBuf::from("/etc/app/restart.conf");
        let triggers = BTreeMap::from([
            (reload_path.clone(), UnitReloadMode::Reload),
            (try_path.clone(), UnitReloadMode::TryRestart),
            (restart_path.clone(), UnitReloadMode::Restart),
        ]);

        // Only reload path changed -> reload.
        let mut report = Plan::default();
        report
            .systemd_units
            .push(unit_with_triggers("app.service", triggers.clone()));
        report
            .resources
            .push(file_resource(&reload_path, "content"));
        report.resources.push(file_resource(&restart_path, "mode"));
        plan(BTreeMap::new(), None, &[], &mut report);
        let action = report
            .actions
            .iter()
            .find(|a| matches!(a.systemd_builtin, Some(BuiltinAction::UnitChange { .. })))
            .unwrap();
        assert!(!action.is_pre_start());
        assert_eq!(action.name, "reload app.service");
        assert_eq!(action.paths, BTreeSet::from([reload_path.clone()]));
        assert_eq!(action.status, Some(ActionStatus::Pending));

        // reload + try-restart changed -> single try-restart.
        let mut report = Plan::default();
        report
            .systemd_units
            .push(unit_with_triggers("app.service", triggers.clone()));
        report
            .resources
            .push(file_resource(&reload_path, "content"));
        report.resources.push(file_resource(&try_path, "content"));
        plan(BTreeMap::new(), None, &[], &mut report);
        let action = report
            .actions
            .iter()
            .find(|a| matches!(a.systemd_builtin, Some(BuiltinAction::UnitChange { .. })))
            .unwrap();
        assert_eq!(action.name, "try-restart app.service");
        assert_eq!(
            action.paths,
            BTreeSet::from([reload_path.clone(), try_path])
        );

        // Pending failed restart without file diff retries restart.
        let mut report = Plan::default();
        report
            .systemd_units
            .push(unit_with_triggers("app.service", triggers.clone()));
        let pending = [PendingAction {
            source: String::new(),
            account: String::new(),
            name: format!("{UNIT_CHANGE_KEY_PREFIX}app.service"),
            path: restart_path.clone(),
            status: ActionStatus::Failed,
            identity: None,
        }];
        plan(BTreeMap::new(), None, &pending, &mut report);
        let action = report
            .actions
            .iter()
            .find(|a| matches!(a.systemd_builtin, Some(BuiltinAction::UnitChange { .. })))
            .unwrap();
        assert_eq!(action.name, "restart app.service");
        assert_eq!(action.status, Some(ActionStatus::Failed));
        assert_eq!(action.paths, BTreeSet::from([restart_path]));

        // Install mode skips execution and preserves trigger sources.
        let mut report = Plan {
            installing: true,
            ..Plan::default()
        };
        report
            .systemd_units
            .push(unit_with_triggers("app.service", triggers));
        plan(BTreeMap::new(), None, &[], &mut report);
        let action = report
            .actions
            .iter()
            .find(|a| matches!(a.systemd_builtin, Some(BuiltinAction::UnitChange { .. })))
            .unwrap();
        assert_eq!(action.status, Some(ActionStatus::SkippedInstall));
        assert_eq!(action.sources[0].path, "hosts/lab.rb");

        // DaemonReload / TmpfilesCreate remain pre-start.
        let reload = report
            .actions
            .iter()
            .find(|a| matches!(a.systemd_builtin, Some(BuiltinAction::DaemonReload(_))))
            .unwrap();
        assert!(reload.is_pre_start());
    }
}
