use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use super::{Issue, Plan, ResourceKind, Source, TargetUser, resolve};
use crate::bundle::VerifiedBundle;

pub(crate) mod identity;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    Pending,
    Failed,
    Unknown,
    Succeeded,
    SkippedOffline,
    SkippedInstall,
    AlreadySucceeded,
}

impl ActionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Succeeded => "succeeded",
            Self::SkippedOffline => "skipped_offline",
            Self::SkippedInstall => "skipped_install",
            Self::AlreadySucceeded => "already_succeeded",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Action {
    pub name: String,
    pub account: Option<String>,
    pub paths: BTreeSet<PathBuf>,
    pub status: Option<ActionStatus>,
    pub timeout: u64,
    pub sources: Vec<Source>,
    #[serde(skip)]
    pub(crate) watch: BTreeSet<PathBuf>,
    #[serde(skip)]
    pub(crate) command: Vec<String>,
    #[serde(skip)]
    pub(crate) user: Option<TargetUser>,
    #[serde(skip)]
    pub(crate) systemd_builtin: Option<super::systemd::BuiltinAction>,
    #[serde(skip)]
    pub(crate) run_on_install: bool,
}

#[derive(Debug)]
pub(crate) struct EarlyWatch {
    pub account: String,
    pub action: String,
    pub path: PathBuf,
    pub source_paths: Vec<String>,
}

pub(crate) struct PendingAction {
    pub source: String,
    pub account: String,
    pub name: String,
    pub path: PathBuf,
    pub status: ActionStatus,
    // A staged write is a trigger only when its inode actually reached the final path.
    pub identity: Option<String>,
}

impl Action {
    pub(crate) fn key(&self) -> &str {
        match &self.systemd_builtin {
            Some(super::systemd::BuiltinAction::DaemonReload(_)) => super::systemd::RELOAD_KEY,
            Some(super::systemd::BuiltinAction::TmpfilesCreate(_)) => super::systemd::TMPFILES_KEY,
            Some(super::systemd::BuiltinAction::UnitChange { key, .. }) => key.as_str(),
            None => &self.name,
        }
    }

    pub(crate) fn is_pre_start(&self) -> bool {
        matches!(
            self.systemd_builtin,
            Some(
                super::systemd::BuiltinAction::DaemonReload(_)
                    | super::systemd::BuiltinAction::TmpfilesCreate(_)
            )
        )
    }

    pub(crate) fn account_key(&self) -> &str {
        self.account.as_deref().unwrap_or_default()
    }

    pub(crate) fn matches(&self, pending: &PendingAction) -> bool {
        self.account_key() == pending.account
            && self.key() == pending.name
            && self.watch.contains(&pending.path)
            && self
                .sources
                .iter()
                .any(|source| source.path == pending.source)
    }

    pub(crate) fn add_trigger(&mut self, path: &Path, status: ActionStatus) {
        self.paths.insert(path.to_owned());
        self.status = self.status.max(Some(status));
    }
}

struct Definition {
    watch: Vec<String>,
    command: Vec<String>,
    timeout: u64,
    run_on_install: bool,
    source: Source,
}

