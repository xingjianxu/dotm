use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use dotm::apply;
use dotm::bundle::{self, BundleSelector, Cache, LocatedBundle, VerifiedBundle};
use dotm::config::{self, ConfigPaths};
use dotm::state::{ReadBindingError, StatePaths};
use dotm::target::withdrawal::{Candidate, Decisions, Resolution};
use dotm::target::{
    self, AccountPlan, AccountResult, Change, DeferredResource, Difference, Issue, PackagePlan,
    Plan, ResourceKind, ResourcePlan, Source,
};
use dotm::transport::{self, Frame};

mod remote;
mod sudo;
mod withdrawal;

use withdrawal::Terminal;

const OPTIONS: &str =
    "[--host <name> ...] [--json] [--sudo] [--bundle <sha256-or-path|->] [--strict-bundle]";

#[derive(Default)]
struct Options<'a> {
    selector: Option<BundleSelector<'a>>,
    strict_bundle: bool,
    hosts: Vec<&'a str>,
    stdin: bool,
    sudo: bool,
    host_probe: bool,
    withdrawal_preflight: bool,
    json: bool,
}

struct WorkspaceRequest<'a> {
    options: Options<'a>,
    apply: bool,
    state: &'a StatePaths,
}

#[derive(Default)]
struct Outcome {
    host: Option<String>,
    entry: Option<String>,
    will_bind: bool,
    bundle_sha256: Option<String>,
    workspace_fingerprint: Option<String>,
    plan: Plan,
    exit_code: u8,
    selection: Option<BundleSelection>,
    completed: Option<usize>,
    results: BTreeMap<PathBuf, apply::ResourceResult>,
    backups: BTreeMap<PathBuf, PathBuf>,
    withdrawals: BTreeMap<PathBuf, Resolution>,
}

impl Outcome {
    fn failure(&mut self, code: u8, error: impl std::fmt::Display) {
        self.exit_code = self.exit_code.max(code);
        let issue = Issue::message(error.to_string());
        if code == 3 {
            self.plan.incomplete_reasons.push(issue);
        } else {
            self.plan.errors.push(issue);
        }
    }

    fn apply_selection(&mut self, selection: config::HostSelection, will_bind: bool) {
        self.host = Some(selection.host.name);
        self.entry = Some(selection.entry);
        self.will_bind = will_bind;
    }

    fn set_bundle(&mut self, package: &VerifiedBundle, sha256: &str) {
        self.host = Some(package.manifest.host.clone());
        self.bundle_sha256 = Some(sha256.to_owned());
        self.workspace_fingerprint = Some(package.manifest.workspace_fingerprint.clone());
    }

    fn status(exit_code: u8, apply: bool) -> &'static str {
        match exit_code {
            0 if apply => "succeeded",
            0 => "complete",
            3 => "incomplete",
            4 => "conflict",
            _ => "failed",
        }
    }
}

#[derive(Serialize)]
struct Report<'a, Host> {
    schema_version: u32,
    command: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    install_id: Option<&'a str>,
    hosts: Vec<Host>,
    #[serde(skip_serializing_if = "<[Issue]>::is_empty")]
    incomplete_reasons: &'a [Issue],
    #[serde(skip_serializing_if = "<[Issue]>::is_empty")]
    errors: &'a [Issue],
}

#[derive(Serialize)]
struct HostReport<'a> {
    host: &'a str,
    status: &'static str,
    exit_code: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    bundle_selection: Option<&'a BundleSelection>,
    bundle_sha256: Option<&'a str>,
    workspace_fingerprint: Option<&'a str>,
    entry: Option<&'a str>,
    will_bind: bool,
    changes: Vec<ResourceReport<'a>>,
    #[serde(skip_serializing_if = "PackagePlan::is_empty")]
    packages: &'a PackagePlan,
    #[serde(skip_serializing_if = "<[AccountPlan]>::is_empty")]
    accounts: &'a [AccountPlan],
    #[serde(skip_serializing_if = "<[target::LoginShellPlan]>::is_empty")]
    login_shells: &'a [target::LoginShellPlan],
    #[serde(skip_serializing_if = "<[DeferredResource]>::is_empty")]
    deferred_resources: &'a [DeferredResource],
    delete_candidates: &'a [Candidate],
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    withdrawal_results: &'a BTreeMap<PathBuf, Resolution>,
    actions: Vec<&'a target::actions::Action>,
    #[serde(skip_serializing_if = "<[target::systemd::Unit]>::is_empty")]
    systemd_units: &'a [target::systemd::Unit],
    #[serde(skip_serializing_if = "<[target::environment::EnvironmentPlan]>::is_empty")]
    environment: &'a [target::environment::EnvironmentPlan],
    #[serde(skip_serializing_if = "Option::is_none")]
    pam_login: Option<&'static str>,
    incomplete_reasons: &'a [Issue],
    errors: &'a [Issue],
}

