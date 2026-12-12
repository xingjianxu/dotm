use nix::unistd::geteuid;

use crate::state::ApplyStore;
use crate::target::accounts::{AccountResult, account_issue};
use crate::target::login_shells::{Recovery, local_shell, validate_executable};
use crate::target::{Issue, LoginShellPlan, Plan, TargetUser};

use super::{accounts, actions};

const USERMOD: &str = "/usr/bin/usermod";

pub(super) fn preflight(plan: &mut Plan) {
    let mut issues = Vec::new();
    for row in &plan.login_shells {
        if matches!(
            row.operation,
            crate::target::LoginShellOperation::Set | crate::target::LoginShellOperation::Restore
        ) && let Err(error) = accounts::executable(USERMOD)
        {
            issues.push((row.issue(format!("cannot run {USERMOD}: {error}")), false));
            continue;
        }
        if !geteuid().is_root()
            && (row.intent.is_some() || row.forget || (row.before.is_none() && row.after.is_some()))
        {
            issues.push((
                row.issue("managing the login shell requires administrator privileges"),
                true,
            ));
        }
    }
    if !geteuid().is_root() && !plan.login_shell_recovery.is_empty() {
        issues.push((
            Issue::message(
                "recovering interrupted login shell changes requires administrator privileges",
            ),
            true,
        ));
    }
    for (issue, privilege) in issues {
        plan.incomplete(issue, privilege);
    }
}

pub(super) fn check_changes(plan: &Plan) -> Result<(), Issue> {
    for row in &plan.login_shells {
        if matches!(row.operation, crate::target::LoginShellOperation::Release) {
            continue;
        }
        let Some(path) = &row.after else {
            continue;
        };
        if let Some(intent) = &row.intent {
            check_target(row, path, intent.uid)?;
        } else {
            validate_executable(path).map_err(|error| row.issue(error))?;
            if geteuid().is_root() {
                let (uid, _) = local_shell(&row.name)
                    .map_err(|error| row.issue(error))?
                    .ok_or_else(|| row.issue("account disappeared during apply"))?;
                check_target_access(row, path, uid)?;
            }
        }
    }
    Ok(())
}

fn check_target(row: &LoginShellPlan, path: &str, uid: u32) -> Result<(), Issue> {
    validate_executable(path).map_err(|error| row.issue(error))?;
    check_target_access(row, path, uid)
}

fn check_target_access(row: &LoginShellPlan, path: &str, uid: u32) -> Result<(), Issue> {
    let user = TargetUser::lookup(&row.name)
        .map_err(|error| row.issue(error))?
        .filter(|user| user.uid == uid)
        .ok_or_else(|| row.issue("account identity changed during apply"))?;
    actions::check_login_shell_access(&user, path).map_err(|error| row.issue(error))
}

pub(super) fn apply(plan: &mut Plan, store: &mut ApplyStore<'_>) -> Result<(), Issue> {
    for (name, recovery) in &plan.login_shell_recovery {
        match recovery {
            Recovery::Commit(intent) => {
                let current = local_shell(name)
                    .map_err(|error| account_issue(name, "login_shell", error, Vec::new()))?;
                if !current.is_some_and(|(uid, shell)| uid == intent.uid && shell == intent.after) {
                    return Err(account_issue(
                        name,
                        "login_shell",
                        "account changed during recovery; re-run apply",
                        Vec::new(),
                    ));
                }
                store.finish_login_shell(name, intent)
            }
            Recovery::Clear => store.clear_login_shell_intent(name),
            Recovery::Forget => store.forget_login_shell(name),
        }
        .map_err(|error| account_issue(name, "login_shell", error, Vec::new()))?;
    }
    for row in &mut plan.login_shells {
        let result = if row.forget {
            store
                .forget_login_shell(&row.name)
                .map_err(|error| row.issue(error))
        } else if let Some(intent) = &row.intent {
            change(row, intent, store)
        } else {
            continue;
        };
        row.result = Some(if result.is_ok() {
            AccountResult::Completed
        } else {
            AccountResult::Failed
        });
        result?;
    }
    Ok(())
}

fn change(
    row: &LoginShellPlan,
    intent: &crate::state::login_shells::LoginShellIntent,
    store: &mut ApplyStore<'_>,
) -> Result<(), Issue> {
    let read = || local_shell(&row.name).map_err(|error| row.issue(error));
    if !read()?.is_some_and(|(uid, shell)| uid == intent.uid && shell == intent.before) {
        return Err(
            row.issue("account identity or login shell changed since preview; re-run apply")
        );
    }
    if intent.before != intent.after {
        check_target(row, &intent.after, intent.uid)?;
    }
    store
        .begin_login_shell(&row.name, intent)
        .map_err(|error| row.issue(error))?;
    if intent.before != intent.after {
        if !read()?.is_some_and(|(uid, shell)| uid == intent.uid && shell == intent.before) {
            return Err(
                row.issue("account identity or login shell changed before usermod; re-run apply")
            );
        }
        let mut command = accounts::command(USERMOD);
        command.args(["--shell", &intent.after, "--", &row.name]);
        store.apply_lock().inherit_in(&mut command);
        let output = command
            .output()
            .map_err(|error| row.issue(format!("cannot run {USERMOD}: {error}")))?;
        if !output.status.success() {
            return Err(row.issue(accounts::command_error("usermod --shell", &output)));
        }
    }
    if !read()?.is_some_and(|(uid, shell)| uid == intent.uid && shell == intent.after) {
        return Err(row.issue("the requested login shell was not observed"));
    }
    store
        .finish_login_shell(&row.name, intent)
        .map_err(|error| row.issue(error))
}

#[cfg(test)]
mod tests {
    use std::fs::{File, OpenOptions};
    use std::process::{Command, Stdio};

    use crate::state::StatePaths;

    #[test]
    fn account_command_keeps_the_apply_lock_if_the_parent_releases_it() {
        let directory = tempfile::tempdir().unwrap();
        let paths = StatePaths {
            database: directory.path().join("state.db"),
            apply_lock: directory.path().join("apply.lock"),
        };
        File::create(&paths.apply_lock).unwrap();
        let lock = paths.lock_apply().unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "read -r unused || true"])
            .stdin(Stdio::piped());
        lock.inherit_in(&mut command);
        let mut child = command.spawn().unwrap();
        drop(lock);

        let independent = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&paths.apply_lock)
            .unwrap();
        let held = independent.try_lock();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(matches!(held, Err(std::fs::TryLockError::WouldBlock)));
        independent.try_lock().unwrap();
    }
}