pub(super) fn plan(bundle: &VerifiedBundle, pending: &[PendingAction], report: &mut Plan) {
    let mut definitions = BTreeMap::<(Option<String>, String), Vec<Definition>>::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind != "action" {
            continue;
        }
        let source = resolve::source(declaration, None);
        let name = match declaration.arguments.as_slice() {
            [Value::String(name)] if !name.is_empty() && !name.contains('\0') => name,
            _ => {
                invalid(report, source, "expected one nonempty action name");
                continue;
            }
        };
        let account = &declaration.target_user;
        if account
            .as_ref()
            .is_some_and(|name| name.is_empty() || name.contains('\0'))
        {
            invalid(
                report,
                source,
                format!("invalid target account for action {name:?}"),
            );
            continue;
        }
        match parse(&declaration.attributes, source, account.is_some()) {
            Ok(definition) => definitions
                .entry((account.clone(), name.clone()))
                .or_default()
                .push(definition),
            Err(source) => invalid(
                report,
                source,
                format!("invalid watch, command, timeout or on_install for action {name:?}"),
            ),
        }
    }
    let mut actions: Vec<_> = definitions
        .into_iter()
        .filter_map(|((account, name), definitions)| {
            resolve_action(account, name, definitions, report)
        })
        .collect();

    let changed = changed_paths(report);
    for entry in pending {
        let Some(action) = actions.iter_mut().find(|action| action.matches(entry)) else {
            continue;
        };
        if let Some(identity) = &entry.identity {
            match identity::published(&entry.path, identity) {
                Ok(true) => (),
                Ok(false) => continue,
                Err(error) => {
                    unavailable(
                        report,
                        action.sources[0].clone(),
                        format!(
                            "cannot recover action trigger {}: {error}",
                            entry.path.display()
                        ),
                        error.kind() == io::ErrorKind::PermissionDenied,
                    );
                    continue;
                }
            }
        }
        action.add_trigger(&entry.path, entry.status);
    }
    for action in actions.iter_mut() {
        for path in &changed {
            if action.watch.contains(path) {
                action.add_trigger(path, ActionStatus::Pending);
            }
        }
    }
    if report.installing {
        for action in &mut actions {
            action.status = Some(if action.run_on_install {
                ActionStatus::Pending
            } else {
                ActionStatus::SkippedInstall
            });
        }
    }
    report.actions = actions;
}

fn resolve_action(
    account: Option<String>,
    name: String,
    definitions: Vec<Definition>,
    report: &mut Plan,
) -> Option<Action> {
    let mut definitions = definitions.into_iter();
    let first = definitions
        .next()
        .expect("action has at least one declaration");
    let mut sources = vec![first.source];
    let mut alternate_watches = Vec::new();
    let mut conflict = false;
    for definition in definitions {
        conflict |= definition.command != first.command
            || definition.timeout != first.timeout
            || definition.run_on_install != first.run_on_install;
        alternate_watches.push(definition.watch);
        sources.push(definition.source);
    }
    if conflict {
        report.errors.push(conflicting(&name, sources));
        return None;
    }
    let user = match account.as_deref().map(TargetUser::lookup).transpose() {
        Ok(Some(None)) => {
            let account = account.expect("an account was looked up");
            if report
                .accounts
                .iter()
                .any(|entry| entry.create && entry.name == account)
            {
                for path in report
                    .sysuser_files
                    .iter()
                    .chain(&report.package_config_files)
                {
                    if first
                        .watch
                        .iter()
                        .any(|watch| matches_prospective_watch(path, watch))
                    {
                        report.deferred_early_watches.push(EarlyWatch {
                            account: account.clone(),
                            action: name.clone(),
                            path: path.clone(),
                            source_paths: sources
                                .iter()
                                .map(|source| source.path.clone())
                                .collect(),
                        });
                    }
                }
                report.deferred_resources.push(super::DeferredResource {
                    account,
                    path: PathBuf::from(&name),
                    attribute: "action",
                    sources,
                });
            } else {
                report.incomplete(
                    Issue {
                        attribute: Some("action"),
                        sources,
                        ..Issue::message(format!(
                            "account {account:?} for action {name:?} does not exist"
                        ))
                    },
                    false,
                );
            }
            return None;
        }
        Ok(user) => user.flatten(),
        Err(error) => {
            report.incomplete(
                Issue {
                    attribute: Some("action"),
                    sources,
                    ..Issue::message(format!(
                        "cannot resolve account for action {name:?}: {error}"
                    ))
                },
                error.kind() == io::ErrorKind::PermissionDenied,
            );
            return None;
        }
    };
    let resolve_watch = |watch: &[String]| -> Option<BTreeSet<_>> {
        watch
            .iter()
            .map(|path| {
                resolve::absolute_path(path, user.as_ref()).filter(|path| path.parent().is_some())
            })
            .collect()
    };
    let Some(watch) = resolve_watch(&first.watch) else {
        report.errors.push(Issue {
            attribute: Some("action"),
            sources,
            ..Issue::message(format!("invalid watch path for action {name:?}"))
        });
        return None;
    };
    if alternate_watches
        .iter()
        .any(|alternate| resolve_watch(alternate).as_ref() != Some(&watch))
    {
        report.errors.push(conflicting(&name, sources));
        return None;
    }
    Some(Action {
        name,
        account,
        paths: BTreeSet::new(),
        status: None,
        timeout: first.timeout,
        sources,
        watch,
        command: first.command,
        user,
        systemd_builtin: None,
        run_on_install: first.run_on_install,
    })
}