#[derive(Serialize)]
struct ResourceReport<'a> {
    path: &'a Path,
    kind: ResourceKind,
    change: Change,
    diff: &'a [Difference],
    sources: &'a BTreeMap<&'static str, Vec<Source>>,
    backup_path: Option<&'a Path>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted_backup: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual_backup_path: Option<&'a Path>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'static str>,
}

impl<'a> From<&'a ResourcePlan> for ResourceReport<'a> {
    fn from(resource: &'a ResourcePlan) -> Self {
        Self {
            path: &resource.desired.path,
            kind: resource.desired.kind.kind(),
            change: resource.change,
            diff: &resource.diff,
            sources: &resource.desired.sources,
            backup_path: resource.backup_path.as_deref(),
            encrypted_backup: resource.encrypted_backup().then_some(true),
            actual_backup_path: None,
            result: None,
        }
    }
}

pub fn install(arguments: &[OsString]) -> io::Result<u8> {
    let mut outcome = Outcome::default();
    let mut install_id = None;
    if !matches!(arguments, [bundle, input, json] if bundle == "--bundle" && input == "-" && json == "--json")
    {
        outcome.failure(2, "Usage: dotm __install-apply --bundle - --json");
    } else {
        match apply::InstallContext::verify() {
            Err(error) => outcome.failure(4, error),
            Ok(context) => match transport::receive_install(io::stdin().lock()) {
                Err(error) => outcome.failure(error.exit_code(), error),
                Ok(request) => {
                    let id = request
                        .install_id
                        .expect("an installation frame has an install ID");
                    outcome.set_bundle(&request.bundle, &request.sha256);
                    let state = StatePaths::installation();
                    match apply::prepare_install(
                        &context,
                        &request.bundle,
                        &state,
                        Path::new(ConfigPaths::MACHINE),
                        &id,
                    ) {
                        Ok(prepared) => finish_apply(
                            &mut outcome,
                            prepared.with_action_executable(env::current_exe()?),
                            None,
                        ),
                        Err(error) => outcome.failure(error.code, error.issue),
                    }
                    install_id = Some(id);
                }
            },
        }
    }
    write_report(
        &mut io::stdout().lock(),
        &outcome,
        true,
        "install-apply",
        install_id.as_deref(),
    )?;
    Ok(outcome.exit_code)
}

