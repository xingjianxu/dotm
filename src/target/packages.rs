use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use nix::fcntl::{AT_FDCWD, AtFlags};
use nix::libc;
use nix::unistd::{AccessFlags, User, faccessat, geteuid};
use serde::{Deserialize, Serialize};

use crate::bundle::VerifiedBundle;
use crate::config::MachineSettings;
use crate::packages::{Declarations, valid_name};
use crate::state::PackageGroups;

use super::{Issue, Plan};

const PACMAN: &str = "/usr/bin/pacman";
const PARU: &str = "/usr/bin/paru";
const SUDO: &str = "/usr/bin/sudo";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PackagePlan {
    pub official: Vec<String>,
    pub aur: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aur_user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aur_authorization: Option<AurAuthorization>,
    #[serde(skip)]
    group_members: BTreeSet<String>,
    #[serde(skip)]
    pub(crate) preinstalled_groups: Option<PackageGroups>,
    #[serde(skip)]
    account: Option<User>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AurAuthorization {
    CheckedAtInstall,
}

impl PackagePlan {
    pub fn is_empty(&self) -> bool {
        self.official.is_empty() && self.aur.is_empty()
    }
}

pub(crate) fn plan(
    bundle: &VerifiedBundle,
    machine: &MachineSettings,
    report: &mut Plan,
    applying: bool,
) {
    let requests = match Declarations::read(&bundle.manifest.declarations) {
        Ok(requests) => requests,
        Err(error) => {
            report.errors.push(Issue::message(error));
            return;
        }
    };
    if requests.is_empty() {
        return;
    }
    report.packages = match missing(
        &requests,
        report.installed_package_groups.as_ref(),
        applying,
    ) {
        Ok(missing) => missing,
        Err(error) => {
            report.incomplete(Issue::message(error.to_string()), false);
            return;
        }
    };
    if applying && !report.packages.official.is_empty() && !geteuid().is_root() {
        report.incomplete(
            Issue::message("installing official packages requires administrator privileges"),
            true,
        );
    }
    if report.packages.aur.is_empty() {
        return;
    }
    let name = machine
        .aur_user
        .as_deref()
        .or(bundle.manifest.default_user.as_deref());
    let account = match aur_account(name) {
        Ok(account) => account,
        Err(error) => {
            report.incomplete(Issue::message(error.to_string()), false);
            return;
        }
    };
    report.packages.aur_user = Some(account.name.clone());
    let access = can_run_as(&account);
    if let Err(error) = aur_prerequisites(&report.packages.official) {
        report.incomplete(Issue::message(error.to_string()), false);
        return;
    }
    if !access {
        if applying {
            report.incomplete(
                Issue::message(format!(
                    "switching to AUR build account {:?} requires administrator privileges",
                    account.name
                )),
                true,
            );
        }
    } else if let Err(error) = check_aur_sudo(&account) {
        report.incomplete(Issue::message(error.to_string()), false);
        return;
    }
    report.packages.aur_authorization = Some(AurAuthorization::CheckedAtInstall);
    report.packages.account = Some(account);
}

pub(crate) fn plan_install(
    bundle: &VerifiedBundle,
    report: &mut Plan,
    prior_groups: Option<PackageGroups>,
) {
    let requests = match Declarations::read(&bundle.manifest.declarations) {
        Ok(requests) => requests,
        Err(error) => {
            report.errors.push(Issue::message(error));
            return;
        }
    };
    match missing_preinstalled(&requests, prior_groups) {
        Ok(packages) => {
            report.packages = packages;
            if !report.packages.is_empty() {
                report.incomplete(
                    Issue::message("installation requires preinstalled packages"),
                    false,
                );
            }
        }
        Err(error) => report.incomplete(Issue::message(error.to_string()), false),
    }
}

fn missing_preinstalled(
    requests: &Declarations<'_>,
    prior_groups: Option<PackageGroups>,
) -> io::Result<PackagePlan> {
    let groups = if let Some(groups) = prior_groups {
        groups
    } else if requests.official.is_empty() {
        PackageGroups::new()
    } else {
        let output = command(PACMAN).arg("-Qg").output()?;
        if !output.status.success() {
            return Err(failed("read installed pacman package groups", &output));
        }
        let mut groups = parse_groups(&output.stdout)?;
        groups.retain(|name, _| requests.official.contains_key(name.as_str()));
        groups
    };
    let mut packages = missing_with_groups(requests, &groups)?;
    packages.preinstalled_groups = Some(groups);
    Ok(packages)
}

fn parse_groups(bytes: &[u8]) -> io::Result<PackageGroups> {
    let mut groups = PackageGroups::new();
    for row in std::str::from_utf8(bytes)
        .map_err(io::Error::other)?
        .lines()
    {
        let (group, member) = row
            .split_once(' ')
            .ok_or_else(|| io::Error::other("invalid pacman group list"))?;
        if !valid_name(group) || !valid_name(member) {
            return Err(io::Error::other("invalid name in pacman group list"));
        }
        groups
            .entry(group.to_owned())
            .or_default()
            .push(member.to_owned());
    }
    Ok(groups)
}

fn missing(
    requests: &Declarations<'_>,
    installed_groups: Option<&PackageGroups>,
    applying: bool,
) -> io::Result<PackagePlan> {
    if requests.official.is_empty() {
        return missing_with_groups(requests, &PackageGroups::new());
    }
    let output = command(PACMAN).arg("-Sgg").output()?;
    if output.status.success() {
        return missing_with_groups(requests, &parse_groups(&output.stdout)?);
    }
    // A freshly installed root can start with no sync databases. Only use
    // evidence captured for this bundle by a completed installation.
    if let Some(groups) = installed_groups
        && missing_sync_database(&output)
    {
        let packages = missing_with_groups(requests, groups)?;
        if !applying || packages.is_empty() {
            return Ok(packages);
        }
    }
    Err(failed("read pacman package groups", &output))
}

fn missing_sync_database(output: &Output) -> bool {
    if output.status.code() != Some(1) || !output.stdout.is_empty() {
        return false;
    }
    let Ok(stderr) = std::str::from_utf8(&output.stderr) else {
        return false;
    };
    let mut lines = stderr.lines().peekable();
    lines.peek().is_some()
        && lines.all(|line| {
            line.strip_prefix("warning: database file for '")
                .and_then(|line| line.strip_suffix("' does not exist (use '-Sy' to download)"))
                .is_some_and(valid_name)
        })
}

fn missing_with_groups(
    requests: &Declarations<'_>,
    groups: &PackageGroups,
) -> io::Result<PackagePlan> {
    let mut official = BTreeSet::new();
    let mut group_members = BTreeSet::new();
    for &name in requests.official.keys() {
        match groups.get(name) {
            Some(members) => group_members.extend(members.iter().cloned()),
            None => {
                official.insert(name.to_owned());
            }
        }
    }
    let everything = official
        .iter()
        .map(String::as_str)
        .chain(requests.aur.keys().copied());
    let unsatisfied = unmet(everything)?;
    let group_members = uninstalled(group_members)?;
    Ok(PackagePlan {
        official: unsatisfied
            .iter()
            .filter(|name| official.contains(*name))
            .cloned()
            .chain(group_members.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        aur: unsatisfied
            .into_iter()
            .filter(|name| requests.aur.contains_key(name.as_str()))
            .collect(),
        group_members,
        ..PackagePlan::default()
    })
}

fn uninstalled(mut names: BTreeSet<String>) -> io::Result<BTreeSet<String>> {
    if !names.is_empty() {
        let output = command(PACMAN).arg("-Qq").output()?;
        if !output.status.success() {
            return Err(failed("read pacman installed package names", &output));
        }
        let installed = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
        for name in installed.lines() {
            names.remove(name);
        }
    }
    Ok(names)
}

fn unmet<'a>(names: impl IntoIterator<Item = &'a str>) -> io::Result<Vec<String>> {
    let names: BTreeSet<_> = names.into_iter().collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let output = command(PACMAN).args(["-T", "--"]).args(&names).output()?;
    match output.status.code() {
        Some(0) => Ok(Vec::new()),
        // libalpm's dependency test returns 127 and the unmet targets on stdout.
        Some(127) => {
            let text = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
            let missing: BTreeSet<_> = text.lines().collect();
            if missing.is_empty() || !missing.is_subset(&names) {
                return Err(failed("read pacman installed state", &output));
            }
            Ok(missing.into_iter().map(str::to_owned).collect())
        }
        _ => Err(failed("read pacman installed state", &output)),
    }
}

fn aur_account(name: Option<&str>) -> io::Result<User> {
    let account = match name {
        Some(name) => User::from_name(name)?,
        None => User::from_uid(geteuid())?,
    };
    account.filter(|user| !user.uid.is_root() && user.dir.is_absolute()).ok_or_else(|| {
        let selected = name.map_or_else(|| "current UID".to_owned(), |name| format!("{name:?}"));
        io::Error::other(format!("AUR packages require an existing non-root build account with an absolute home ({selected}); set aur_user or default_user"))
    })
}

fn aur_prerequisites(official: &[String]) -> io::Result<()> {
    for program in [PARU, SUDO, "/usr/bin/makepkg", "/usr/bin/git"] {
        if program == "/usr/bin/git" && official.iter().any(|name| name == "git") {
            continue;
        }
        faccessat(
            AT_FDCWD,
            Path::new(program),
            AccessFlags::X_OK,
            AtFlags::AT_EACCESS,
        )
        .map_err(|error| {
            io::Error::other(format!(
                "AUR packages require executable {program}: {error}"
            ))
        })?;
    }
    if !official.iter().any(|name| name == "base-devel") && !unmet(["base-devel"])?.is_empty() {
        return Err(io::Error::other(
            "AUR packages require base-devel on this target",
        ));
    }
    Ok(())
}

fn check_aur_sudo(account: &User) -> io::Result<()> {
    let error = || {
        io::Error::other(format!(
            "AUR build account {:?} lacks non-interactive sudo permission to install packages with pacman",
            account.name
        ))
    };
    let list = || {
        let mut sudo = if geteuid().is_root() {
            let mut sudo = command(SUDO);
            sudo.args(["-U", &account.name]);
            sudo
        } else {
            run_as(account, SUDO)
        };
        sudo.args(["-n", "-N", "-ll"]);
        sudo
    };
    let output = list().output()?;
    if !output.status.success() {
        let denied = format!("User {} is not allowed to run sudo on ", account.name);
        if [&output.stdout, &output.stderr].iter().any(|stream| {
            String::from_utf8_lossy(stream)
                .lines()
                .any(|line| line.starts_with(&denied))
        }) {
            return Err(error());
        }
        return Ok(());
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    if unqualified_sudo_rules(&listing) {
        // The same policy rule applies to every pacman argument list in this case.
        // The list operation reports its tag without running pacman.
        let matched = list().args(["-u", "root", "--", PACMAN]).output()?;
        // A denied sudoers command listing exits 1 without printing a rule.
        // Diagnostic output may instead indicate a problem listing the policy.
        if matched.status.code() == Some(1)
            && matched.stdout.is_empty()
            && matched.stderr.is_empty()
        {
            return Err(error());
        }
        let details = String::from_utf8_lossy(&matched.stdout);
        let password_required = details.lines().any(|line| {
            line.trim_start()
                .strip_prefix("Options:")
                .is_some_and(|options| {
                    options
                        .split(',')
                        .any(|option| option.trim() == "authenticate")
                })
        });
        if matched.status.success() && password_required {
            let validation = run_as(account, SUDO)
                .args(["-n", "-N", "-u", "root", "-v"])
                .output()?;
            if !validation.status.success()
                && String::from_utf8_lossy(&validation.stderr).contains("a password is required")
            {
                return Err(error());
            }
        }
    }
    Ok(())
}

fn unqualified_sudo_rules(listing: &str) -> bool {
    let Some((defaults, _)) = listing.split_once("\nSudoers entry:") else {
        return false;
    };
    // Defaults can override authentication, even for an explicitly tagged rule.
    if [
        "authenticate",
        "exempt_group",
        "timestamp_",
        "rootpw",
        "runaspw",
        "targetpw",
    ]
    .iter()
    .any(|name| defaults.contains(name))
    {
        return false;
    }
    listing.split("\nSudoers entry:").skip(1).all(|entry| {
        let Some((_, commands)) = entry.split_once("\n    Commands:\n") else {
            return false;
        };
        commands
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .all(|line| {
                line == "ALL"
                    || line.starts_with('/')
                        && line.bytes().all(|b| {
                            b.is_ascii_alphanumeric()
                                || matches!(b, b'/' | b'-' | b'_' | b'.' | b'+')
                        })
            })
    })
}

pub(crate) fn install(plan: &PackagePlan) -> Result<(), Issue> {
    install_missing(plan).map_err(|error| Issue::message(error.to_string()))
}

fn install_missing(plan: &PackagePlan) -> io::Result<()> {
    if plan.is_empty() {
        return Ok(());
    }
    let official = remaining_official(plan)?;
    if !official.is_empty() {
        let output = command(PACMAN)
            .args(["-S", "--needed", "--noconfirm", "--"])
            .args(&official)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "{}; check the mirror and package conflicts, then run pacman -Syu on the target before retrying",
                failed("install official packages", &output)
            )));
        }
        check_installed("pacman", &remaining_official(plan)?)?;
    }
    let aur = unmet(plan.aur.iter().map(String::as_str))?;
    if !aur.is_empty() {
        let account = plan
            .account
            .as_ref()
            .expect("AUR preflight set the build account");
        let output = run_as(account, PARU)
            .args([
                "-S",
                "--aur",
                "--needed",
                "--noconfirm",
                "--skipreview",
                "--sudo=/usr/bin/sudo",
                "--sudoflags=-n -u root",
                "--pacman=/usr/bin/pacman",
                "--",
            ])
            .args(&aur)
            .output()?;
        if !output.status.success() {
            return Err(failed("install AUR packages with paru", &output));
        }
        check_installed("paru", &unmet(aur.iter().map(String::as_str))?)?;
    }
    Ok(())
}