fn conflicting(name: &str, sources: Vec<Source>) -> Issue {
    Issue {
        attribute: Some("action"),
        sources,
        ..Issue::message(format!("conflicting definitions for action {name:?}"))
    }
}

fn parse(
    attributes: &BTreeMap<String, Value>,
    source: Source,
    user_scope: bool,
) -> Result<Definition, Source> {
    let fields = || {
        if attributes
            .keys()
            .any(|key| !matches!(key.as_str(), "watch" | "command" | "timeout" | "on_install"))
        {
            return None;
        }
        let watch = strings(attributes.get("watch")?)?;
        let command = strings(attributes.get("command")?)?;
        let timeout = match attributes.get("timeout") {
            Some(value) => value
                .as_u64()
                .filter(|&seconds| seconds > 0 && seconds <= i64::MAX as u64)?,
            None => 120,
        };
        let run_on_install = match attributes.get("on_install") {
            None => false,
            Some(value) => match value.as_str()? {
                "run" => true,
                "skip" => false,
                _ => return None,
            },
        };
        let valid_watch = |path: &String| valid_watch(path, user_scope);
        (!watch.is_empty() && watch.iter().all(valid_watch) && !command.first()?.is_empty())
            .then_some((watch, command, timeout, run_on_install))
    };
    match fields() {
        Some((watch, command, timeout, run_on_install)) => Ok(Definition {
            watch,
            command,
            timeout,
            run_on_install,
            source,
        }),
        None => Err(source),
    }
}

pub(super) fn changed_paths(report: &Plan) -> BTreeSet<PathBuf> {
    let mut changed = BTreeSet::new();
    for resource in &report.resources {
        if resource.diff.iter().any(|difference| {
            matches!(difference.attribute, "content" | "to")
                || difference.attribute == "type"
                    && (resource.desired.kind.kind() != ResourceKind::Directory
                        || matches!(
                            resource.existing,
                            Some(ResourceKind::File | ResourceKind::Symlink)
                        ))
        }) {
            changed.insert(resource.desired.path.clone());
        }
    }
    changed
}

pub(super) fn matches_prospective_watch(path: &Path, watch: &str) -> bool {
    if let Ok(relative) = Path::new(watch).strip_prefix("~") {
        // Check the prospective alias again once the action's home resolves.
        path.ends_with(relative)
    } else {
        resolve::absolute_path(watch, None).as_deref() == Some(path)
    }
}

pub(super) fn valid_watch(path: &str, user_scope: bool) -> bool {
    (path.starts_with('/') || user_scope && path.starts_with("~/"))
        && Path::new(path)
            .components()
            .any(|part| matches!(part, Component::Normal(name) if name != "~"))
        && !Path::new(path)
            .components()
            .any(|part| part == Component::ParentDir)
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|value| {
            let text = value.as_str()?;
            (!text.contains('\0')).then(|| text.to_owned())
        })
        .collect()
}

fn invalid(report: &mut Plan, source: Source, message: impl Into<String>) {
    report.errors.push(issue(source, message));
}

fn unavailable(
    report: &mut Plan,
    source: Source,
    message: impl Into<String>,
    permission_denied: bool,
) {
    report.incomplete(issue(source, message), permission_denied);
}

fn issue(source: Source, message: impl Into<String>) -> Issue {
    Issue {
        attribute: Some("action"),
        sources: vec![source],
        ..Issue::message(message)
    }
}