pub fn run(arguments: &[OsString], apply: bool) -> io::Result<u8> {
    let json = arguments.iter().any(|arg| arg == "--json");
    let command = if apply { "apply" } else { "plan" };
    let mut outcome = Outcome::default();
    let mut report_apply = apply;
    let mut stderr = io::stderr().lock();
    let mut stdout = io::stdout().lock();
    let state = StatePaths::default();
    match parse_options(arguments) {
        Ok(options) if !options.hosts.is_empty() => {
            let mut terminal = apply.then(Terminal::open).flatten();
            return remote::run(options, apply, terminal.as_mut(), &mut stdout, &mut stderr);
        }
        Ok(options) if options.stdin => {
            let mut input = io::stdin().lock();
            let ready = if options.host_probe {
                match probe_binding(&mut stdout, &state, apply) {
                    Ok(()) if input.fill_buf()?.is_empty() => return Ok(0),
                    Ok(()) => true,
                    Err(error) => {
                        outcome.failure(error.exit_code(), error);
                        false
                    }
                }
            } else {
                true
            };
            if ready {
                let frames: &[Frame] = match (apply, json, options.withdrawal_preflight) {
                    (true, true, true) => &[
                        Frame::Standard,
                        Frame::ApplyPlan,
                        Frame::LocalWithdrawalPreflight,
                    ],
                    (true, false, true) => &[Frame::Standard, Frame::LocalWithdrawalPreflight],
                    (true, true, false) if !options.host_probe => {
                        &[Frame::Standard, Frame::ApplyPlan, Frame::WithdrawalPreview]
                    }
                    (true, true, false) => &[Frame::Standard, Frame::ApplyPlan],
                    _ => &[Frame::Standard],
                };
                let request = transport::receive(&mut input, frames);
                let request = if let Ok(request) = &request
                    && request.frame == Frame::LocalWithdrawalPreflight
                {
                    outcome.set_bundle(&request.bundle, &request.sha256);
                    preview_target(&mut outcome, &state, &request.bundle);
                    if outcome.exit_code == 0 {
                        sudo::write_preflight(&mut stdout, &outcome)?;
                        match transport::receive(&mut input, &[Frame::Standard]) {
                            Ok(next) if next.sha256 == request.sha256 => Some(Ok(next)),
                            Ok(_) => {
                                outcome.failure(
                                    4,
                                    "stdin: apply bundle differs from withdrawal preflight",
                                );
                                Some(Err(()))
                            }
                            Err(error) => {
                                outcome.failure(error.exit_code(), error);
                                Some(Err(()))
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    Some(request.map_err(|error| outcome.failure(error.exit_code(), error)))
                };
                match request {
                    Some(Ok(request)) if !apply && !request.decisions.entries().is_empty() => {
                        outcome.failure(4, "stdin: deletion decisions require apply");
                    }
                    Some(Ok(request)) => {
                        outcome.set_bundle(&request.bundle, &request.sha256);
                        if request.frame == Frame::WithdrawalPreview {
                            report_apply = false;
                        }
                        if report_apply {
                            apply_package(
                                &mut outcome,
                                &state,
                                &request.bundle,
                                Some(&request.decisions),
                                |outcome, plan| {
                                    if request.frame == Frame::ApplyPlan {
                                        remote::write_apply_preview(&mut stdout, outcome, plan)?;
                                        stdout.flush()?;
                                    } else if !json {
                                        write_text(&mut stdout, outcome, plan)?;
                                        stdout.flush()?;
                                    }
                                    Ok(())
                                },
                                false,
                            )?;
                        } else {
                            preview_target(&mut outcome, &state, &request.bundle);
                        }
                    }
                    Some(Err(())) | None => {}
                }
            }
        }
        Ok(options) => {
            let request = WorkspaceRequest {
                options,
                apply,
                state: &state,
            };
            // A privileged child reports the received bytes. Only the initiator
            // knows how the explicit workspace selector resolved.
            if json && request.options.selector.is_some() {
                let mut forwarded = Vec::new();
                if let Some(code) =
                    run_workspace(&mut outcome, request, &mut forwarded, &mut stderr)?
                {
                    let mut report: serde_json::Value = serde_json::from_slice(&forwarded)?;
                    if let Some(host) = report["hosts"].get_mut(0)
                        && let Some(selection) = outcome.selection
                    {
                        host["bundle_selection"] = serde_json::to_value(selection)?;
                    }
                    serde_json::to_writer(&mut stdout, &report)?;
                    writeln!(stdout)?;
                    return Ok(code);
                }
            } else if let Some(code) =
                run_workspace(&mut outcome, request, &mut stdout, &mut stderr)?
            {
                return Ok(code);
            }
        }
        Err(()) => outcome.failure(2, format!("Usage: dotm {command} {OPTIONS}")),
    }
    for reason in &outcome.plan.incomplete_reasons {
        let stage = if report_apply {
            "application preflight"
        } else {
            "preview"
        };
        writeln!(stderr, "dotm: {stage} incomplete: {reason}")?;
    }
    for error in &outcome.plan.errors {
        writeln!(stderr, "dotm: {error}")?;
    }
    if json {
        write_json(&mut stdout, &outcome, report_apply)?;
    } else if let Some(completed) = outcome.completed {
        for account in &outcome.plan.accounts {
            let created = matches!(account.creation_result, Some(AccountResult::Completed));
            let updated = matches!(account.update_result, Some(AccountResult::Completed));
            if created {
                writeln!(stdout, "Account {}: created", account.name)?;
            } else if matches!(account.creation_result, Some(AccountResult::Failed)) {
                writeln!(stdout, "Account {}: creation failed", account.name)?;
            }
            if updated {
                writeln!(stdout, "Account {}: updated", account.name)?;
            } else if matches!(account.update_result, Some(AccountResult::Failed)) {
                writeln!(stdout, "Account {}: update failed", account.name)?;
            }
            for row in &account.attributes {
                if row.needs_change && account_attribute_completed(row.attribute, created, updated)
                {
                    write_account_attribute(
                        &mut stdout,
                        row.attribute,
                        &row.before,
                        &row.after,
                        true,
                        false,
                    )?;
                }
            }
            if let Some(linger) = &account.linger
                && let Some(AccountResult::Completed) = linger.result
            {
                writeln!(
                    stdout,
                    "Account {}: set linger to {}",
                    account.name, linger.after
                )?;
            }
        }
        for shell in &outcome.plan.login_shells {
            if matches!(shell.result, Some(AccountResult::Completed)) {
                write_login_shell(&mut stdout, shell)?;
            }
        }
        for (original, backup) in &outcome.backups {
            writeln!(
                stdout,
                "{}: {} {}",
                original.display(),
                if outcome.plan.resources.iter().any(|resource| {
                    resource.desired.path == *original && resource.encrypted_backup()
                }) {
                    "encrypted backup at"
                } else {
                    "backed up to"
                },
                backup.display()
            )?;
        }
        for (path, result) in &outcome.withdrawals {
            writeln!(stdout, "{}: {}", path.display(), result.description())?;
        }
        let status = if outcome.exit_code == 0 {
            "succeeded"
        } else {
            "failed"
        };
        writeln!(
            stdout,
            "Apply {status}. Completed {completed} of {} resources.",
            outcome.plan.resources.len()
        )?;
    } else {
        write_text(&mut stdout, &outcome, &outcome.plan)?;
    }
    Ok(outcome.exit_code)
}

fn parse_options(arguments: &[OsString]) -> Result<Options<'_>, ()> {
    let mut options = Options::default();
    let mut arguments = arguments.iter();
    while let Some(flag) = arguments.next() {
        if flag == "--host" {
            let host = arguments
                .next()
                .and_then(|value| value.to_str())
                .filter(|value| !value.is_empty() && !value.starts_with('-'))
                .ok_or(())?;
            options.hosts.push(host);
        } else if flag == "--json" && !options.json {
            options.json = true;
        } else if flag == "--sudo" && !options.sudo {
            options.sudo = true;
        } else if flag == sudo::HOST_PROBE && !options.host_probe {
            options.host_probe = true;
        } else if flag == sudo::WITHDRAWAL_PREFLIGHT && !options.withdrawal_preflight {
            options.withdrawal_preflight = true;
        } else if flag == "--strict-bundle" && !options.strict_bundle {
            options.strict_bundle = true;
        } else if flag == "--bundle" && !options.stdin && options.selector.is_none() {
            let value = arguments
                .next()
                .filter(|value| {
                    *value == "-"
                        || !value.is_empty() && !value.as_encoded_bytes().starts_with(b"-")
                })
                .ok_or(())?;
            if value == "-" {
                options.stdin = true;
            } else {
                options.selector = Some(match value.to_str() {
                    Some(value)
                        if value.len() == 64
                            && value.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                    {
                        BundleSelector::Digest(value)
                    }
                    _ => BundleSelector::Path(Path::new(value)),
                });
            }
        } else {
            return Err(());
        }
    }
    if options.strict_bundle && options.selector.is_none()
        || options.stdin && (options.sudo || !options.hosts.is_empty())
        || (options.host_probe || options.withdrawal_preflight) && !options.stdin
    {
        return Err(());
    }
    Ok(options)
}

fn workspace() -> Result<(config::Settings, std::path::PathBuf), config::Error> {
    let settings = ConfigPaths::from_environment()?.load()?;
    let cwd = env::current_dir().map_err(config::Error::Io)?;
    let workspace = settings
        .user
        .workspace(&cwd)?
        .ok_or(config::Error::NoWorkspace)?;
    Ok((settings, workspace.root))
}

fn run_workspace(
    outcome: &mut Outcome,
    request: WorkspaceRequest<'_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<Option<u8>> {
    let WorkspaceRequest {
        options,
        apply,
        state,
    } = request;
    let (settings, root) = match workspace() {
        Ok(value) => value,
        Err(error) => {
            outcome.failure(error.exit_code(), error);
            return Ok(None);
        }
    };
    let machine = settings.machine;
    let mut terminal = apply.then(Terminal::open).flatten();
    let unprivileged = !nix::unistd::geteuid().is_root();
    let consider_sudo = unprivileged && (apply || options.sudo);
    let mut binding = if apply {
        state.read_binding_before_apply()
    } else {
        state.read_binding()
    };
    let mut target = None;
    if consider_sudo
        && let Err(error) = &binding
        && error.permission_denied()
    {
        writeln!(
            stderr,
            "dotm: sudo needed to read the machine's host binding: {error}"
        )?;
        let Some(mut privileged) =
            start_sudo(outcome, apply, options.json, true, terminal.is_some())
        else {
            return Ok(None);
        };
        let Some(probe) = privileged.binding()? else {
            return finish_sudo(privileged, None, None, outcome, stdout);
        };
        binding = Ok(probe.binding);
        target = Some(privileged);
    }

    outcome.host = machine.host.clone();
    let package = prepare_package(outcome, &options, apply, &machine, &root, binding, stderr)?;
    let Some(package) = package else {
        if let Some(target) = target {
            target.finish(None, None, &mut io::sink())?;
        }
        return Ok(None);
    };
    if let Some(target) = target {
        return apply_via_sudo(target, &package, None, terminal.as_mut(), outcome, stdout);
    }
    let mut decisions = None;
    if options.sudo && unprivileged {
        writeln!(stderr, "dotm: sudo requested for the local target")?;
    } else if apply {
        if let Some(terminal) = &mut terminal {
            let mut preflight = Outcome::default();
            preview(&mut preflight, state, &package.verified, &machine);
            if preflight.exit_code == 0 {
                decisions = Some(terminal.confirm(
                    &package.verified.manifest.host,
                    &package.info.sha256,
                    &preflight.plan.delete_candidates,
                )?);
            }
        }
        let needs_sudo = apply_package(
            outcome,
            state,
            &package.verified,
            decisions.as_ref(),
            |outcome, plan| {
                if !options.json {
                    write_text(stdout, outcome, plan)?;
                    stdout.flush()?;
                }
                Ok(())
            },
            consider_sudo,
        )?;
        if !needs_sudo {
            return Ok(None);
        }
        for reason in &outcome.plan.incomplete_reasons {
            writeln!(stderr, "dotm: sudo needed for local application: {reason}")?;
        }
        outcome.plan = Plan::default();
        outcome.exit_code = 0;
    } else {
        preview(outcome, state, &package.verified, &machine);
        return Ok(None);
    }

    let interactive_preflight = decisions.is_none() && terminal.is_some();
    match start_sudo(outcome, apply, options.json, false, interactive_preflight) {
        Some(target) => apply_via_sudo(
            target,
            &package,
            decisions.as_ref(),
            terminal.as_mut(),
            outcome,
            stdout,
        ),
        None => Ok(None),
    }
}

fn start_sudo(
    outcome: &mut Outcome,
    apply: bool,
    json: bool,
    probe: bool,
    withdrawal_preflight: bool,
) -> Option<sudo::Target> {
    match sudo::Target::start(apply, json, probe, withdrawal_preflight) {
        Ok(target) => Some(target),
        Err(error) => {
            outcome.failure(
                1,
                format!("cannot start sudo for the local target: {error}"),
            );
            None
        }
    }
}

fn apply_via_sudo(
    mut target: sudo::Target,
    package: &LocatedBundle,
    decisions: Option<&Decisions>,
    terminal: Option<&mut Terminal>,
    outcome: &mut Outcome,
    stdout: &mut impl Write,
) -> io::Result<Option<u8>> {
    if let (None, Some(terminal)) = (decisions, terminal) {
        let collected = match target.confirm(package, terminal) {
            Ok(collected) => collected,
            Err(error) => {
                let _ = target.finish(None, None, &mut io::sink());
                return Err(error);
            }
        };
        return finish_sudo(
            target,
            collected.as_ref().map(|_| package),
            collected.as_ref(),
            outcome,
            stdout,
        );
    }
    finish_sudo(target, Some(package), decisions, outcome, stdout)
}

fn finish_sudo(
    target: sudo::Target,
    package: Option<&LocatedBundle>,
    decisions: Option<&Decisions>,
    outcome: &mut Outcome,
    stdout: &mut impl Write,
) -> io::Result<Option<u8>> {
    let (code, reported) = target.finish(package, decisions, stdout)?;
    if !reported && code != 0 {
        outcome.failure(code, "sudo target stopped before reporting a result");
        Ok(None)
    } else {
        Ok(Some(code))
    }
}

fn probe_binding(
    stdout: &mut impl Write,
    state: &StatePaths,
    apply: bool,
) -> Result<(), config::Error> {
    if !nix::unistd::geteuid().is_root() {
        return Err(config::Error::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "local host probe requires root",
        )));
    }
    let binding = if apply {
        state.read_binding_before_apply()
    } else {
        state.read_binding()
    }
    .map_err(config::Error::State)?;
    serde_json::to_writer(&mut *stdout, &sudo::HostProbe { binding })
        .map_err(|error| config::Error::Io(error.into()))?;
    stdout
        .write_all(b"\n")
        .and_then(|()| stdout.flush())
        .map_err(config::Error::Io)
}

