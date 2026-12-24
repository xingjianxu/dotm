use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl, open};
use nix::libc;
use nix::sys::signal::{Signal, killpg};
use nix::sys::stat::{Mode, fstat};
use nix::unistd::{
    Gid, Pid, Uid, getegid, geteuid, getgrouplist, getgroups, setgid, setgroups, setuid,
};

use crate::state::ApplyStore;
use crate::target::actions::{Action, ActionStatus};
use crate::target::withdrawal::{Decision, Decisions};
use crate::target::{Issue, Plan, ResourceKind, TargetUser};

pub(super) fn preflight(plan: &mut Plan, decisions: Option<&Decisions>) {
    let mut failures = Vec::new();
    for action in &plan.actions {
        if plan.installing && !action.run_on_install {
            continue;
        }
        let confirmed_deletion = decisions.is_some_and(|decisions| {
            plan.delete_candidates.iter().any(|candidate| {
                action.watch.contains(&candidate.path)
                    && decisions.get(&candidate.path).is_some_and(|entry| {
                        matches!(entry.action, Decision::Delete | Decision::Restore)
                            && candidate.fingerprint_for(entry.action) == entry.fingerprint
                    })
            })
        });
        let automatic_deletion = plan
            .automatic_withdrawals
            .iter()
            .any(|candidate| action.watch.contains(&candidate.path));
        if (action.status.is_some() || confirmed_deletion || automatic_deletion)
            && let Err(error) = credentials(action)
        {
            let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
            failures.push((issue(action, error), permission_denied));
        }
    }
    for (issue, permission_denied) in failures {
        plan.incomplete(issue, permission_denied);
    }
}

pub(super) fn check_privilege(action: &Action) -> io::Result<()> {
    credentials(action).map(drop)
}

type Credentials = (Uid, Gid, Vec<Gid>);

fn credentials(action: &Action) -> io::Result<Option<Credentials>> {
    let Some(user) = &action.user else {
        return if geteuid().is_root() {
            Ok(None)
        } else {
            Err(denied("system action requires root"))
        };
    };
    user_credentials(user, "action")
}

pub(super) fn check_validation_privilege(
    user: Option<&TargetUser>,
    kind: ResourceKind,
) -> io::Result<()> {
    if let Some(user) = user {
        user_credentials(user, &format!("{} validation", kind.as_str()))?;
    }
    Ok(())
}

pub(super) fn check_login_shell_access(user: &TargetUser, path: &str) -> Result<(), String> {
    let credentials =
        user_credentials(user, "login shell validation").map_err(|error| error.to_string())?;
    let mut command = Command::new("/usr/bin/test");
    command.env_clear().args(["-x", path]);
    run_command(command, credentials, Duration::from_secs(10), false, None).map_err(|error| {
        format!(
            "{path} is not executable by account {:?}: {error}",
            user.name
        )
    })
}

fn user_credentials(user: &TargetUser, operation: &str) -> io::Result<Option<Credentials>> {
    let current = geteuid();
    let uid = Uid::from_raw(user.uid);
    let gid = Gid::from_raw(user.gid);
    let username = CString::new(user.name.as_bytes()).map_err(io::Error::other)?;
    let groups = getgrouplist(&username, gid)?;
    if current.is_root() {
        return Ok(Some((uid, gid, groups)));
    }
    if current == uid && getegid() == gid {
        let present: std::collections::BTreeSet<_> = getgroups()?
            .into_iter()
            .filter(|&group| group != gid)
            .map(Gid::as_raw)
            .collect();
        let expected = groups
            .into_iter()
            .filter(|&group| group != gid)
            .map(Gid::as_raw)
            .collect();
        if present == expected {
            return Ok(None);
        }
    }
    Err(denied(format!(
        "{operation} requires account {} and its groups",
        user.name
    )))
}

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

