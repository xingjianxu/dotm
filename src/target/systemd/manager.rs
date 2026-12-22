use std::collections::BTreeSet;
use std::ffi::{CString, OsStr};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use nix::unistd::{Gid, Uid, User, geteuid, getgrouplist, setgid, setgroups, setuid};

use crate::target::TargetUser;

pub(in crate::target) const USER_UNIT_VALUES_SUBDIR: &str = "dotm/environment/units";

#[derive(Clone, Debug)]
pub struct Manager {
    pub user: Option<TargetUser>,
    config_home: PathBuf,
    installing: bool,
}

impl Manager {
    pub fn system() -> Self {
        Self::system_for_mode(false)
    }

    pub(crate) fn system_for_mode(installing: bool) -> Self {
        Self {
            user: None,
            config_home: PathBuf::from("/etc"),
            installing,
        }
    }

    pub fn for_user(user: TargetUser) -> Self {
        Self::user_for_mode(user, false)
    }

    pub(crate) fn user_for_mode(user: TargetUser, installing: bool) -> Self {
        let config_home = (!installing)
            .then(|| manager_config_home(user.uid))
            .flatten()
            .unwrap_or_else(|| user.home.join(".config"));
        Self {
            user: Some(user),
            config_home,
            installing,
        }
    }

    pub fn account(name: &str) -> io::Result<Option<Self>> {
        Self::account_for_mode(name, false)
    }

    pub(crate) fn account_for_mode(name: &str, installing: bool) -> io::Result<Option<Self>> {
        Ok(User::from_name(name)?.map(|user| {
            Self::user_for_mode(
                TargetUser {
                    name: user.name,
                    home: user.dir,
                    uid: user.uid.as_raw(),
                    gid: user.gid.as_raw(),
                },
                installing,
            )
        }))
    }

    pub fn config_home(&self) -> &Path {
        &self.config_home
    }

    pub fn unit_dir(&self) -> PathBuf {
        self.config_home.join(if self.user.is_some() {
            "systemd/user"
        } else {
            "systemd/system"
        })
    }

    pub(in crate::target) fn unit_values_dir(&self) -> PathBuf {
        if self.user.is_some() {
            self.config_home.join(USER_UNIT_VALUES_SUBDIR)
        } else {
            PathBuf::from("/etc/dotm/.current/environment/units")
        }
    }

    pub fn tmpfiles_dir(&self) -> PathBuf {
        self.config_home.join(if self.user.is_some() {
            "user-tmpfiles.d"
        } else {
            "tmpfiles.d"
        })
    }

