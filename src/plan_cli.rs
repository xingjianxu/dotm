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
    self, AccountPlan, Change, DeferredResource, Difference, Issue, PackagePlan, Plan,
    ResourceKind, ResourcePlan, Source,
};
use dotm::transport::{self, Frame};

use crate::output::{Color, Output, clean};

mod remote;
mod render;
mod sudo;
mod withdrawal;

use render::Phase;
use withdrawal::Terminal;

const OPTIONS: &str = "[--host <name> ...] [--json] [--verbose] [--color auto|always|never] [--sudo] [--bundle <sha256-or-path|->] [--strict-bundle]";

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
    color: Option<Color>,
    verbose: bool,
    local_output_width: Option<u16>,
}

impl Options<'_> {
    fn output(&self) -> Output {
        let mut output = Output::new(self.color.unwrap_or_default(), self.verbose);
        if let Some(width) = self.local_output_width {
            output.terminal = true;
            output.width = usize::from(width);
        }
        output
    }
}

struct WorkspaceRequest<'a> {
    options: Options<'a>,
    apply: bool,
    state: &'a StatePaths,
    output: Output,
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
    report_results: bool,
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
    let parsed = parse_options(arguments);
    let ui = parsed
        .as_ref()
        .map_or_else(|_| Output::new(Color::default(), false), Options::output);
    match parsed {
        Ok(options) if !options.hosts.is_empty() => {
            let mut terminal = apply.then(Terminal::open).flatten();
            return remote::run(
                options,
                apply,
                terminal.as_mut(),
                &mut stdout,
                &mut stderr,
                ui,
            );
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
                                        write_preview(&mut stdout, ui, outcome, plan)?;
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
                output: ui,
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
        let reason = diagnostic(reason, json);
        writeln!(stderr, "dotm: {stage} incomplete: {reason}")?;
    }
    for error in &outcome.plan.errors {
        writeln!(stderr, "dotm: {}", diagnostic(error, json))?;
    }
    if json {
        write_json(&mut stdout, &outcome, report_apply)?;
    } else if let Some(report) = host_report(&outcome, &outcome.plan, report_apply) {
        let phase = match (report_apply, outcome.report_results) {
            (true, true) => Phase::Applied,
            (true, false) => Phase::PreflightFailed,
            (false, _) => Phase::Plan,
        };
        render::host(&mut stdout, ui, &serde_json::to_value(report)?, phase)?;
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
        } else if flag == "--color" && options.color.is_none() {
            options.color = Some(
                arguments
                    .next()
                    .and_then(|value| Color::parse(value))
                    .ok_or(())?,
            );
        } else if flag == "--verbose" && !options.verbose {
            options.verbose = true;
        } else if flag == sudo::OUTPUT_WIDTH && options.local_output_width.is_none() {
            options.local_output_width = Some(
                arguments
                    .next()
                    .and_then(|width| width.to_str())
                    .and_then(|width| width.parse::<u16>().ok())
                    .filter(|&width| width != 0)
                    .ok_or(())?,
            );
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
        || options.local_output_width.is_some() && (!options.stdin || options.json)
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
        output,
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
        let Some(mut privileged) = start_sudo(
            outcome,
            apply,
            options.json,
            true,
            terminal.is_some(),
            output,
        ) else {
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
                    write_preview(stdout, output, outcome, plan)?;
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
            let reason = diagnostic(reason, options.json);
            writeln!(stderr, "dotm: sudo needed for local application: {reason}")?;
        }
        outcome.plan = Plan::default();
        outcome.exit_code = 0;
    } else {
        preview(outcome, state, &package.verified, &machine);
        return Ok(None);
    }

    let interactive_preflight = decisions.is_none() && terminal.is_some();
    match start_sudo(
        outcome,
        apply,
        options.json,
        false,
        interactive_preflight,
        output,
    ) {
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
    output: Output,
) -> Option<sudo::Target> {
    match sudo::Target::start(apply, json, probe, withdrawal_preflight, output) {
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
    outcome.report_results = ready;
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
    if let Some(host) = host_report(outcome, &outcome.plan, apply) {
        report.hosts.push(host);
    } else {
        report.incomplete_reasons = &outcome.plan.incomplete_reasons;
        report.errors = &outcome.plan.errors;
    }
    serde_json::to_writer(&mut *stdout, &report)?;
    writeln!(stdout)
}

fn host_report<'a>(outcome: &'a Outcome, plan: &'a Plan, apply: bool) -> Option<HostReport<'a>> {
    Some(HostReport {
        host: outcome.host.as_deref()?,
        status: Outcome::status(outcome.exit_code, apply),
        exit_code: outcome.exit_code,
        bundle_selection: outcome.selection.as_ref(),
        bundle_sha256: outcome.bundle_sha256.as_deref(),
        workspace_fingerprint: outcome.workspace_fingerprint.as_deref(),
        entry: outcome.entry.as_deref(),
        will_bind: outcome.will_bind,
        changes: plan
            .resources
            .iter()
            .map(|resource| {
                let mut report = ResourceReport::from(resource);
                report.actual_backup_path = outcome.backups.get(report.path).map(PathBuf::as_path);
                if outcome.report_results {
                    report.result = Some(match outcome.results.get(report.path) {
                        Some(apply::ResourceResult::Completed) => "completed",
                        Some(apply::ResourceResult::Failed) => "failed",
                        None => "pending",
                    });
                }
                report
            })
            .collect(),
        accounts: &plan.accounts,
        login_shells: &plan.login_shells,
        systemd_units: &plan.systemd_units,
        packages: &plan.packages,
        deferred_resources: &plan.deferred_resources,
        delete_candidates: &plan.delete_candidates,
        withdrawal_results: &outcome.withdrawals,
        environment: &plan.environment,
        pam_login: plan.pam_login,
        actions: plan
            .actions
            .iter()
            .filter(|action| action.status.is_some())
            .collect(),
        incomplete_reasons: &plan.incomplete_reasons,
        errors: &plan.errors,
    })
}

fn preview_report(outcome: &Outcome, plan: &Plan) -> io::Result<serde_json::Value> {
    let report = host_report(outcome, plan, false).expect("verified package host");
    Ok(serde_json::to_value(report)?)
}

fn write_preview(
    out: &mut impl Write,
    ui: Output,
    outcome: &Outcome,
    plan: &Plan,
) -> io::Result<()> {
    render::host(out, ui, &preview_report(outcome, plan)?, Phase::Preview)
}

fn diagnostic(message: impl std::fmt::Display, json: bool) -> String {
    let message = message.to_string();
    if json { message } else { clean(&message) }
}