fn prepare_package(
    outcome: &mut Outcome,
    options: &Options<'_>,
    apply: bool,
    machine: &config::MachineSettings,
    root: &Path,
    binding: Result<Option<String>, ReadBindingError>,
    stderr: &mut impl Write,
) -> io::Result<Option<LocatedBundle>> {
    let (binding, binding_known) = match binding {
        Ok(binding) => (binding, true),
        Err(error) => {
            let error = config::Error::State(error);
            outcome.failure(error.exit_code(), error);
            if apply || machine.host.is_none() {
                return Ok(None);
            }
            // The preset still identifies which declarations can be compared.
            (None, false)
        }
    };
    let will_bind = binding_known && binding.is_none();
    let selection = config::effective_host_with_binding(machine, binding).and_then(|host| {
        outcome.host = Some(host.name.clone());
        config::select_host_entry(root, host)
    });
    match selection {
        Ok(selection) => outcome.apply_selection(selection, !apply && will_bind),
        Err(error) => {
            outcome.failure(error.exit_code(), error);
            return Ok(None);
        }
    }

    let host = outcome.host.as_deref().unwrap();
    let built = Cache::from_environment()
        .map_err(bundle::BundleError::Io)
        .and_then(|cache| {
            current_package(
                &cache,
                root,
                host,
                options.selector,
                options.strict_bundle,
                &mut outcome.selection,
                stderr,
            )
        });
    let located = match built {
        Ok(located) => located,
        Err(error) => {
            if let bundle::BundleError::Build(error) = &error {
                stderr.write_all(&error.logs)?;
            }
            outcome.failure(error.exit_code(), error);
            return Ok(None);
        }
    };
    let manifest = &located.verified.manifest;
    if let Err(error) = config::check_target_host(&manifest.host, Some(host), None) {
        outcome.failure(error.exit_code(), error);
        return Ok(None);
    }
    outcome.set_bundle(&located.verified, &located.info.sha256);
    Ok(Some(located))
}