fn remaining_official(plan: &PackagePlan) -> io::Result<Vec<String>> {
    let packages = plan
        .official
        .iter()
        .filter(|name| !plan.group_members.contains(*name));
    let mut missing = uninstalled(plan.group_members.clone())?;
    missing.extend(unmet(packages.map(String::as_str))?);
    Ok(missing.into_iter().collect())
}

fn check_installed(program: &str, still_missing: &[String]) -> io::Result<()> {
    if still_missing.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{program} exited successfully but these packages are still missing: {}",
            still_missing.join(", ")
        )))
    }
}

fn can_run_as(account: &User) -> bool {
    let uid = geteuid();
    uid.is_root() || uid == account.uid
}

fn run_as(account: &User, program: &str) -> Command {
    let mut command = if geteuid() == account.uid {
        command(program)
    } else {
        let mut drop = command("/usr/bin/setpriv");
        drop.arg("--reuid")
            .arg(account.uid.to_string())
            .arg("--regid")
            .arg(account.gid.to_string())
            .args(["--init-groups", "--", program]);
        drop
    };
    command
        .current_dir(&account.dir)
        .env("HOME", &account.dir)
        .env("USER", &account.name)
        .env("LOGNAME", &account.name)
        .env("SHELL", &account.shell);
    // Package tools run without a controlling terminal even inside an interactive
    // local dotm invocation. Never let paru or sudo consume dotm terminal input.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        })
    };
    command
}

fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

fn failed(operation: &str, output: &Output) -> io::Error {
    let message = [
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    ];
    let detail = message
        .iter()
        .map(|text| text.trim())
        .find(|text| !text.is_empty());
    io::Error::other(format!(
        "{operation} failed ({}): {}",
        output.status,
        detail.unwrap_or("no diagnostic")
    ))
}
