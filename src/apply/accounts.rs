use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::{fs, io};

use nix::unistd::{AccessFlags, faccessat, geteuid, getuid};
use zeroize::Zeroizing;

use crate::state::ApplyLock;
use crate::target::accounts::{
    AccountPlan, GroupDatabase, LingerPlan, NOLOGIN, account_issue, linger_enabled, linger_marker,
    password_change, read_local_account, read_passwd, read_shadow,
};
use crate::target::{Issue, Plan, TargetUser, sysusers};

const USERADD: &str = "/usr/bin/useradd";
const USERMOD: &str = "/usr/bin/usermod";
const CHPASSWD: &str = "/usr/bin/chpasswd";
const LOGINCTL: &str = "/usr/bin/loginctl";
const PKCHECK: &str = "/usr/bin/pkcheck";
const SELF_LINGER: &str = "org.freedesktop.login1.set-self-linger";

pub(super) fn preflight(plan: &mut Plan) {
    for index in 0..plan.accounts.len() {
        let account = &plan.accounts[index];
        let mut blockers = Vec::new();
        let create_program = if account.sysuser.is_some() {
            sysusers::PROGRAM
        } else {
            USERADD
        };
        for (needed, program, operation) in [
            (account.create, create_program, "creating the account"),
            (account.needs_usermod(), USERMOD, "updating the account"),
            (
                account.needs_password_update(),
                CHPASSWD,
                "updating the account password",
            ),
        ] {
            if !needed {
                continue;
            }
            let check = executable(program);
            let permission = check.is_ok() && !geteuid().is_root();
            if check.is_err() || permission {
                let message = check.err().map_or_else(
                    || format!("{operation} requires administrator privileges"),
                    |error| format!("cannot run {program}: {error}"),
                );
                blockers.push((
                    account_issue(
                        &account.name,
                        if account.sysuser.is_some() {
                            "systemd_sysuser"
                        } else {
                            "ensure_user"
                        },
                        message,
                        account.sources.clone(),
                    ),
                    permission,
                ));
            }
        }
        if (account.create || account.needs_usermod())
            && account.desired_nologin
            && let Err(error) = executable(NOLOGIN)
        {
            blockers.push((
                account.issue("nologin", format!("cannot run {NOLOGIN}: {error}")),
                error.kind() == io::ErrorKind::PermissionDenied,
            ));
        }
        let mut move_conflict = None;
        if account.move_home
            && !account.create
            && let Some(row) = account
                .attributes
                .iter()
                .find(|row| row.attribute == "home" && row.needs_change)
            && let Some(home) = row.after.as_str()
            && let Err(error) = check_move_destination(home)
        {
            let issue = account.issue("home", &error);
            if error.kind() == io::ErrorKind::AlreadyExists {
                move_conflict = Some(issue);
            } else {
                blockers.push((issue, error.kind() == io::ErrorKind::PermissionDenied));
            }
        }
        if !plan.installing
            && let Some(linger) = account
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
        plan.errors.extend(move_conflict);
        for (issue, permission) in blockers {
            plan.incomplete(issue, permission);
        }
    }
}