fn preview_target(outcome: &mut Outcome, state: &StatePaths, bundle: &VerifiedBundle) {
    let machine = match config::load_machine(Path::new(ConfigPaths::MACHINE)) {
        Ok(machine) => machine,
        Err(error) => {
            outcome.failure(error.exit_code(), error);
            return;
        }
    };
    let checked = (|| {
        let binding = state.read_binding().map_err(config::Error::State)?;
        config::check_target_host(
            &bundle.manifest.host,
            machine.host.as_deref(),
            binding.as_deref(),
        )?;
        Ok::<_, config::Error>(binding.is_none())
    })();
    match checked {
        Ok(will_bind) => outcome.will_bind = will_bind,
        Err(error) => {
            let code = error.exit_code();
            outcome.failure(code, error);
            if code != 3 {
                return;
            }
        }
    }
    preview(outcome, state, bundle, &machine);
}

fn preview(
    outcome: &mut Outcome,
    state: &StatePaths,
    bundle: &VerifiedBundle,
    machine: &config::MachineSettings,
) {
    let managed = state.read_managed_snapshot();
    let mut plan = target::plan_with_snapshot(bundle, machine, managed.as_ref().ok());
    plan.preview_packages(bundle, machine);
    outcome.plan.packages = plan.packages;
    outcome.plan.resources = plan.resources;
    outcome.plan.accounts = plan.accounts;
    outcome.plan.login_shells = plan.login_shells;
    outcome.plan.actions = plan.actions;
    outcome.plan.systemd_units = plan.systemd_units;
    outcome.plan.environment = plan.environment;
    outcome.plan.pam_login = plan.pam_login;
    outcome.plan.deferred_resources = plan.deferred_resources;
    outcome.plan.delete_candidates = plan.delete_candidates;
    outcome.plan.errors.extend(plan.errors);
    outcome
        .plan
        .incomplete_reasons
        .extend(plan.incomplete_reasons);
    if let Err(error) = managed
        && outcome.exit_code == 0
    {
        outcome.failure(3, format!("cannot read managed resources: {error}"));
    }
    if !outcome.plan.incomplete_reasons.is_empty() {
        outcome.exit_code = 3;
    }
    if !outcome.plan.errors.is_empty() {
        outcome.exit_code = 4;
    }
}

