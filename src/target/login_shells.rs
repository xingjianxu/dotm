use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use nix::unistd::User;
use serde::Serialize;
use serde_json::Value;

use crate::build::Declaration;
use crate::bundle::{BlobContent, VerifiedBundle};
use crate::state::login_shells::{LoginShellIntent, LoginShellState, ManagedLoginShell};

use super::accounts::{AccountResult, account_issue};
use super::resolve::{AttributeError, attributes, invalid, select};
use super::{Issue, Plan, Source};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginShellOperation {
    Set,
    Unchanged,
    Restore,
    Release,
}

#[derive(Debug, Serialize)]
pub struct LoginShellPlan {
    pub name: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub operation: LoginShellOperation,
    pub sources: Vec<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<AccountResult>,
    #[serde(skip)]
    pub(crate) intent: Option<LoginShellIntent>,
    #[serde(skip)]
    pub(crate) forget: bool,
}

impl LoginShellPlan {
    pub(crate) fn issue(&self, message: impl std::fmt::Display) -> Issue {
        account_issue(&self.name, "login_shell", message, self.sources.clone())
    }
}

#[derive(Debug)]
pub(crate) enum Recovery {
    Commit(LoginShellIntent),
    Clear,
    Forget,
}

#[derive(Debug, PartialEq, Eq)]
struct Setting {
    path: String,
    on_withdrawal: Option<String>,
}

pub(crate) fn local_shell(name: &str) -> io::Result<Option<(u32, String)>> {
    let Some(user) = User::from_name(name)? else {
        return Ok(None);
    };
    let passwd = fs::read_to_string("/etc/passwd")?;
    let mut local = passwd.lines().filter_map(|line| {
        let fields: Vec<_> = line.split(':').collect();
        match fields.as_slice() {
            [listed, _, uid, _, _, _, shell] if *listed == name => Some((*uid, *shell)),
            _ => None,
        }
    });
    let uid = user.uid.as_raw();
    match local.next() {
        Some((listed_uid, shell))
            if user.name == name
                && listed_uid.parse() == Ok(uid)
                && user.shell.to_str() == Some(shell)
                && local.next().is_none() =>
        {
            Ok(Some((uid, shell.to_owned())))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "account is not a matching local /etc/passwd entry",
        )),
    }
}

fn shell_path(value: &Value) -> Result<String, AttributeError> {
    let Some(path) = value.as_str().filter(|path| {
        path.strip_prefix('/').is_some_and(|absolute| {
            absolute.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && !part
                        .chars()
                        .any(|ch| ch == ':' || ch.is_control() || ch.is_whitespace())
            })
        })
    }) else {
        return Err("login_shell requires an absolute executable path".into());
    };
    Ok(path.to_owned())
}

fn setting(value: &Value) -> Result<Option<Setting>, AttributeError> {
    if value.is_null() {
        return Ok(None);
    }
    let object = value
        .as_object()
        .filter(|object| {
            object
                .keys()
                .all(|key| matches!(key.as_str(), "path" | "on_withdrawal"))
        })
        .ok_or_else(|| AttributeError::from("invalid shell setting"))?;
    let path = shell_path(
        object
            .get("path")
            .ok_or_else(|| AttributeError::from("missing shell path"))?,
    )?;
    let on_withdrawal = object
        .get("on_withdrawal")
        .filter(|value| !value.is_null())
        .map(shell_path)
        .transpose()?;
    Ok(Some(Setting {
        path,
        on_withdrawal,
    }))
}