pub(super) fn create(account: &AccountPlan, lock: &ApplyLock) -> Result<TargetUser, Issue> {
    let name = &account.name;
    let error =
        |message: String| account_issue(name, "ensure_user", message, account.sources.clone());
    let read = || {
        let passwd =
            read_passwd().map_err(|cause| error(format!("cannot read /etc/passwd: {cause}")))?;
        let local = read_local_account(&passwd, name)
            .map_err(|cause| error(format!("cannot verify local account: {cause}")))?
            .map(|local| local.target());
        Ok::<_, Issue>((passwd, local))
    };
    let (passwd, existing) = read()?;
    if let Some(user) = existing {
        return Ok(user);
    }
    if let Some(uid) = account.desired_uid
        && let Some(other) = passwd.iter().find(|entry| entry.uid == uid)
    {
        return Err(account.issue(
            "uid",
            format!("UID {uid} is already used by {:?}", other.name),
        ));
    }

    let creation = account.creation.as_ref().expect("checked creation plan");
    let mut cmd = command(USERADD);
    lock.inherit_in(&mut cmd);
    if creation.system {
        cmd.arg("--system");
    }
    cmd.arg(if creation.create_home {
        "--create-home"
    } else {
        "--no-create-home"
    });
    if let Some(uid) = account.desired_uid {
        cmd.args(["--uid", &uid.to_string()]);
    }
    if let Some((db, gid)) = group_targets(account)? {
        if let Some(gid) = gid {
            cmd.args(["--gid", &gid.to_string()]);
        }
        if let Some(groups) = &account.desired_groups {
            let groups: Vec<_> = groups
                .desired(&Default::default(), &db, gid)
                .into_iter()
                .collect();
            if !groups.is_empty() {
                cmd.args(["--groups", &groups.join(",")]);
            }
        }
    }
    if let Some(home) = &account.desired_home {
        cmd.args(["--home-dir", home]);
    }
    if let Some(comment) = &account.desired_comment {
        cmd.args(["--comment", comment]);
    }
    if account.desired_nologin {
        cmd.args(["--shell", NOLOGIN]);
    }
    let output = cmd
        .args(["--", name])
        .output()
        .map_err(|cause| error(format!("cannot run {USERADD}: {cause}")))?;
    if !output.status.success() {
        if output.status.code() == Some(9)
            && let Some(user) = read()?.1
        {
            return Ok(user);
        }
        return Err(error(command_error("useradd", &output)));
    }
    read()?.1.ok_or_else(|| {
        error("useradd succeeded but the account is absent from /etc/passwd".to_owned())
    })
}

pub(super) fn create_sysuser(account: &AccountPlan, lock: &ApplyLock) -> Result<TargetUser, Issue> {
    let error = |message: String| account.issue("systemd_sysuser", message);
    let read = |recover_group| {
        sysusers::inspect(&account.name, recover_group)
            .map_err(|cause| error(format!("cannot verify local service identity: {cause}")))
    };
    let recover_group = account
        .sysuser
        .as_ref()
        .is_some_and(|sysuser| sysuser.recover_group);
    if let Some(existing) = read(recover_group)?.user {
        return Ok(existing);
    }
    let mut command = command(sysusers::PROGRAM);
    lock.inherit_in(&mut command);
    let output = command
        .args(["--inline", &sysusers::line(&account.name)])
        .output()
        .map_err(|cause| error(format!("cannot run {}: {cause}", sysusers::PROGRAM)))?;
    if !output.status.success() {
        return Err(error(command_error("systemd-sysusers", &output)));
    }
    read(false)?.user.ok_or_else(|| {
        error("systemd-sysusers did not create the local service account".to_owned())
    })
}

fn group_targets(account: &AccountPlan) -> Result<Option<(GroupDatabase, Option<u32>)>, Issue> {
    if account.desired_primary_group.is_none() && account.desired_groups.is_none() {
        return Ok(None);
    }
    let db = GroupDatabase::read()
        .map_err(|error| account.issue("groups", format!("cannot read /etc/group: {error}")))?;
    let gid = account
        .desired_primary_group
        .as_ref()
        .map(|target| {
            db.resolve(&target.requested).ok_or_else(|| {
                account.issue(
                    "primary_group",
                    format!(
                        "missing primary group {} in /etc/group",
                        serde_json::json!(target.requested)
                    ),
                )
            })
        })
        .transpose()?;
    if let Some(groups) = &account.desired_groups {
        let missing: Vec<_> = groups
            .add
            .iter()
            .filter(|group| db.gid(group).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(account.issue(
                "groups",
                format!("missing supplementary groups in /etc/group: {missing:?}"),
            ));
        }
    }
    Ok(Some((db, gid)))
}

fn check_move_destination(home: &str) -> io::Result<()> {
    match fs::symlink_metadata(home) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("move_home destination {home:?} already exists"),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("cannot inspect move_home destination {home:?}: {error}"),
        )),
    }
}