fn apply_package(
    outcome: &mut Outcome,
    state: &StatePaths,
    bundle: &VerifiedBundle,
    decisions: Option<&Decisions>,
    display: impl FnOnce(&Outcome, &Plan) -> io::Result<()>,
    consider_sudo: bool,
) -> io::Result<bool> {
    let prepared = match apply::prepare_with_decisions(
        bundle,
        state,
        Path::new(ConfigPaths::MACHINE),
        decisions,
    ) {
        Ok(prepared) => prepared.with_action_executable(std::env::current_exe()?),
        Err(error) => {
            outcome.failure(error.code, error.issue);
            outcome.will_bind = false;
            return Ok(consider_sudo && error.permission_denied);
        }
    };
    outcome.will_bind = prepared.will_bind;
    let needs_sudo = consider_sudo && prepared.needs_privilege();
    let ready = prepared.exit_code() == 0;
    if ready {
        display(outcome, prepared.plan())?;
    }
    finish_apply(outcome, prepared, decisions);
    Ok(needs_sudo)
}

fn finish_apply(
    outcome: &mut Outcome,
    prepared: apply::PreparedApply<'_>,
    decisions: Option<&Decisions>,
) {
    outcome.will_bind = prepared.will_bind;
    let ready = prepared.exit_code() == 0;
    let result = match decisions {
        Some(decisions) => prepared.execute_with_decisions(decisions),
        None => prepared.execute(),
    };
    outcome.plan = result.plan;
    outcome.exit_code = result.exit_code;
    outcome.completed = ready.then_some(result.completed);
    outcome.results = result.results;
    outcome.backups = result.backups;
    outcome.withdrawals = result.withdrawals;
}

#[derive(Serialize)]
struct BundleSelection {
    requested: String,
    decision: &'static str,
}

fn current_package(
    cache: &Cache,
    root: &Path,
    host: &str,
    selector: Option<BundleSelector<'_>>,
    strict: bool,
    selection: &mut Option<BundleSelection>,
    stderr: &mut impl Write,
) -> Result<LocatedBundle, bundle::BundleError> {
    if let Some(selector) = selector {
        let requested = match selector {
            BundleSelector::Digest(digest) => digest.to_owned(),
            BundleSelector::Path(path) => path.display().to_string(),
        };
        let report = selection.insert(BundleSelection {
            requested,
            decision: "rejected",
        });
        if let Some(located) = cache.find_current(root, host, selector)? {
            report.decision = "matched";
            return Ok(located);
        }
        let reason = format!(
            "host {host:?}: requested bundle {:?} is missing or not current",
            report.requested
        );
        if strict {
            return Err(bundle::BundleError::Invalid(reason));
        }
        report.decision = "fallback_missing_or_stale";
        writeln!(
            stderr,
            "dotm: {reason}. Selecting from the current workspace."
        )?;
    }
    let output = cache.build_located(root, host)?;
    stderr.write_all(&output.logs)?;
    if selector.is_some() {
        writeln!(
            stderr,
            "dotm: host {host:?}: selected SHA-256 {}",
            output.bundle.info.sha256
        )?;
    }
    Ok(output.bundle)
}

fn write_json(stdout: &mut impl Write, outcome: &Outcome, apply: bool) -> io::Result<()> {
    write_report(
        stdout,
        outcome,
        apply,
        if apply { "apply" } else { "plan" },
        None,
    )
}