fn issue(action: &Action, error: impl std::fmt::Display) -> Issue {
    let scope = action.account.as_deref().unwrap_or("system");
    Issue {
        attribute: Some("action"),
        sources: action.sources.clone(),
        ..Issue::message(format!("{scope} action {:?}: {error}", action.name))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Phase {
    PreStart,
    PostStart,
}

pub(super) fn run(
    actions: &mut [Action],
    store: &mut ApplyStore<'_>,
    run: i64,
    phase: Phase,
    executable: Option<&Path>,
) -> Result<(), Issue> {
    let pending = store
        .pending_actions()
        .map_err(|error| Issue::message(error.to_string()))?;
    for action in actions
        .iter_mut()
        .filter(|action| action.is_pre_start() == (phase == Phase::PreStart))
    {
        action.paths.clear();
        action.status = None;
        for entry in &pending {
            if action.matches(entry) {
                action.add_trigger(&entry.path, entry.status);
            }
        }
    }
    // If a command fails, unrelated pending actions remain queued for the next apply.
    for action in actions.iter_mut().filter(|action| {
        action.status.is_some() && action.is_pre_start() == (phase == Phase::PreStart)
    }) {
        if let Some(crate::target::systemd::BuiltinAction::UnitChange { unit, triggers, .. }) =
            &action.systemd_builtin
        {
            let mode = action
                .paths
                .iter()
                .filter_map(|path| triggers.get(path))
                .copied()
                .max()
                .unwrap_or(crate::target::systemd::UnitReloadMode::Reload);
            action.name = format!("{} {}", mode.systemctl_arg(), unit);
        }
        store
            .start_action(run, action)
            .map_err(|error| issue(action, error))?;
        let result = match &action.systemd_builtin {
            Some(crate::target::systemd::BuiltinAction::DaemonReload(manager)) => manager
                .reload()
                .map(|called| {
                    if called {
                        ActionStatus::Succeeded
                    } else {
                        ActionStatus::SkippedOffline
                    }
                })
                .map_err(|error| error.to_string()),
            Some(crate::target::systemd::BuiltinAction::TmpfilesCreate(manager)) => manager
                .apply_tmpfiles(&action.paths)
                .map(|()| ActionStatus::Succeeded)
                .map_err(|error| error.to_string()),
            Some(crate::target::systemd::BuiltinAction::UnitChange {
                manager,
                unit,
                triggers,
                start_guard,
                ..
            }) => {
                let mode = action
                    .paths
                    .iter()
                    .filter_map(|path| triggers.get(path))
                    .copied()
                    .max()
                    .unwrap_or(crate::target::systemd::UnitReloadMode::Reload);
                let guard = mode == crate::target::systemd::UnitReloadMode::Restart
                    && !start_guard.is_empty();
                let checked = if guard {
                    crate::target::systemd::check_active_conflicts(manager, start_guard)
                } else {
                    Ok(())
                };
                checked
                    .and_then(|()| manager.change_unit(unit, mode, guard))
                    .map(|called| {
                        if called {
                            ActionStatus::Succeeded
                        } else {
                            ActionStatus::SkippedOffline
                        }
                    })
                    .map_err(|error| error.to_string())
            }
            None => execute(action, executable, false).map(|()| ActionStatus::Succeeded),
        };
        action.status = Some(result.as_ref().copied().unwrap_or(ActionStatus::Failed));
        store
            .finish_action(run, action, result.as_ref().err().map(String::as_str))
            .map_err(|error| {
                action.status = Some(ActionStatus::Unknown);
                issue(action, error)
            })?;
        if let Err(error) = result {
            return Err(issue(action, error));
        }
    }
    Ok(())
}

pub(super) fn run_install(
    actions: &mut [Action],
    store: &mut ApplyStore<'_>,
    run: i64,
    install_id: &str,
    executable: Option<&Path>,
) -> Result<(), Issue> {
    for action in actions.iter_mut().filter(|action| action.run_on_install) {
        if !store
            .begin_install_action(install_id, run, action)
            .map_err(|error| issue(action, error))?
        {
            action.status = Some(ActionStatus::AlreadySucceeded);
            continue;
        }
        let result = execute(action, executable, true);
        let success = result.is_ok();
        store
            .finish_install_action(run, action, success)
            .map_err(|error| {
                action.status = Some(ActionStatus::Unknown);
                issue(action, error)
            })?;
        action.status = Some(if success {
            ActionStatus::Succeeded
        } else {
            ActionStatus::Failed
        });
        result.map_err(|error| issue(action, error))?;
    }
    Ok(())
}

fn execute(action: &Action, executable: Option<&Path>, installing: bool) -> Result<(), String> {
    let credentials = credentials(action).map_err(|error| error.to_string())?;
    // The helper reads the user's deployed snapshot only after dropping to
    // that account. It execs the real action in the same monitored process.
    let mut command = match (action.user.as_ref(), executable) {
        (Some(_), Some(executable)) => {
            let mut command = Command::new(executable);
            command
                .args(["__action-env-exec", "--"])
                .arg(&action.command[0]);
            command
        }
        _ => Command::new(&action.command[0]),
    };
    command.args(&action.command[1..]);
    command_environment(&mut command, action.user.as_ref());
    if installing {
        super::installation::command_environment(&mut command);
    }
    run_command(
        command,
        credentials,
        Duration::from_secs(action.timeout),
        installing,
        None,
    )
}

pub(super) fn run_validation(
    command: &[String],
    staged_path: &Path,
    staged_parent: Option<&File>,
    kind: ResourceKind,
    user: Option<&TargetUser>,
    sensitive: bool,
    installing: bool,
) -> io::Result<()> {
    let credentials = match user {
        Some(user) => user_credentials(user, &format!("{} validation", kind.as_str()))?,
        None => None,
    };
    let mut validator = Command::new(&command[0]);
    // Keep the relative referent anchored in the same directory as publication.
    let directory = if kind == ResourceKind::Symlink {
        Some(ValidationDirectory {
            fd: staged_parent
                .expect("symlink staging has a parent")
                .as_raw_fd(),
            public_path: CString::new(
                staged_path
                    .parent()
                    .expect("temporary link has a parent")
                    .as_os_str()
                    .as_encoded_bytes(),
            )?,
        })
    } else {
        None
    };
    let pinned_path = directory.as_ref().map(|directory| {
        PathBuf::from(format!("/proc/self/fd/{}", directory.fd))
            .join(staged_path.file_name().expect("temporary link has a name"))
    });
    let staged_path = pinned_path.as_deref().unwrap_or(staged_path);
    validator.args(command[1..].iter().map(|argument| {
        if argument == "%s" {
            staged_path.as_os_str()
        } else {
            OsStr::new(argument)
        }
    }));
    command_environment(&mut validator, user);
    if installing {
        super::installation::command_environment(&mut validator);
    }
    run_command(
        validator,
        credentials,
        Duration::from_secs(30),
        sensitive || installing,
        directory,
    )
    .map_err(|mut diagnostic| {
        if sensitive {
            diagnostic.push_str(" (output redacted for sensitive file)");
        }
        io::Error::other(format!("{} validation failed: {diagnostic}", kind.as_str()))
    })
}

fn command_environment(command: &mut Command, user: Option<&TargetUser>) {
    command
        .env_clear()
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/bin")
        .current_dir("/");
    if let Some(user) = user {
        command
            .env("HOME", &user.home)
            .env("USER", &user.name)
            .env("LOGNAME", &user.name)
            .current_dir(&user.home);
    } else if geteuid().is_root() {
        command
            .env("HOME", "/root")
            .env("USER", "root")
            .env("LOGNAME", "root");
    }
}

struct ValidationDirectory {
    fd: RawFd,
    public_path: CString,
}

impl ValidationDirectory {
    fn inherit(&self, identity_changed: bool) -> io::Result<()> {
        // The parent keeps the descriptor alive until the validator exits.
        let pinned = unsafe { BorrowedFd::borrow_raw(self.fd) };
        if identity_changed {
            // A directory descriptor skips ancestor search checks. Before passing it
            // on, confirm that the validator's identity can open that same directory.
            let accessible = open(
                self.public_path.as_c_str(),
                OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )?;
            let expected = fstat(pinned)?;
            let actual = fstat(accessible)?;
            if (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        fcntl(pinned, FcntlArg::F_SETFD(FdFlag::empty()))?;
        Ok(())
    }
}

fn run_command(
    mut command: Command,
    credentials: Option<Credentials>,
    timeout: Duration,
    sensitive: bool,
    validation_directory: Option<ValidationDirectory>,
) -> Result<(), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let parent = nix::unistd::getpid();
    // The child runs only syscalls here, before exec. Set the parent-death signal
    // after changing credentials, because Linux clears it across those changes.
    unsafe {
        command.pre_exec(move || {
            if let Some((uid, gid, groups)) = &credentials {
                setgroups(groups)?;
                setgid(*gid)?;
                setuid(*uid)?;
            }
            if let Some(directory) = &validation_directory {
                directory.inherit(credentials.is_some())?;
            }
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            if nix::unistd::getppid() != parent {
                return Err(io::Error::other(
                    "apply process exited before starting command",
                ));
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start: {error}"))?;
    let result = monitor(&mut child, timeout);
    if result.is_err() {
        terminate(&mut child);
    }
    let (status, stdout, stderr) = result.map_err(|error| error.to_string())?;
    match status {
        Some(status) if status.success() => Ok(()),
        status => {
            let mut diagnostic = status.map_or_else(
                || format!("timed out after {} seconds", timeout.as_secs()),
                |status| format!("exited with {status}"),
            );
            if !sensitive {
                stdout.decorate(&mut diagnostic, "stdout");
                stderr.decorate(&mut diagnostic, "stderr");
            }
            Err(diagnostic)
        }
    }
}

const CAPTURE_LIMIT: usize = 4096;

#[derive(Default)]
struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Capture {
    fn drain(&mut self, mut pipe: impl Read) -> io::Result<()> {
        let mut buffer = [0; 8192];
        // Bound the work per tick so a continuously writing child cannot defer the timeout.
        for _ in 0..16 {
            let count = match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let available = count.min(CAPTURE_LIMIT - self.bytes.len());
            self.bytes.extend_from_slice(&buffer[..available]);
            self.truncated |= available < count;
        }
        Ok(())
    }

    fn decorate(self, diagnostic: &mut String, stream: &str) {
        if !self.bytes.is_empty() {
            use std::fmt::Write;
            let _ = write!(
                diagnostic,
                "; {stream}: {}",
                String::from_utf8_lossy(&self.bytes)
            );
            if self.truncated {
                diagnostic.push_str(" [truncated]");
            }
        }
    }
}

fn monitor(
    child: &mut Child,
    timeout: Duration,
) -> io::Result<(Option<ExitStatus>, Capture, Capture)> {
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    for pipe in [stdout.as_fd(), stderr.as_fd()] {
        fcntl(pipe, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
    }
    let mut out = Capture::default();
    let mut err = Capture::default();
    let start = Instant::now();
    let status = loop {
        out.drain(&mut stdout)?;
        err.drain(&mut stderr)?;
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            terminate(child);
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    out.drain(&mut stdout)?;
    err.drain(&mut stderr)?;
    Ok((status, out, err))
}

fn terminate(child: &mut Child) {
    let _ = killpg(Pid::from_raw(child.id() as i32), Signal::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}