    pub(super) fn validate_config_home(&self) -> io::Result<()> {
        let Some(user) = &self.user else {
            return Ok(());
        };
        let path = self.config_home();
        if path.components().any(|part| part == Component::ParentDir) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the user's systemd configuration path contains '..'",
            ));
        }
        if path.starts_with(&user.home) {
            return Ok(());
        }
        // XDG_CONFIG_HOME must not direct privileged writes into another user's directory.
        match crate::target::withdrawal::observe(path) {
            Ok(Some(directory))
                if directory.kind() == crate::target::ResourceKind::Directory
                    && directory.metadata.uid() == user.uid =>
            {
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Err(io::Error::new(
                error.kind(),
                format!("cannot inspect the user's systemd configuration directory: {error}"),
            )),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a systemd configuration directory outside the home must be an existing directory owned by the target user",
            )),
        }
    }

    pub fn name(&self) -> &str {
        self.user.as_ref().map_or("system", |user| &user.name)
    }

    pub fn can_write(&self) -> bool {
        let uid = geteuid();
        uid.is_root()
            || self
                .user
                .as_ref()
                .is_some_and(|user| user.uid == uid.as_raw())
    }

    pub fn online(&self) -> io::Result<bool> {
        if self.installing {
            return Ok(false);
        }
        if self.user.is_none() {
            return Ok(true);
        }
        let output = self.command(false)?.arg("show-environment").output()?;
        if output.status.success() {
            return Ok(true);
        }
        let error = String::from_utf8_lossy(&output.stderr);
        if error.contains("No such file or directory")
            || error.contains("Connection refused")
            || error.contains("No medium found")
        {
            return Ok(false);
        }
        Err(command_error("connect to user manager", &output))
    }

    pub fn command(&self, offline: bool) -> io::Result<Command> {
        if self.installing && !offline {
            return Err(io::Error::other(
                "runtime systemd access is unavailable during installation",
            ));
        }
        let mut command = systemctl();
        if let Some(user) = &self.user {
            let uid = Uid::from_raw(user.uid);
            let gid = Gid::from_raw(user.gid);
            let caller = geteuid();
            if caller.is_root() && caller != uid {
                let name = CString::new(user.name.as_bytes()).map_err(io::Error::other)?;
                let groups = getgrouplist(&name, gid)?;
                // These are identity syscalls, executed after fork and before exec.
                unsafe {
                    command.pre_exec(move || {
                        setgroups(&groups)?;
                        setgid(gid)?;
                        setuid(uid)?;
                        Ok(())
                    });
                }
            } else if caller != uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "requires the target user or root",
                ));
            }
            command
                .arg("--user")
                .env("HOME", &user.home)
                .env("USER", &user.name)
                .env("LOGNAME", &user.name)
                .env("XDG_CONFIG_HOME", &self.config_home)
                .env("XDG_RUNTIME_DIR", format!("/run/user/{}", user.uid));
        }
        if self.installing {
            command.env("SYSTEMD_OFFLINE", "1");
        }
        if offline {
            command.arg("--root=/");
        }
        Ok(command)
    }

    pub fn reload(&self) -> io::Result<bool> {
        if !self.online()? {
            // At the next login the manager starts from the current files.
            return Ok(false);
        }
        checked(
            "daemon-reload",
            self.command(false)?.arg("daemon-reload").output()?,
        )
        .map(|()| true)
    }

    pub(crate) fn change_unit(
        &self,
        unit: &str,
        mode: super::UnitReloadMode,
        lenient: bool,
    ) -> io::Result<bool> {
        if !self.online()? {
            return Ok(false);
        }
        let operation = mode.systemctl_arg();
        let mut command = self.command(false)?;
        if lenient {
            command.arg("--job-mode=lenient");
        }
        checked(operation, command.args([operation, "--", unit]).output()?).map(|()| true)
    }

    pub fn apply_tmpfiles(&self, paths: &BTreeSet<PathBuf>) -> io::Result<()> {
        if self.installing {
            return Err(io::Error::other(
                "immediate tmpfiles creation is unavailable during installation",
            ));
        }
        let existing: Vec<_> = paths.iter().filter(|path| path.is_file()).collect();
        if existing.is_empty() {
            return Ok(());
        }
        let mut command = Command::new("/usr/bin/systemd-tmpfiles");
        command
            .stdin(Stdio::null())
            .env_clear()
            .env("LC_ALL", "C")
            .env("PATH", "/usr/bin");
        if let Some(user) = &self.user {
            let uid = Uid::from_raw(user.uid);
            let gid = Gid::from_raw(user.gid);
            let caller = geteuid();
            if caller.is_root() && caller != uid {
                let name = CString::new(user.name.as_bytes()).map_err(io::Error::other)?;
                let groups = getgrouplist(&name, gid)?;
                // These are identity syscalls, executed after fork and before exec.
                unsafe {
                    command.pre_exec(move || {
                        setgroups(&groups)?;
                        setgid(gid)?;
                        setuid(uid)?;
                        Ok(())
                    });
                }
            } else if caller != uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "requires the target user or root",
                ));
            }
            command
                .arg("--user")
                .env("HOME", &user.home)
                .env("USER", &user.name)
                .env("LOGNAME", &user.name)
                .env("XDG_CONFIG_HOME", &self.config_home);
            let runtime_dir = format!("/run/user/{}", user.uid);
            if Path::new(&runtime_dir).is_dir() {
                command.env("XDG_RUNTIME_DIR", runtime_dir);
            }
        }
        command.args(["--create", "--"]).args(&existing);
        checked_tool("systemd-tmpfiles", "--create", command.output()?)
    }

    pub(super) fn enabled(&self, name: &str) -> io::Result<bool> {
        let output = self
            .command(true)?
            .args(["is-enabled", "--", name])
            .output()?;
        let state = String::from_utf8_lossy(&output.stdout);
        match state.trim() {
            "enabled" | "enabled-runtime" | "alias" => Ok(true),
            "disabled" | "static" | "indirect" | "masked" | "masked-runtime" | "generated"
            | "transient" | "linked" | "linked-runtime" | "not-found" | "bad" => Ok(false),
            "" if output.status.code() == Some(1)
                && String::from_utf8_lossy(&output.stderr)
                    .contains("No such file or directory") =>
            {
                Ok(false)
            }
            _ => Err(command_error("read unit enablement", &output)),
        }
    }

    pub(super) fn active_state(&self, name: &str) -> io::Result<String> {
        let output = self
            .command(false)?
            .args(["show", "--property=ActiveState", "--value", "--", name])
            .output()?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(command_error(
                &format!("read active state for {name}"),
                &output,
            ))
        }
    }

    pub(super) fn running(&self, name: &str) -> io::Result<bool> {
        let output = self
            .command(false)?
            .args(["is-active", "--", name])
            .output()?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(3 | 4) => Ok(false),
            _ => Err(command_error("read unit active state", &output)),
        }
    }
}

fn systemctl() -> Command {
    let mut command = Command::new("/usr/bin/systemctl");
    command
        .args(["--no-pager", "--no-ask-password"])
        .stdin(Stdio::null())
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin");
    command
}

fn manager_config_home(uid: u32) -> Option<PathBuf> {
    let output = systemctl()
        .args([
            "show",
            "--property=MainPID",
            "--value",
            "--",
            &format!("user@{uid}.service"),
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let pid = std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    if pid == 0 {
        return None;
    }
    let environment = fs::read(format!("/proc/{pid}/environ")).ok()?;
    let value = environment
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(b"XDG_CONFIG_HOME="))?;
    let path = Path::new(OsStr::from_bytes(value));
    path.is_absolute().then(|| path.to_owned())
}

pub(super) fn checked(operation: &str, output: Output) -> io::Result<()> {
    checked_tool("systemctl", operation, output)
}

fn checked_tool(tool: &str, operation: &str, output: Output) -> io::Result<()> {
    if output.status.success() {
        Ok(())
    } else {
        Err(tool_error(tool, operation, &output))
    }
}

fn command_error(operation: &str, output: &Output) -> io::Error {
    tool_error("systemctl", operation, output)
}

fn tool_error(tool: &str, operation: &str, output: &Output) -> io::Error {
    let error = String::from_utf8_lossy(&output.stderr);
    let kind = if error.contains("Access denied")
        || error.contains("Permission denied")
        || error.contains("Interactive authentication required")
    {
        io::ErrorKind::PermissionDenied
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(
        kind,
        format!("{tool} {operation}: {} ({})", error.trim(), output.status),
    )
}