fn write_report(
    stdout: &mut impl Write,
    outcome: &Outcome,
    apply: bool,
    command: &'static str,
    install_id: Option<&str>,
) -> io::Result<()> {
    let mut report = Report {
        schema_version: 1,
        command,
        install_id,
        hosts: Vec::new(),
        incomplete_reasons: &[],
        errors: &[],
    };
    if let Some(host) = host_report(outcome, apply) {
        report.hosts.push(host);
    } else {
        report.incomplete_reasons = &outcome.plan.incomplete_reasons;
        report.errors = &outcome.plan.errors;
    }
    serde_json::to_writer(&mut *stdout, &report)?;
    writeln!(stdout)
}

fn host_report(outcome: &Outcome, apply: bool) -> Option<HostReport<'_>> {
    Some(HostReport {
        host: outcome.host.as_deref()?,
        status: Outcome::status(outcome.exit_code, apply),
        exit_code: outcome.exit_code,
        bundle_selection: outcome.selection.as_ref(),
        bundle_sha256: outcome.bundle_sha256.as_deref(),
        workspace_fingerprint: outcome.workspace_fingerprint.as_deref(),
        entry: outcome.entry.as_deref(),
        will_bind: outcome.will_bind,
        changes: outcome
            .plan
            .resources
            .iter()
            .map(|resource| {
                let mut report = ResourceReport::from(resource);
                report.actual_backup_path = outcome.backups.get(report.path).map(PathBuf::as_path);
                if outcome.completed.is_some() {
                    report.result = Some(match outcome.results.get(report.path) {
                        Some(apply::ResourceResult::Completed) => "completed",
                        Some(apply::ResourceResult::Failed) => "failed",
                        None => "pending",
                    });
                }
                report
            })
            .collect(),
        accounts: &outcome.plan.accounts,
        login_shells: &outcome.plan.login_shells,
        systemd_units: &outcome.plan.systemd_units,
        packages: &outcome.plan.packages,
        deferred_resources: &outcome.plan.deferred_resources,
        delete_candidates: &outcome.plan.delete_candidates,
        withdrawal_results: &outcome.withdrawals,
        environment: &outcome.plan.environment,
        pam_login: outcome.plan.pam_login,
        actions: outcome
            .plan
            .actions
            .iter()
            .filter(|action| action.status.is_some())
            .collect(),
        incomplete_reasons: &outcome.plan.incomplete_reasons,
        errors: &outcome.plan.errors,
    })
}

fn write_login_shell(stdout: &mut impl Write, shell: &target::LoginShellPlan) -> io::Result<()> {
    let operation = match shell.operation {
        target::LoginShellOperation::Set => "set",
        target::LoginShellOperation::Restore => "restore",
        target::LoginShellOperation::Unchanged => "unchanged",
        target::LoginShellOperation::Release => "release",
    };
    write_login_shell_change(
        stdout,
        &shell.name,
        shell.before.as_deref(),
        shell.after.as_deref(),
        operation,
    )
}

fn write_login_shell_change(
    stdout: &mut impl Write,
    name: &str,
    before: Option<&str>,
    after: Option<&str>,
    operation: &str,
) -> io::Result<()> {
    let before = before.unwrap_or("(account missing)");
    if let Some(after) = after {
        writeln!(
            stdout,
            "Account {name} login shell: {before} -> {after} ({operation})"
        )
    } else {
        writeln!(stdout, "Account {name} login shell: {before} ({operation})")
    }
}

fn account_attribute_completed(attribute: &str, created: bool, updated: bool) -> bool {
    updated || (created && !matches!(attribute, "password" | "locked"))
}

fn write_sysuser_group(stdout: &mut impl Write, name: &str, create: bool) -> io::Result<()> {
    let status = if create { "create" } else { "reuse" };
    writeln!(stdout, "  primary group {name}: {status}")
}

fn write_account_attribute(
    stdout: &mut impl Write,
    attribute: &str,
    before: &serde_json::Value,
    after: &serde_json::Value,
    needs_change: bool,
    after_creation: bool,
) -> io::Result<()> {
    let when = if after_creation {
        " after creation"
    } else {
        ""
    };
    if attribute == "password" {
        let change = if needs_change { "update" } else { "unchanged" };
        return writeln!(stdout, "  password{when}: {change} (redacted)");
    }
    writeln!(stdout, "  {attribute}{when}: {before} -> {after}")
}

