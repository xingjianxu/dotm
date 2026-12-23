use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use nix::fcntl::{AT_FDCWD, AtFlags};
use nix::libc;
use nix::unistd::{AccessFlags, User, faccessat, geteuid};
use serde::{Deserialize, Serialize};

use crate::build::Declaration;
use crate::bundle::VerifiedBundle;
use crate::config::MachineSettings;
use crate::packages::{Declarations, valid_name};
use crate::state::PackageGroups;

use super::{Issue, Plan, ResourcePlan};

mod config;
pub(crate) use config::{service_config_attributes, verify_default_config};

const PACMAN: &str = "/usr/bin/pacman";
const PARU: &str = "/usr/bin/paru";
const SUDO: &str = "/usr/bin/sudo";
const MODULE_PATH: &str = "builtin/modules/package-manager/arch/module.rb";
const MODULE_NAME: &str = "builtin/package-manager/arch";
const KEYRING: &str = "archlinuxcn-keyring";
pub(crate) const PACMAN_CONF: &str = "/etc/pacman.conf";
pub(crate) const PARU_CONF: &str = "/etc/paru.conf";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PackagePlan {
    pub official: Vec<String>,
    pub aur: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archlinuxcn: Vec<String>,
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
        self.official.is_empty() && self.aur.is_empty() && !self.bootstraps_paru()
    }

    pub(crate) fn bootstraps_paru(&self) -> bool {
        !self.archlinuxcn.is_empty()
    }

    pub(crate) fn will_install(&self, package: &str) -> bool {
        self.official
            .iter()
            .chain(&self.aur)
            .any(|name| name == package)
            || self.archlinuxcn.iter().any(|name| {
                name.split_once('/')
                    .is_some_and(|(_, name)| name == package)
            })
    }
}

pub(super) fn declares_builtin_paru<C>(declarations: &[Declaration<C>]) -> bool {
    declarations.iter().any(|declaration| {
        declaration.kind == "packages"
            && declaration.source.builtin
            && declaration.source.path == MODULE_PATH
            && declaration
                .module_origin
                .as_ref()
                .is_some_and(|origin| origin.name == MODULE_NAME)
            && declaration
                .arguments
                .iter()
                .any(|name| name.as_str() == Some("paru"))
    })
}

fn builtin_config<'a>(report: &'a Plan, path: &str) -> io::Result<&'a ResourcePlan> {
    report
        .resources
        .iter()
        .find(|resource| {
            resource.desired.path == Path::new(path)
                && matches!(
                    resource.desired.kind,
                    super::DesiredKind::File { content: Some(_) }
                )
                && ["content", "validate"].into_iter().all(|attribute| {
                    resource
                        .desired
                        .sources
                        .get(attribute)
                        .is_some_and(|sources| {
                            sources.iter().any(|source| {
                                source.path == MODULE_PATH
                                    && source
                                        .module_origin
                                        .as_ref()
                                        .is_some_and(|origin| origin.name == MODULE_NAME)
                            })
                        })
                })
        })
        .ok_or_else(|| {
            io::Error::other(format!(
                "installing paru requires the builtin package-manager/arch configuration for {path}"
            ))
        })
}

fn archlinuxcn_bootstrap(report: &Plan) -> io::Result<Vec<String>> {
    let pacman = builtin_config(report, PACMAN_CONF)?;
    let content = pacman.desired.kind.file_contents().unwrap();
    if !content
        .split(|&byte| byte == b'\n')
        .any(|line| line == b"[archlinuxcn]")
    {
        return Err(io::Error::other(
            "installing paru requires the archlinuxcn repository; enable it or provide paru with package: nil",
        ));
    }
    builtin_config(report, PARU_CONF)?;
    let mut packages = Vec::new();
    if !uninstalled(BTreeSet::from([KEYRING.to_owned()]))?.is_empty() {
        packages.push(format!("archlinuxcn/{KEYRING}"));
    }
    packages.push("archlinuxcn/paru".to_owned());
    Ok(packages)
}