pub(super) fn sync(account: &AccountPlan, lock: &ApplyLock) -> Result<(TargetUser, bool), Issue> {
    let name = &account.name;
    let read = || {
        read_passwd().map_err(|error| {
            account.issue("ensure_user", format!("cannot read /etc/passwd: {error}"))
        })
    };
    let local = |passwd| {
        read_local_account(passwd, name)
            .map_err(|error| {
                account.issue(
                    "ensure_user",
                    format!("cannot verify local account: {error}"),
                )
            })?
            .ok_or_else(|| account.issue("ensure_user", "account disappeared from /etc/passwd"))
    };
    let passwd = read()?;
    let before = local(&passwd)?;
    if let Some(uid) = account.desired_uid
        && let Some(other) = passwd
            .iter()
            .find(|entry| entry.uid == uid && &entry.name != name)
    {
        return Err(account.issue(
            "uid",
            format!("UID {uid} is already used by {:?}", other.name),
        ));
    }
    let groups = group_targets(account)?;
    let desired_gid = groups.as_ref().and_then(|(_, gid)| *gid);
    let mut flags = Vec::new();
    let home = account
        .desired_home
        .as_ref()
        .filter(|home| **home != before.home);
    if let Some(home) = home
        && account.move_home
        && !account.create
    {
        check_move_destination(home).map_err(|error| account.issue("home", error))?;
        flags.push("--move-home".to_owned());
    }
    for (flag, value) in [
        (
            "--uid",
            account
                .desired_uid
                .filter(|uid| *uid != before.uid)
                .map(|uid| uid.to_string()),
        ),
        (
            "--gid",
            desired_gid
                .filter(|gid| *gid != before.gid)
                .map(|gid| gid.to_string()),
        ),
        ("--home", home.cloned()),
        (
            "--comment",
            account
                .desired_comment
                .as_ref()
                .filter(|comment| **comment != before.comment)
                .cloned(),
        ),
        (
            "--shell",
            (account.desired_nologin && before.shell != NOLOGIN).then(|| NOLOGIN.to_owned()),
        ),
    ] {
        if let Some(value) = value {
            flags.extend([flag.to_owned(), value]);
        }
    }
    let mut desired_groups = None;
    if let Some((db, _)) = &groups
        && let Some(target) = &account.desired_groups
    {
        let current = db.supplementary(name, Some(before.gid));
        let gid = Some(desired_gid.unwrap_or(before.gid));
        let desired = target.desired(&current, db, gid);
        if desired != current || desired != db.supplementary(name, gid) {
            let csv = desired
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(",");
            flags.extend(["--groups".to_owned(), csv]);
        }
        desired_groups = Some(desired);
    }
    if !flags.is_empty() {
        run_usermod(account, lock, "update", &flags)?;
    }
    let password_changed = sync_password(account, before, lock)?;

    let passwd = read()?;
    let after = local(&passwd)?;
    for (attribute, matches) in [
        (
            "uid",
            account.desired_uid.is_none_or(|uid| uid == after.uid),
        ),
        (
            "primary_group",
            desired_gid.is_none_or(|gid| gid == after.gid),
        ),
        (
            "home",
            account
                .desired_home
                .as_ref()
                .is_none_or(|home| *home == after.home),
        ),
        (
            "comment",
            account
                .desired_comment
                .as_ref()
                .is_none_or(|comment| *comment == after.comment),
        ),
        (
            "nologin",
            !account.desired_nologin || after.shell == NOLOGIN,
        ),
    ] {
        if !matches {
            return Err(account.issue(
                attribute,
                "requested account attribute was not observed after update",
            ));
        }
    }
    if let Some(desired_groups) = desired_groups {
        let db = GroupDatabase::read()
            .map_err(|error| account.issue("groups", format!("cannot read /etc/group: {error}")))?;
        if db.supplementary(name, Some(after.gid)) != desired_groups {
            return Err(account.issue(
                "groups",
                "requested supplementary groups were not observed after update",
            ));
        }
    }
    Ok((after.target(), !flags.is_empty() || password_changed))
}

