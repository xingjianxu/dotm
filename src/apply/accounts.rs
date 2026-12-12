use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::{fs, io};

use nix::unistd::{AccessFlags, faccessat, geteuid, getuid};

use crate::target::accounts::{AccountPlan, LingerPlan, account_issue, linger_enabled};
use crate::target::{Issue, Plan, TargetUser};

const USERADD: &str = "/usr/bin/useradd";
const LOGINCTL: &str = "/usr/bin/loginctl";
const PKCHECK: &str = "/usr/bin/pkcheck";
const SELF_LINGER: &str = "org.freedesktop.login1.set-self-linger";

pub(super) fn preflight(plan: &mut Plan) {
    for index in 0..plan.accounts.len() {
        let account = &plan.accounts[index];
        let mut blockers = Vec::new();
        if account.create {
            let check = executable(USERADD);
            let permission = check.is_ok() && !geteuid().is_root();
            if check.is_err() || permission {
                let message = check.err().map_or_else(
                    || "creating the account requires administrator privileges".to_owned(),
                    |error| format!("cannot run {USERADD}: {error}"),
                );
                blockers.push((
                    account_issue(
                        &account.name,
                        "ensure_user",
                        message,
                        account.sources.clone(),
                    ),
                    permission,
                ));
            }
        }
        if let Some(linger) = account
            .linger
            .as_ref()
            .filter(|linger| linger.needs_change())
        {
            let check = usable_login_manager().and_then(|()| can_set_linger(account.user.as_ref()));
            let permission = matches!(check, Ok(false));
            if check.is_err() || permission {
                let message = check.err().map_or_else(
                    || "changing linger requires administrator privileges".to_owned(),
                    |error| error.to_string(),
                );
                blockers.push((
                    account_issue(&account.name, "linger", message, linger.sources.clone()),
                    permission,
                ));
            }
        }
        for (issue, permission) in blockers {
            plan.incomplete(issue, permission);
        }
    }
}

pub(super) fn create(account: &AccountPlan) -> Result<TargetUser, Issue> {
    let name = &account.name;
    let error =
        |message: String| account_issue(name, "ensure_user", message, account.sources.clone());
    let lookup = || {
        TargetUser::lookup(name)
            .map_err(|cause| error(format!("cannot read account database: {cause}")))
    };
    if let Some(user) = lookup()? {
        return Ok(user);
    }

    let output = command(USERADD)
        .args(["--create-home", "--", name])
        .output()
        .map_err(|cause| error(format!("cannot run {USERADD}: {cause}")))?;
    if !output.status.success() {
        // shadow reports 9 for a duplicate name. Only a real NSS entry satisfies the declaration.
        if output.status.code() == Some(9)
            && let Some(user) = lookup()?
        {
            return Ok(user);
        }
        return Err(error(command_error("useradd", &output)));
    }
    lookup()?.ok_or_else(|| {
        error("useradd succeeded but the account is absent from the account database".to_owned())
    })
}

pub(super) fn set_linger(user: &TargetUser, linger: &LingerPlan) -> Result<(), Issue> {
    let error =
        |message: String| account_issue(&user.name, "linger", message, linger.sources.clone());
    let read =
        || linger_enabled(user).map_err(|cause| error(format!("cannot read linger: {cause}")));
    if read()? == linger.after {
        return Ok(());
    }
    let verb = if linger.after {
        "enable-linger"
    } else {
        "disable-linger"
    };
    let output = command(LOGINCTL)
        .args(["--no-ask-password", verb, "--", &user.uid.to_string()])
        .output()
        .map_err(|cause| error(format!("cannot run {LOGINCTL}: {cause}")))?;
    if !output.status.success() {
        return Err(error(command_error(verb, &output)));
    }
    if read()? != linger.after {
        return Err(error(format!(
            "{verb} succeeded but the requested linger state was not observed"
        )));
    }
    Ok(())
}

pub(super) fn executable(program: &str) -> io::Result<()> {
    faccessat(
        nix::fcntl::AT_FDCWD,
        Path::new(program),
        AccessFlags::X_OK,
        nix::fcntl::AtFlags::AT_EACCESS,
    )
    .map_err(Into::into)
}

fn usable_login_manager() -> io::Result<()> {
    let output = command(LOGINCTL)
        .args(["--no-ask-password", "--no-pager", "list-users"])
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(command_error(
            "query login manager",
            &output,
        )))
    }
}

fn can_set_linger(user: Option<&TargetUser>) -> io::Result<bool> {
    let uid = geteuid();
    if uid.is_root() {
        return Ok(true);
    }
    if !user.is_some_and(|user| user.uid == uid.as_raw()) {
        return Ok(false);
    }

    // pkcheck requires all three fields to identify this process without a PID reuse race.
    let stat = fs::read_to_string("/proc/self/stat")?;
    let start_time = stat
        .rsplit_once(") ")
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .and_then(|field| field.parse::<u64>().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "cannot determine process start time for linger authorization",
            )
        })?;
    let process = format!("{},{start_time},{}", std::process::id(), getuid().as_raw());
    let output = match command(PKCHECK)
        .args(["--action-id", SELF_LINGER, "--process", &process])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1..=3) => Ok(false),
        _ => Err(io::Error::other(command_error(
            "check linger authorization",
            &output,
        ))),
    }
}

pub(super) fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

pub(super) fn command_error(operation: &str, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        format!("{operation} failed ({})", output.status)
    } else {
        format!("{operation} failed ({}): {stderr}", output.status)
    }
}