pub(super) fn plan(bundle: &VerifiedBundle, state: Option<&LoginShellState>, plan: &mut Plan) {
    let empty = LoginShellState::default();
    let state = state.unwrap_or(&empty);
    let mut declarations = BTreeMap::<_, Vec<&Declaration<BlobContent>>>::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind != "login_shell" {
            continue;
        }
        let Some(name) = declaration
            .target_user
            .as_deref()
            .filter(|name| valid_account_name(name))
        else {
            invalid(
                plan,
                declaration,
                None,
                "login_shell",
                "expected a valid target account",
            );
            continue;
        };
        if !declaration.arguments.is_empty()
            || declaration.attributes.len() != 1
            || !declaration.attributes.contains_key("shell")
            || declaration.content.is_some()
        {
            invalid(
                plan,
                declaration,
                None,
                "login_shell",
                "invalid shell declaration",
            );
            continue;
        }
        declarations.entry(name).or_default().push(declaration);
    }

    let names: BTreeSet<_> = declarations
        .keys()
        .copied()
        .chain(state.managed.keys().map(String::as_str))
        .chain(state.pending.keys().map(String::as_str))
        .collect();
    for name in names {
        let mut sources = BTreeMap::new();
        let selected = if let Some(declarations) = declarations.get(name) {
            let path = Path::new(name);
            let values = attributes(declarations, path, "shell", setting, plan);
            let Some(value) = select(&values, path, "shell", &mut sources, plan) else {
                continue;
            };
            Some(value.as_ref().map(|setting| Setting {
                path: setting.path.clone(),
                on_withdrawal: setting.on_withdrawal.clone(),
            }))
        } else {
            None
        };
        let sources = sources.remove("shell").unwrap_or_default();
        let creating = plan
            .accounts
            .iter()
            .any(|account| account.name == name && account.create);
        let live = match local_shell(name) {
            Ok(live) => live,
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                if matches!(selected, Some(Some(_))) {
                    plan.errors
                        .push(account_issue(name, "login_shell", error, sources));
                    continue;
                }
                None
            }
            Err(error) => {
                plan.incomplete(
                    account_issue(name, "login_shell", &error, sources),
                    error.kind() == io::ErrorKind::PermissionDenied,
                );
                continue;
            }
        };
        let mut managed = state.managed.get(name).cloned();
        if let Some(intent) = state.pending.get(name) {
            let (recovery, effective) = recover(intent, live.as_ref(), managed);
            plan.login_shell_recovery.insert(name.to_owned(), recovery);
            managed = effective;
        }
        let before = live.as_ref().map(|(_, shell)| shell.clone());
        let (operation, after, intent, forget) = match selected {
            Some(Some(setting)) => {
                let Some((uid, current)) = live.as_ref() else {
                    if creating {
                        plan.login_shells.push(LoginShellPlan {
                            name: name.to_owned(),
                            before: None,
                            after: Some(setting.path),
                            operation: LoginShellOperation::Set,
                            sources,
                            result: None,
                            intent: None,
                            forget: false,
                        });
                    } else {
                        plan.errors.push(account_issue(
                            name,
                            "login_shell",
                            "account does not exist; declare account explicitly to create it",
                            sources,
                        ));
                    }
                    continue;
                };
                let matches = current == &setting.path;
                let owned = managed
                    .as_ref()
                    .filter(|record| record.uid == *uid && record.shell == *current);
                let update = !matches
                    || owned.is_some_and(|record| {
                        setting.on_withdrawal.as_ref() != Some(&record.on_withdrawal)
                    });
                let intent = update.then(|| LoginShellIntent {
                    uid: *uid,
                    before: current.clone(),
                    after: setting.path.clone(),
                    on_withdrawal: setting.on_withdrawal,
                });
                let operation = if matches {
                    LoginShellOperation::Unchanged
                } else {
                    LoginShellOperation::Set
                };
                (
                    operation,
                    Some(setting.path),
                    intent,
                    matches && owned.is_none() && managed.is_some(),
                )
            }
            None if matching_managed(managed.as_ref(), live.as_ref()).is_some() => {
                let record =
                    matching_managed(managed.as_ref(), live.as_ref()).expect("matched above");
                let after = record.on_withdrawal.clone();
                let intent = LoginShellIntent {
                    uid: record.uid,
                    before: record.shell.clone(),
                    after: after.clone(),
                    on_withdrawal: None,
                };
                (
                    LoginShellOperation::Restore,
                    Some(after),
                    Some(intent),
                    false,
                )
            }
            None if managed.is_none() => continue,
            None | Some(None) => (
                LoginShellOperation::Release,
                before.clone(),
                None,
                managed.is_some(),
            ),
        };
        plan.login_shells.push(LoginShellPlan {
            name: name.to_owned(),
            before,
            after,
            operation,
            sources,
            result: None,
            intent,
            forget,
        });
    }
}