fn run_usermod(
    account: &AccountPlan,
    lock: &ApplyLock,
    attribute: &'static str,
    flags: &[impl AsRef<std::ffi::OsStr>],
) -> Result<(), Issue> {
    let mut cmd = command(USERMOD);
    lock.inherit_in(&mut cmd);
    let status = cmd
        .args(flags)
        .args(["--", &account.name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| account.issue(attribute, format!("cannot run {USERMOD}: {error}")))?;
    if !status.success() {
        return Err(account.issue(attribute, format!("usermod failed ({status})")));
    }
    Ok(())
}

fn sync_password(
    account: &AccountPlan,
    local: &crate::target::accounts::LocalAccount,
    lock: &ApplyLock,
) -> Result<bool, Issue> {
    let hash = account.password_material.as_deref().map(String::as_str);
    if hash.is_none() && account.desired_locked.is_none() {
        return Ok(false);
    }
    if !local.uses_shadow {
        let attribute = if hash.is_some() { "password" } else { "locked" };
        return Err(account.issue(
            attribute,
            "account must use shadow passwords (/etc/passwd password field must be \"x\")",
        ));
    }
    let changes = || {
        let raw = read_shadow(&account.name).map_err(|error| {
            account.issue("password", format!("cannot read /etc/shadow: {error}"))
        })?;
        password_change(&raw, hash, account.desired_locked)
            .map_err(|error| account.issue("locked", error))
    };
    let mut change = changes()?;
    let updated = change.write || change.lock.is_some();
    if change.write {
        write_password(
            account,
            lock,
            hash.expect("password update requires a hash"),
            change.write_locked,
        )?;
        change = changes()?;
        if change.write {
            return Err(account.issue(
                "password",
                "requested password hash was not observed after update",
            ));
        }
    }
    if let Some(locked) = change.lock {
        run_usermod(account, lock, "locked", &[if locked { "-L" } else { "-U" }])?;
        let after = changes()?;
        if after.write || after.lock.is_some() {
            return Err(account.issue(
                "locked",
                "requested password lock state was not observed after update",
            ));
        }
    }
    Ok(updated)
}

fn write_password(
    account: &AccountPlan,
    lock: &ApplyLock,
    hash: &str,
    locked: bool,
) -> Result<(), Issue> {
    let issue = |message: String| account.issue("password", message);
    let mut input = Zeroizing::new(String::with_capacity(account.name.len() + hash.len() + 3));
    input.push_str(&account.name);
    input.push(':');
    if locked {
        input.push('!');
    }
    input.push_str(hash);
    input.push('\n');
    let mut cmd = command(CHPASSWD);
    lock.inherit_in(&mut cmd);
    let mut child = cmd
        .arg("-e")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| issue(format!("cannot run {CHPASSWD}: {error}")))?;
    let written = child
        .stdin
        .take()
        .expect("chpasswd stdin is piped")
        .write_all(input.as_bytes());
    drop(input);
    let status = child
        .wait()
        .map_err(|error| issue(format!("cannot wait for {CHPASSWD}: {error}")))?;
    if !status.success() {
        return Err(issue(format!("chpasswd failed ({status})")));
    }
    written.map_err(|error| issue(format!("cannot write to chpasswd stdin: {error}")))
}

pub(super) fn set_linger(
    user: &TargetUser,
    linger: &LingerPlan,
    installing: bool,
) -> Result<(), Issue> {
    let error =
        |message: String| account_issue(&user.name, "linger", message, linger.sources.clone());
    let read =
        || linger_enabled(user).map_err(|cause| error(format!("cannot read linger: {cause}")));
    if read()? == linger.after {
        return Ok(());
    }
    if installing {
        return write_linger_marker(user, linger.after).map_err(|cause| error(cause.to_string()));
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

fn write_linger_marker(user: &TargetUser, enabled: bool) -> io::Result<()> {
    let marker = linger_marker(user)?;
    let parent = marker.parent().expect("linger marker has a parent");
    if enabled {
        for path in [
            parent
                .parent()
                .expect("systemd state directory has a parent"),
            parent,
        ] {
            let directory = crate::target::open_parent(path)?
                .ok_or_else(|| io::Error::other("missing parent of systemd state directory"))?;
            let child = crate::target::descriptor_path(&directory).join(
                path.file_name()
                    .expect("systemd state directory has a name"),
            );
            match fs::create_dir(&child) {
                Ok(()) => fs::File::open(crate::target::descriptor_path(&directory))?.sync_all()?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }
    let directory = crate::target::open_parent(&marker)?;
    let Some(directory) = directory else {
        return if enabled {
            Err(io::Error::other("linger directory disappeared"))
        } else {
            Ok(())
        };
    };
    let marker = crate::target::descriptor_path(&directory)
        .join(marker.file_name().expect("linger marker has a file name"));
    if enabled {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&marker)?;
    } else {
        fs::remove_file(&marker)?;
    }
    fs::File::open(crate::target::descriptor_path(&directory))?.sync_all()?;
    if linger_enabled(user)? != enabled {
        return Err(io::Error::other(
            "failed to attain requested persisted linger state",
        ));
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