fn write_text(stdout: &mut impl Write, outcome: &Outcome, plan: &Plan) -> io::Result<()> {
    if let Some(host) = &outcome.host {
        if let Some(entry) = &outcome.entry {
            writeln!(stdout, "Host {host}: {entry}")?;
        } else if outcome.bundle_sha256.is_some() {
            writeln!(stdout, "Host {host}")?;
        }
        if outcome.will_bind {
            writeln!(stdout, "First apply will bind this machine to {host}.")?;
        }
    }
    write_packages(stdout, &plan.packages)?;
    for account in &plan.accounts {
        let status = if account.create { "create" } else { "reuse" };
        writeln!(stdout, "Account {}: {status}", account.name)?;
        if let Some(sysuser) = &account.sysuser {
            write_sysuser_group(stdout, &account.name, sysuser.group_create)?;
        }
        for row in &account.attributes {
            write_account_attribute(
                stdout,
                row.attribute,
                &row.before,
                &row.after,
                row.needs_change,
                account.create,
            )?;
        }
        if let Some(linger) = &account.linger {
            if let Some(before) = linger.before {
                writeln!(stdout, "  linger: {before} -> {}", linger.after)?;
            } else {
                writeln!(stdout, "  linger after creation: {}", linger.after)?;
            }
        }
    }
    for shell in &plan.login_shells {
        write_login_shell(stdout, shell)?;
    }
    for dependency in &plan.deferred_resources {
        writeln!(
            stdout,
            "{}: resolve {} after creating account {}",
            dependency.path.display(),
            dependency.attribute,
            dependency.account
        )?;
    }
    if let Some(stage) = plan.pam_login {
        writeln!(stdout, "{stage}")?;
    }
    for resource in &plan.resources {
        let change = match resource.change {
            Change::Add => "add",
            Change::Update => "update",
            Change::TakeOver => "take over without modifying",
            Change::Unchanged => "unchanged",
            Change::ManagementUnknown => "management state unknown",
        };
        let path = &resource.desired.path;
        writeln!(stdout, "{}: {change}", path.display())?;
        if let Some(backup) = &resource.backup_path {
            writeln!(
                stdout,
                "  {} before replacing: {}",
                if resource.encrypted_backup() {
                    "encrypt backup in place"
                } else {
                    "back up in place"
                },
                backup.display()
            )?;
        }
        for difference in &resource.diff {
            writeln!(
                stdout,
                "  {}: {} -> {}",
                difference.attribute, difference.before, difference.after
            )?;
        }
        for (attribute, sources) in &resource.desired.sources {
            for source in sources {
                writeln!(stdout, "  {attribute} from {source}")?;
            }
        }
    }
    for unit in &plan.systemd_units {
        let account = unit.account.as_deref().unwrap_or("system");
        for (attribute, setting) in [("enabled", &unit.enabled), ("running", &unit.running)] {
            if let Some(setting) = setting {
                let before = setting
                    .before
                    .map_or("unknown", |value| if value { "true" } else { "false" });
                let suffix = if attribute == "running"
                    && unit.running_status == Some(target::actions::ActionStatus::SkippedOffline)
                {
                    " (skipped_offline)"
                } else {
                    ""
                };
                writeln!(
                    stdout,
                    "Systemd unit {} ({account}): {attribute} {before} -> {}{suffix}",
                    unit.name, setting.after
                )?;
                for source in &setting.sources {
                    writeln!(stdout, "  {attribute} from {source}")?;
                }
            }
        }
    }
    for environment in &plan.environment {
        let account = environment.account.as_deref().unwrap_or("system");
        let entry = environment
            .entry
            .unwrap_or("the next env exec or user action");
        writeln!(
            stdout,
            "Environment ({account}), used on {entry} at {}:",
            environment.path.display()
        )?;
        for notice in &environment.overrides {
            writeln!(
                stdout,
                "  {} may be overridden by {}",
                notice.name,
                notice.path.display()
            )?;
            for source in &notice.sources {
                writeln!(stdout, "    {source}")?;
            }
        }
        for variable in &environment.variables {
            writeln!(
                stdout,
                "  {}: {} -> {}",
                variable.name,
                variable.before.as_ref().unwrap_or(&serde_json::Value::Null),
                variable.after.as_ref().unwrap_or(&serde_json::Value::Null)
            )?;
            for source in &variable.sources {
                writeln!(stdout, "    {source}")?;
            }
        }
    }
    for action in &plan.actions {
        if let Some(status) = action.status {
            let account = action.account.as_deref().unwrap_or("system");
            writeln!(
                stdout,
                "Action {} ({account}): {}",
                action.name,
                status.as_str()
            )?;
            for path in &action.paths {
                writeln!(stdout, "  {}", path.display())?;
            }
        }
    }
    for candidate in &plan.delete_candidates {
        write_candidate(stdout, candidate)?;
    }
    Ok(())
}

fn write_packages(stdout: &mut impl Write, packages: &PackagePlan) -> io::Result<()> {
    if !packages.official.is_empty() {
        writeln!(
            stdout,
            "Official packages to install: {}",
            packages.official.join(", ")
        )?;
    }
    if !packages.aur.is_empty() {
        let user = packages.aur_user.as_deref().unwrap_or("unavailable");
        writeln!(
            stdout,
            "AUR packages to install with paru as {user}: {}",
            packages.aur.join(", ")
        )?;
        if packages.aur_authorization.is_some() {
            writeln!(
                stdout,
                "  sudo checks each actual pacman command at install time."
            )?;
        }
    }
    Ok(())
}

fn write_candidate(stdout: &mut impl Write, candidate: &Candidate) -> io::Result<()> {
    writeln!(
        stdout,
        "{}: delete candidate{}{}",
        candidate.path.display(),
        withdrawal::candidate_note(candidate),
        if candidate.pending {
            " (pending decision)"
        } else {
            ""
        },
    )
}