pub(crate) fn plan(
    bundle: &VerifiedBundle,
    machine: &MachineSettings,
    report: &mut Plan,
    applying: bool,
) {
    let mut requests = match Declarations::read(&bundle.manifest.declarations) {
        Ok(requests) => requests,
        Err(error) => {
            report.errors.push(Issue::message(error));
            return;
        }
    };
    if requests.is_empty() {
        return;
    }
    let mut archlinuxcn = Vec::new();
    if declares_builtin_paru(&bundle.manifest.declarations) {
        match unmet(["paru"]) {
            Ok(missing) if !missing.is_empty() => match archlinuxcn_bootstrap(report) {
                Ok(packages) => archlinuxcn = packages,
                Err(error) => {
                    report.incomplete(Issue::message(error.to_string()), false);
                    return;
                }
            },
            Ok(_) => {}
            Err(error) => {
                report.incomplete(Issue::message(error.to_string()), false);
                return;
            }
        }
        // The module's paru request is a package name, independent of sync DB groups.
        requests.official.remove("paru");
        if !archlinuxcn.is_empty() {
            requests.official.remove(KEYRING);
        }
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
    report.packages.archlinuxcn = archlinuxcn;
    if report.packages.bootstraps_paru()
        && let Err(error) = super::plan_paru_backup(report)
    {
        report.incomplete(Issue::message(error.to_string()), false);
        return;
    }
    if applying
        && (!report.packages.official.is_empty() || report.packages.bootstraps_paru())
        && !geteuid().is_root()
    {
        report.incomplete(
            Issue::message(if report.packages.bootstraps_paru() {
                "installing Arch Linux CN packages requires administrator privileges"
            } else {
                "installing official packages requires administrator privileges"
            }),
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
    if let Err(error) =
        aur_prerequisites(&report.packages.official, report.packages.bootstraps_paru())
    {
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

fn aur_prerequisites(official: &[String], bootstrap_paru: bool) -> io::Result<()> {
    for program in [PARU, SUDO, "/usr/bin/makepkg", "/usr/bin/git"] {
        // The archlinuxcn paru package depends on git.
        if (program == PARU && bootstrap_paru)
            || (program == "/usr/bin/git"
                && (bootstrap_paru || official.iter().any(|name| name == "git")))
        {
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

pub(crate) fn install_archlinuxcn(
    plan: &PackagePlan,
    validate_config: impl FnOnce(&Path) -> io::Result<()>,
    before_paru: impl FnOnce() -> io::Result<()>,
) -> Result<(), Issue> {
    bootstrap_paru(plan, validate_config, before_paru)
        .map_err(|error| Issue::message(error.to_string()))
}

fn bootstrap_paru(
    plan: &PackagePlan,
    validate_config: impl FnOnce(&Path) -> io::Result<()>,
    before_paru: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    // Resolve Includes once. Validate the same effective configuration used for
    // package transactions, including when the published file needed no edits.
    let output = command("/usr/bin/pacman-conf")
        .args(["--config", PACMAN_CONF])
        .output()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(failed("read effective pacman configuration", &output));
    }
    let mut config = tempfile::NamedTempFile::new_in("/run")?;
    config.write_all(&output.stdout)?;
    validate_config(config.path())?;

    // Preserve the effective options and signature policy, but expose only
    // archlinuxcn when refreshing databases.
    let effective = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
    let mut sync_config = tempfile::NamedTempFile::new_in("/run")?;
    let mut keep = false;
    for line in effective.lines() {
        if line.starts_with('[') {
            keep = matches!(line, "[options]" | "[archlinuxcn]");
        }
        if keep {
            writeln!(sync_config, "{line}")?;
        }
    }
    let output = command(PACMAN)
        .arg("--config")
        .arg(sync_config.path())
        .args(["-Sy", "--noconfirm"])
        .output()?;
    if !output.status.success() {
        return Err(failed("synchronize archlinuxcn repository", &output));
    }

    let (paru, prerequisites) = plan
        .archlinuxcn
        .split_last()
        .expect("paru bootstrap is planned");
    for package in prerequisites {
        install_archlinuxcn_package(config.path(), package)?;
    }
    if unmet(["paru"])?.is_empty() {
        return Err(io::Error::other(
            "paru appeared after preflight; rerun dotm plan to review its configuration",
        ));
    }
    before_paru()?;
    let output = install_archlinuxcn_package(config.path(), paru)?;
    // --needed can report success without installing anything if another
    // pacman installed paru after our check. Require a positive install event.
    if !String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line == "installing paru...")
    {
        return Err(io::Error::other(
            "cannot verify that this transaction installed paru; rerun dotm plan to review its configuration",
        ));
    }
    check_installed("pacman", &unmet(["paru"])?)
}

fn install_archlinuxcn_package(config: &Path, package: &str) -> io::Result<Output> {
    let output = command(PACMAN)
        .arg("--config")
        .arg(config)
        .args([
            "-S",
            "--needed",
            "--noconfirm",
            "--noprogressbar",
            "--",
            package,
        ])
        .output()?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(io::Error::other(format!(
            "{}; check the Arch Linux CN mirror, trusted keys and system package versions before retrying",
            failed(&format!("install {package}"), &output),
        )))
    }
}

pub(crate) fn install(plan: &PackagePlan) -> Result<BTreeSet<String>, Issue> {
    install_missing(plan).map_err(|error| Issue::message(error.to_string()))
}

fn install_missing(plan: &PackagePlan) -> io::Result<BTreeSet<String>> {
    let mut installed = BTreeSet::new();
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
        installed.extend(transaction_installs(&output, &official));
    }
    let aur = unmet(plan.aur.iter().map(String::as_str))?;
    if !aur.is_empty() {
        if plan.bootstraps_paru() {
            aur_prerequisites(&[], false)?;
        }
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
        installed.extend(transaction_installs(&output, &aur));
    }
    Ok(installed)
}

fn transaction_installs(output: &Output, requested: &[String]) -> BTreeSet<String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    stdout
        .lines()
        .chain(stderr.lines())
        .filter_map(|line| {
            let message = line.trim_start();
            let message = message
                .strip_prefix('(')
                .and_then(|counter| counter.split_once(')'))
                .map_or(message, |(_, rest)| rest.trim_start());
            let name = message.strip_prefix("installing ")?.strip_suffix("...")?;
            requested
                .iter()
                .find(|requested| *requested == name)
                .cloned()
        })
        .collect()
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