fn valid_account_name(name: &str) -> bool {
    let base = name.strip_suffix('$').unwrap_or(name);
    !matches!(base, "" | "." | "..")
        && !base.starts_with('-')
        && base
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'.' | b'-'))
}

fn matching_managed<'a>(
    managed: Option<&'a ManagedLoginShell>,
    live: Option<&(u32, String)>,
) -> Option<&'a ManagedLoginShell> {
    managed.filter(|record| {
        live.is_some_and(|(uid, path)| *uid == record.uid && *path == record.shell)
    })
}

fn recover(
    intent: &LoginShellIntent,
    live: Option<&(u32, String)>,
    managed: Option<ManagedLoginShell>,
) -> (Recovery, Option<ManagedLoginShell>) {
    match live {
        Some((uid, shell)) if *uid == intent.uid && *shell == intent.after => {
            let managed = intent
                .on_withdrawal
                .as_ref()
                .map(|on_withdrawal| ManagedLoginShell {
                    uid: intent.uid,
                    shell: intent.after.clone(),
                    on_withdrawal: on_withdrawal.clone(),
                });
            (Recovery::Commit(intent.clone()), managed)
        }
        Some((uid, shell)) if *uid == intent.uid && *shell == intent.before => {
            (Recovery::Clear, managed)
        }
        _ => (Recovery::Forget, None),
    }
}

pub(crate) fn validate_executable(path: &str) -> io::Result<()> {
    let file = fs::metadata(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{path}: {error}")))?;
    if !file.is_file() || file.permissions().mode() & 0o111 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{path} is not an executable file"),
        ));
    }
    let shells = fs::read_to_string("/etc/shells")?;
    if !shells.lines().any(|line| {
        line.split('#')
            .next()
            .is_some_and(|entry| entry.trim() == path)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{path} is not registered in /etc/shells"),
        ));
    }
    Ok(())
}

pub(crate) fn validate_paths(plan: &mut Plan) {
    let mut denied = Vec::new();
    for row in &plan.login_shells {
        if let Some(path) = row
            .after
            .as_deref()
            .filter(|_| row.operation != LoginShellOperation::Release)
            && let Err(error) = validate_executable(path)
        {
            let issue = row.issue(&error);
            if error.kind() == io::ErrorKind::PermissionDenied {
                denied.push(issue);
            } else {
                plan.errors.push(issue);
            }
        }
    }
    for issue in denied {
        plan.incomplete(issue, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_switch_is_reconciled_from_observed_account_state() {
        let intent = LoginShellIntent {
            uid: 555,
            before: "/usr/bin/bash".into(),
            after: "/usr/bin/fish".into(),
            on_withdrawal: Some("/usr/bin/bash".into()),
        };
        let live = |uid, shell: &str| (uid, shell.to_owned());
        let (operation, owned) = recover(&intent, Some(&live(555, "/usr/bin/fish")), None);
        assert!(matches!(operation, Recovery::Commit(_)));
        assert_eq!(owned.unwrap().shell, intent.after);
        let (operation, owned) = recover(&intent, Some(&live(555, "/usr/bin/bash")), None);
        assert!(matches!(operation, Recovery::Clear));
        assert!(owned.is_none());
        for changed in [
            None,
            Some(live(556, "/usr/bin/fish")),
            Some(live(555, "/usr/bin/zsh")),
        ] {
            let (operation, owned) = recover(&intent, changed.as_ref(), None);
            assert!(matches!(operation, Recovery::Forget));
            assert!(owned.is_none());
        }
    }
}
