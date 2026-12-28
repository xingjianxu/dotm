use std::collections::BTreeMap;
use std::env;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use dotm::apply;
use dotm::bundle::{self, BundleSelector, Cache, LocatedBundle, VerifiedBundle};
use dotm::config::{self, ConfigPaths};
use dotm::state::{ReadBindingError, StatePaths};
use dotm::target::withdrawal::{Candidate, Decisions, Resolution};
use dotm::target::{
    self, AccountPlan, Change, DeferredResource, Difference, Issue, PackagePlan, Plan, RemountMode,
    RemountPolicy, ResourceKind, ResourcePlan, Source,
};
use dotm::transport::{self, Frame};

use crate::cli::HostSelectorArgs;
use crate::output::{self, Color, Output, clean};
use crate::runtime::RuntimeContext;

mod remote;
mod render;
mod socket;
mod withdrawal;

use render::Phase;
use withdrawal::{ConfirmationSummary, Terminal};

const OPTIONS: &str = "[-H <名称> ... | --all] [--json] [--verbose] [--color auto|always|never] [--icons auto|unicode|emoji|ascii|never] [--bundle <SHA-256或路径>] [--strict-bundle]";

#[derive(Args)]
pub(super) struct PlanArgs {
    #[command(flatten)]
    hosts: HostSelectorArgs,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
    /// 展开未变更资源、差异详情和声明来源
    #[arg(long)]
    verbose: bool,
    /// 按 SHA-256 或路径选择配置包
    #[arg(long, value_name = "SHA256-OR-PATH", value_parser = PathBufValueParser::new().try_map(bundle_path))]
    bundle: Option<PathBuf>,
    /// 要求所选配置包必须与当前主机和工作区匹配
    #[arg(long, requires = "bundle")]
    strict_bundle: bool,
}

fn bundle_path(path: PathBuf) -> io::Result<PathBuf> {
    if path == Path::new("-") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--bundle 需要配置包的 SHA-256 或文件路径",
        ));
    }
    Ok(path)
}

#[derive(Clone, Copy, ValueEnum)]
enum RemountOption {
    Always,
    Never,
}

impl From<RemountOption> for RemountMode {
    fn from(option: RemountOption) -> Self {
        match option {
            RemountOption::Always => Self::Always,
            RemountOption::Never => Self::Never,
        }
    }
}

#[derive(Args)]
pub(super) struct ApplyArgs {
    #[command(flatten)]
    plan: PlanArgs,
    /// 预览全部目标后，请求一次确认
    #[arg(long, conflicts_with_all = ["no_confirm", "json"])]
    confirm: bool,
    /// 跳过配置指定的整体确认
    #[arg(long)]
    no_confirm: bool,
    /// 在挂载选项变更时预设是否重新挂载
    #[arg(long, value_enum, value_name = "MODE")]
    remount: Option<RemountOption>,
}

#[derive(Clone, Copy, ValueEnum)]
enum TargetMode {
    Plan,
    Apply,
}

#[derive(Args)]
pub(super) struct TargetArgs {
    #[arg(long, value_enum)]
    mode: TargetMode,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    verbose: bool,
    #[arg(long = socket::HOST_PROBE.trim_start_matches("--"), hide = true)]
    host_probe: bool,
    #[arg(long = socket::WITHDRAWAL_PREFLIGHT.trim_start_matches("--"), hide = true)]
    withdrawal_preflight: bool,
    #[arg(long = socket::OUTPUT_WIDTH.trim_start_matches("--"), hide = true, conflicts_with = "json", value_parser = clap::value_parser!(u16).range(1..))]
    local_output_width: Option<u16>,
}

struct Options<'a> {
    selector: Option<BundleSelector<'a>>,
    strict_bundle: bool,
    hosts: &'a HostSelectorArgs,
    json: bool,
    color: Color,
    verbose: bool,
}

struct Deployment<'a> {
    apply: bool,
    confirm: bool,
    remount: Option<RemountMode>,
    terminal: Option<&'a mut Terminal>,
}

struct WorkspaceRequest<'a> {
    options: Options<'a>,
    deployment: Deployment<'a>,
    state: &'a StatePaths,
    output: Output,
    ctx: &'a RuntimeContext,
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

    fn socket_access_hint(&mut self) {
        if self.exit_code == 3 && !nix::unistd::geteuid().is_root() {
            let hint = dotm::daemon::SOCKET_ACCESS_HINT;
            if !self
                .plan
                .incomplete_reasons
                .iter()
                .any(|issue| issue.message.contains(hint))
            {
                self.failure(3, hint);
            }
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

#[derive(Deserialize)]
struct TargetResponse {
    schema_version: u32,
    command: String,
    exit_code: u8,
    hosts: Vec<Value>,
    #[serde(default)]
    incomplete_reasons: Vec<Value>,
    #[serde(default)]
    errors: Vec<Value>,
}

impl TargetResponse {
    fn matches_process_exit(&self, code: u8) -> bool {
        self.schema_version == 1 && code <= 4 && self.exit_code == code
    }

    fn is_confirmable(&self) -> bool {
        let [host] = self.hosts.as_slice() else {
            return false;
        };
        self.exit_code == 0
            && self.errors.is_empty()
            && self.incomplete_reasons.is_empty()
            && ["errors", "incomplete_reasons"]
                .into_iter()
                .all(|field| host[field].as_array().is_some_and(Vec::is_empty))
    }
}

#[derive(Serialize)]
struct Report<'a, Host> {
    schema_version: u32,
    command: &'static str,
    exit_code: u8,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    automatic_withdrawals: Vec<&'a Path>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    withdrawal_results: &'a BTreeMap<PathBuf, Resolution>,
    actions: Vec<&'a target::actions::Action>,
    #[serde(skip_serializing_if = "<[target::systemd::Unit]>::is_empty")]
    systemd_units: &'a [target::systemd::Unit],
    #[serde(skip_serializing_if = "<[target::environment::EnvironmentPlan]>::is_empty")]
    environment: &'a [target::environment::EnvironmentPlan],
    #[serde(skip_serializing_if = "Option::is_none")]
    pam_login: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disks: Option<target::DiskReport<'a>>,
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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    overwrites_local_changes: bool,
    backup_path: Option<&'a Path>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    save_original: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    conditional_backup: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    package_config_attributes_deferred: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    package_config_attributes_source: Option<&'a str>,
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
            overwrites_local_changes: resource.overwrites_local_changes,
            backup_path: resource.backup_path.as_deref(),
            save_original: resource.saves_original(),
            conditional_backup: resource.existing.is_none() && resource.backup_path.is_some(),
            package_config_attributes_deferred: false,
            package_config_attributes_source: None,
            encrypted_backup: resource.encrypted_backup().then_some(true),
            actual_backup_path: None,
            result: None,
        }
    }
}

pub(super) fn install_usage_error() -> io::Result<u8> {
    let mut outcome = Outcome::default();
    outcome.failure(2, "Usage: dotm __install-apply --bundle - --json");
    write_report(
        &mut io::stdout().lock(),
        &outcome,
        true,
        "install-apply",
        None,
    )?;
    Ok(outcome.exit_code)
}

pub(super) fn install() -> io::Result<u8> {
    let mut outcome = Outcome::default();
    let mut install_id = None;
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
                        None,
                    ),
                    Err(error) => outcome.failure(error.code, error.issue),
                }
                install_id = Some(id);
            }
        },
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

pub(super) fn run_plan(options: &PlanArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    run_workspace_command(
        options,
        Deployment {
            apply: false,
            confirm: false,
            remount: None,
            terminal: None,
        },
        ctx,
    )
}

pub(super) fn run_apply(options: &ApplyArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let confirm = match ctx
        .user_settings()
        .and_then(|settings| options.confirmation(settings.confirm.unwrap_or_default()))
    {
        Ok(value) => value,
        Err(error) => {
            return command_error(true, options.plan.json, ctx.color, error.exit_code(), error);
        }
    };
    let mut terminal = Terminal::open();
    if confirm && terminal.is_none() {
        return command_error(
            true,
            options.plan.json,
            ctx.color,
            3,
            "应用确认需要交互终端",
        );
    }
    run_workspace_command(
        &options.plan,
        Deployment {
            apply: true,
            confirm,
            remount: options.remount.map(RemountMode::from),
            terminal: terminal.as_mut(),
        },
        ctx,
    )
}

impl ApplyArgs {
    fn confirmation(&self, configured: bool) -> Result<bool, config::Error> {
        let confirm = self.confirm || (configured && !self.no_confirm);
        if confirm && self.plan.json {
            return Err(config::Error::Invalid(
                "应用确认需要交互终端；使用 --json 时请显式传入 --no-confirm".to_owned(),
            ));
        }
        Ok(confirm)
    }
}

pub(super) fn usage_error(apply: bool, json: bool) -> io::Result<u8> {
    let (command, confirm) = if apply {
        (
            "apply",
            " [--confirm | --no-confirm] [--remount always|never]",
        )
    } else {
        ("plan", "")
    };
    command_error(
        apply,
        json,
        Color::Auto,
        2,
        format!("用法: dotm {command} {OPTIONS}{confirm}"),
    )
}

fn command_error(
    apply: bool,
    json: bool,
    color: Color,
    code: u8,
    message: impl std::fmt::Display,
) -> io::Result<u8> {
    let mut outcome = Outcome::default();
    outcome.failure(code, message);
    report_outcome(
        &outcome,
        apply,
        json,
        color,
        Output::new(color, false),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

fn run_workspace_command(
    args: &PlanArgs,
    deployment: Deployment<'_>,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
    let options = args.resolve(ctx);
    let apply = deployment.apply;
    let json = options.json;
    let ui = Output::new(options.color, options.verbose).with_icons(ctx.icons);
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    if options.hosts.all || !options.hosts.hosts.is_empty() {
        return remote::run(options, deployment, &mut stdout, &mut stderr, ui, ctx);
    }
    let state = StatePaths::default();
    let request = WorkspaceRequest {
        options,
        deployment,
        state: &state,
        output: ui,
        ctx,
    };
    let mut outcome = Outcome::default();
    // A privileged child reports the received bytes. Only the initiator
    // knows how the explicit workspace selector resolved.
    if json && request.options.selector.is_some() {
        let mut forwarded = Vec::new();
        if let Some(code) = run_workspace(&mut outcome, request, &mut forwarded, &mut stderr)? {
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
    } else if let Some(code) = run_workspace(&mut outcome, request, &mut stdout, &mut stderr)? {
        return Ok(code);
    }
    report_outcome(
        &outcome,
        apply,
        json,
        ctx.color,
        ui,
        &mut stdout,
        &mut stderr,
    )
}

pub(super) fn run_target(options: &TargetArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let apply = matches!(options.mode, TargetMode::Apply);
    let json = options.json;
    if options.withdrawal_preflight && !apply {
        return command_error(apply, json, ctx.color, 2, "撤回预检需要应用模式");
    }
    let mut outcome = Outcome::default();
    let mut report_apply = apply;
    let mut stderr = io::stderr().lock();
    let mut stdout = io::stdout().lock();
    let state = StatePaths::default();
    let mut ui = Output::new(ctx.color, options.verbose).with_icons(ctx.icons);
    if let Some(width) = options.local_output_width {
        ui.terminal = true;
        ui.width = usize::from(width);
    }
    if !nix::unistd::geteuid().is_root() {
        match dotm::daemon::Client::connect() {
            Ok(Some(client)) => {
                let color = (!json).then(|| {
                    match ctx.color {
                        Color::Auto => "auto",
                        Color::Always => "always",
                        Color::Never => "never",
                    }
                    .to_owned()
                });
                let request = dotm::daemon::Request::Target(dotm::daemon::TargetRequest {
                    apply,
                    json,
                    color,
                    verbose: !json && options.verbose,
                    output_width: options.local_output_width,
                    icons: if json { None } else { ui.wire_icons() },
                    host_probe: options.host_probe,
                    withdrawal_preflight: options.withdrawal_preflight,
                });
                return client.proxy_stdio(request, io::stdin(), &mut stdout, &mut stderr);
            }
            Ok(None) => {}
            Err(error) => {
                outcome.failure(1, error);
                return report_outcome(
                    &outcome,
                    apply,
                    json,
                    ctx.color,
                    ui,
                    &mut stdout,
                    &mut stderr,
                );
            }
        }
    }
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
                socket::write_preflight(&mut stdout, &outcome)?;
                match transport::receive(&mut input, &[Frame::Standard]) {
                    Ok(next) if next.sha256 == request.sha256 => Some(Ok(next)),
                    Ok(_) => {
                        outcome.failure(4, "stdin: apply bundle differs from withdrawal preflight");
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
                        request.remount.as_ref(),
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
                    )?;
                } else {
                    preview_target(&mut outcome, &state, &request.bundle);
                }
            }
            Some(Err(())) | None => {}
        }
    }
    report_outcome(
        &outcome,
        report_apply,
        json,
        ctx.color,
        ui,
        &mut stdout,
        &mut stderr,
    )
}

fn report_outcome(
    outcome: &Outcome,
    apply: bool,
    json: bool,
    color: Color,
    ui: Output,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<u8> {
    let err_color = if json { Color::Never } else { color };
    for reason in &outcome.plan.incomplete_reasons {
        let stage = if apply { "应用预检" } else { "预览" };
        let reason = diagnostic(reason, json);
        output::write_warning(stderr, err_color, format!("{stage}不完整: {reason}"))?;
    }
    for error in &outcome.plan.errors {
        output::write_error(stderr, err_color, diagnostic(error, json))?;
    }
    if json {
        write_json(stdout, outcome, apply)?;
    } else if let Some(report) = host_report(outcome, &outcome.plan, apply) {
        let phase = match (apply, outcome.report_results) {
            (true, true) => Phase::Applied,
            (true, false) => Phase::PreflightFailed,
            (false, _) => Phase::Plan,
        };
        render::host(stdout, ui, &serde_json::to_value(report)?, phase)?;
    }
    Ok(outcome.exit_code)
}

impl PlanArgs {
    fn resolve(&self, ctx: &RuntimeContext) -> Options<'_> {
        let selector = self.bundle.as_deref().map(|path| match path.to_str() {
            Some(value)
                if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
            {
                BundleSelector::Digest(value)
            }
            _ => BundleSelector::Path(path),
        });
        Options {
            selector,
            strict_bundle: self.strict_bundle,
            hosts: &self.hosts,
            json: self.json,
            color: ctx.color,
            verbose: self.verbose,
        }
    }
}

fn workspace(ctx: &RuntimeContext) -> Result<(config::Settings, PathBuf), config::Error> {
    let settings = ctx.settings()?;
    let workspace = ctx
        .workspace(&settings.user)?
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
        deployment:
            Deployment {
                apply,
                confirm,
                remount,
                mut terminal,
            },
        state,
        output,
        ctx,
    } = request;
    let (settings, root) = match workspace(ctx) {
        Ok(value) => value,
        Err(error) => {
            outcome.failure(error.exit_code(), error);
            return Ok(None);
        }
    };
    let machine = settings.machine;
    // The binding lookup must stay read-only until overall approval. The
    // ordinary apply lookup can recover an interrupted database journal.
    let preparing_apply = apply && !confirm;
    let mut binding = if preparing_apply {
        state.read_binding_before_apply()
    } else {
        state.read_binding()
    };
    let mut target = None;
    if binding
        .as_ref()
        .is_err_and(ReadBindingError::permission_denied)
    {
        match socket::Target::connect(
            preparing_apply,
            options.json || confirm,
            true,
            preparing_apply && terminal.is_some(),
            output,
        ) {
            Ok(Some(mut privileged)) => {
                let Some(probe) = privileged.binding(stderr)? else {
                    return finish_socket(privileged, None, None, None, outcome, stdout, stderr);
                };
                binding = Ok(probe.binding);
                target = Some(privileged);
            }
            Ok(None) => {}
            Err(error) => {
                outcome.failure(1, error);
                return Ok(None);
            }
        }
    }

    outcome.host = machine.host.clone();
    let package = prepare_package(
        outcome,
        &options,
        preparing_apply,
        &machine,
        &root,
        binding,
        stderr,
    )?;
    let Some(package) = package else {
        if let Some(target) = target {
            target.finish(None, None, None, &mut io::sink(), stderr)?;
        }
        return Ok(None);
    };
    if target.is_none() {
        match socket::Target::connect(
            preparing_apply,
            options.json || confirm,
            false,
            preparing_apply && terminal.is_some(),
            output,
        ) {
            Ok(connected) => target = connected,
            Err(error) => {
                outcome.failure(1, error);
                return Ok(None);
            }
        }
    }
    if confirm {
        let Some(operator) = terminal.as_deref_mut() else {
            unreachable!("the apply command requires an interactive terminal for confirmation");
        };
        if let Some(code) = local_confirmation(
            target.take(),
            &package,
            outcome,
            state,
            output,
            operator,
            (stdout, stderr),
        )? {
            return Ok(Some(code));
        }
        match socket::Target::connect(true, false, false, true, output) {
            Ok(session) => target = session,
            Err(error) => {
                outcome.failure(1, error);
                return Ok(None);
            }
        }
    }
    if let Some(target) = target {
        return run_via_socket(
            target,
            (&root, &package),
            terminal,
            remount,
            outcome,
            stdout,
            stderr,
        );
    }
    if apply {
        let mut decisions = None;
        let mut remount_policy = remount.map(RemountPolicy::from);
        if let Some(terminal) = &mut terminal {
            let mut preflight = Outcome::default();
            preview(&mut preflight, state, &package.verified, &machine);
            if preflight.exit_code == 0 {
                decisions = Some(terminal.confirm(
                    &package.verified.manifest.host,
                    &package.info.sha256,
                    &preflight.plan.delete_candidates,
                )?);
                let remounts = preflight.plan.remount_candidates();
                if remount_policy.is_none() && !remounts.is_empty() {
                    remount_policy =
                        Some(terminal.confirm_remount(&package.verified.manifest.host, remounts)?);
                }
            }
        }
        if (confirm || decisions.is_some())
            && let Err(error) = verify_local_confirmation(&root, &package, stderr)
        {
            outcome.failure(error.exit_code(), error);
            outcome.will_bind = false;
            return Ok(None);
        }
        apply_package(
            outcome,
            state,
            &package.verified,
            decisions.as_ref(),
            remount_policy.as_ref(),
            |outcome, plan| {
                if !options.json {
                    write_preview(stdout, output, outcome, plan)?;
                    stdout.flush()?;
                }
                Ok(())
            },
        )?;
    } else {
        preview(outcome, state, &package.verified, &machine);
    }
    Ok(None)
}

fn local_confirmation(
    target: Option<socket::Target>,
    package: &LocatedBundle,
    outcome: &Outcome,
    state: &StatePaths,
    ui: Output,
    terminal: &mut Terminal,
    (stdout, stderr): (&mut impl Write, &mut impl Write),
) -> io::Result<Option<u8>> {
    let (mut report, code) = if let Some(target) = target {
        let mut response = Vec::new();
        let (code, _) = target.finish(Some(package), None, None, &mut response, stderr)?;
        if response.is_empty() && code != 0 {
            output::write_error(stderr, Color::Auto, "守护进程在返回预检报告前已停止")?;
            return Ok(Some(code));
        }
        let response: TargetResponse = serde_json::from_slice(&response).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("守护进程未返回有效的预检报告: {error}"),
            )
        })?;
        if !response.matches_process_exit(code)
            || response.command != "plan"
            || code == 0 && !response.is_confirmable()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "守护进程预检报告与请求不匹配",
            ));
        }
        match response.hosts.as_slice() {
            [host]
                if remote::valid_host_report(
                    host,
                    &package.info.host,
                    &package.info,
                    code,
                    false,
                ) =>
            {
                (host.clone(), code)
            }
            [] if code != 0 => return Ok(Some(code)),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "守护进程预检主机或配置包与请求不匹配",
                ));
            }
        }
    } else {
        let mut previewed = Outcome::default();
        previewed.set_bundle(&package.verified, &package.info.sha256);
        preview_target(&mut previewed, state, &package.verified);
        (
            preview_report(&previewed, &previewed.plan)?,
            previewed.exit_code,
        )
    };
    if let Some(entry) = &outcome.entry {
        report["entry"] = entry.as_str().into();
    }
    if let Some(selection) = &outcome.selection {
        report["bundle_selection"] = serde_json::to_value(selection)?;
    }
    let pending = render::host(stdout, ui, &report, Phase::Plan)?;
    if code != 0 {
        writeln!(stdout, "预检失败，未执行应用")?;
        return Ok(Some(code));
    }
    let mut summary = ConfirmationSummary::default();
    summary.record(&report, pending);
    if !summary.confirm(terminal, stdout)? {
        return Ok(Some(0));
    }
    Ok(None)
}

fn run_via_socket(
    mut target: socket::Target,
    (workspace, package): (&Path, &LocatedBundle),
    terminal: Option<&mut Terminal>,
    remount_mode: Option<RemountMode>,
    outcome: &mut Outcome,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<Option<u8>> {
    if let Some(terminal) = terminal {
        let confirmation = match target.confirm(package, terminal, remount_mode, stderr) {
            Ok(confirmation) => confirmation,
            Err(error) => {
                let _ = target.finish(None, None, None, &mut io::sink(), stderr);
                return Err(error);
            }
        };
        if confirmation.is_some()
            && let Err(error) = verify_local_confirmation(workspace, package, stderr)
        {
            target.finish(None, None, None, &mut io::sink(), &mut io::sink())?;
            outcome.failure(error.exit_code(), error);
            outcome.will_bind = false;
            return Ok(None);
        }
        let (package, decisions, remount) = match &confirmation {
            Some((decisions, remount)) => (Some(package), Some(decisions), remount.as_ref()),
            None => (None, None, None),
        };
        return finish_socket(target, package, decisions, remount, outcome, stdout, stderr);
    }
    let remount = remount_mode.map(RemountPolicy::from);
    finish_socket(
        target,
        Some(package),
        None,
        remount.as_ref(),
        outcome,
        stdout,
        stderr,
    )
}

fn finish_socket(
    target: socket::Target,
    package: Option<&LocatedBundle>,
    decisions: Option<&Decisions>,
    remount: Option<&RemountPolicy>,
    outcome: &mut Outcome,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<Option<u8>> {
    let (code, reported) = target.finish(package, decisions, remount, stdout, stderr)?;
    if !reported && code != 0 {
        outcome.failure(code, "守护进程在返回目标端结果前已停止");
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
    serde_json::to_writer(&mut *stdout, &socket::HostProbe { binding })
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
            let permission_denied = error.permission_denied();
            let error = config::Error::State(error);
            outcome.failure(error.exit_code(), error);
            if permission_denied {
                outcome.socket_access_hint();
            }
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
            let permission_denied =
                matches!(&error, config::Error::State(error) if error.permission_denied());
            let code = error.exit_code();
            outcome.failure(code, error);
            if permission_denied {
                outcome.socket_access_hint();
            }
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
    if let Err(error) = bundle.check_target_platform() {
        let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
        outcome.failure(if permission_denied { 3 } else { 4 }, error);
        outcome.will_bind = false;
        if permission_denied {
            outcome.socket_access_hint();
        }
        return;
    }
    let managed = state.read_managed_snapshot();
    let mut plan = target::plan_with_snapshot(bundle, machine, managed.as_ref().ok());
    plan.preview_packages(bundle, machine);
    let needs_privilege = plan.needs_privilege()
        || managed
            .as_ref()
            .is_err_and(|error| error.permission_denied());
    let previous = std::mem::replace(&mut outcome.plan, plan);
    outcome.plan.errors.splice(..0, previous.errors);
    outcome
        .plan
        .incomplete_reasons
        .splice(..0, previous.incomplete_reasons);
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
    if needs_privilege {
        outcome.socket_access_hint();
    }
}

fn apply_package(
    outcome: &mut Outcome,
    state: &StatePaths,
    bundle: &VerifiedBundle,
    decisions: Option<&Decisions>,
    remount: Option<&RemountPolicy>,
    display: impl FnOnce(&Outcome, &Plan) -> io::Result<()>,
) -> io::Result<()> {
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
            if error.permission_denied {
                outcome.socket_access_hint();
            }
            return Ok(());
        }
    };
    outcome.will_bind = prepared.will_bind;
    let needs_privilege = prepared.needs_privilege();
    let ready = prepared.exit_code() == 0;
    if ready {
        display(outcome, prepared.plan())?;
    }
    finish_apply(outcome, prepared, decisions, remount);
    if needs_privilege {
        outcome.socket_access_hint();
    }
    Ok(())
}

fn finish_apply(
    outcome: &mut Outcome,
    prepared: apply::PreparedApply<'_>,
    decisions: Option<&Decisions>,
    remount: Option<&RemountPolicy>,
) {
    outcome.will_bind = prepared.will_bind;
    let ready = prepared.exit_code() == 0;
    if ready {
        for resource in &prepared.plan().resources {
            if resource.overwrites_local_changes {
                output::eprint_warning(
                    Color::Auto,
                    format!(
                        "将覆盖 {} 的本地修改",
                        clean(&resource.desired.path.to_string_lossy())
                    ),
                );
            }
        }
    }
    let result = prepared.execute_with_options(decisions, remount);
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
    let fallback = if let Some(selector) = selector {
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
        Some((report, reason))
    } else {
        None
    };

    let output = cache.build_located(root, host);
    if let Some((report, reason)) = fallback {
        if output
            .as_ref()
            .is_ok_and(|built| built.bundle.verified.manifest.target_platform.is_some())
        {
            return Err(bundle::BundleError::Invalid(reason));
        }
        report.decision = "fallback_missing_or_stale";
        output::write_warning(
            stderr,
            Color::Auto,
            format!(
                "主机 {}: 所选配置包 {} 缺失或已过期，改用当前工作区构建",
                clean(host),
                clean(&report.requested)
            ),
        )?;
    }
    let output = output?;
    stderr.write_all(&output.logs)?;
    Ok(output.bundle)
}

fn verify_local_confirmation(
    workspace: &Path,
    package: &LocatedBundle,
    diagnostics: &mut impl Write,
) -> Result<(), bundle::BundleError> {
    if package.verified.manifest.target_platform.is_some() {
        let cache = Cache::from_environment()?;
        verify_current_confirmation((workspace, &cache), package, diagnostics)?;
    }
    Ok(())
}

fn verify_current_confirmation(
    (workspace, cache): (&Path, &Cache),
    package: &LocatedBundle,
    diagnostics: &mut impl Write,
) -> Result<(), bundle::BundleError> {
    if package.verified.manifest.target_platform.is_none() {
        return Ok(());
    }
    let current = match cache.build_located(workspace, &package.info.host) {
        Ok(current) => current,
        Err(error) => {
            if let bundle::BundleError::Build(build) = &error {
                diagnostics.write_all(&build.logs)?;
            }
            return Err(error);
        }
    };
    diagnostics.write_all(&current.logs)?;
    if current.bundle.info.sha256 != package.info.sha256 {
        return Err(bundle::BundleError::Invalid(format!(
            "host {:?}: configuration changed after preview; run apply again",
            package.info.host,
        )));
    }
    Ok(())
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
        exit_code: outcome.exit_code,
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
                report.package_config_attributes_deferred =
                    plan.package_config_attributes_deferred(report.path);
                report.package_config_attributes_source =
                    plan.package_config_attributes_source(report.path);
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
        automatic_withdrawals: plan
            .automatic_withdrawals
            .iter()
            .map(|candidate| candidate.path.as_path())
            .collect(),
        withdrawal_results: &outcome.withdrawals,
        environment: &plan.environment,
        pam_login: plan.pam_login,
        disks: plan.disk_report(),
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
    render::host(out, ui, &preview_report(outcome, plan)?, Phase::Preview).map(|_| ())
}

fn diagnostic(message: impl std::fmt::Display, json: bool) -> String {
    let message = message.to_string();
    if json { message } else { clean(&message) }
}

#[cfg(test)]
mod confirmation_tests {
    use super::*;

    #[test]
    fn confirmation_rejects_contradictory_target_reports() {
        use serde_json::json;

        let success = json!({
            "schema_version": 1,
            "command": "plan",
            "exit_code": 0,
            "hosts": [{"exit_code": 0, "errors": [], "incomplete_reasons": []}],
        });
        let parse = |report| serde_json::from_value::<TargetResponse>(report).unwrap();
        let report = parse(success.clone());
        assert!(report.matches_process_exit(0));
        assert!(!report.matches_process_exit(3));
        assert!(report.is_confirmable());

        for field in ["errors", "incomplete_reasons"] {
            let issue = json!([{"message": "预检未通过"}]);
            let mut contradictory = success.clone();
            contradictory[field] = issue.clone();
            assert!(!parse(contradictory).is_confirmable());
            let mut contradictory = success.clone();
            contradictory["hosts"][0][field] = issue;
            assert!(!parse(contradictory).is_confirmable());
        }
        let mut incomplete = success;
        incomplete["exit_code"] = json!(3);
        incomplete["incomplete_reasons"] = json!([{"message": "预检受阻"}]);
        let report = parse(incomplete);
        assert!(report.matches_process_exit(3));
        assert!(!report.is_confirmable());
    }

    #[test]
    fn resolves_apply_confirmation_preference() {
        let mut args = ApplyArgs {
            plan: PlanArgs {
                hosts: HostSelectorArgs {
                    hosts: Vec::new(),
                    all: false,
                },
                json: false,
                verbose: false,
                bundle: None,
                strict_bundle: false,
            },
            confirm: false,
            no_confirm: false,
            remount: None,
        };
        assert!(!args.confirmation(false).unwrap());
        assert!(args.confirmation(true).unwrap());
        args.plan.json = true;
        assert!(
            args.confirmation(true)
                .unwrap_err()
                .to_string()
                .contains("--no-confirm")
        );
        assert!(!args.confirmation(false).unwrap());
        args.no_confirm = true;
        assert!(!args.confirmation(true).unwrap());
        args.no_confirm = false;
        args.confirm = true;
        assert_eq!(args.confirmation(false).unwrap_err().exit_code(), 2);
        args.plan.json = false;
        assert!(args.confirmation(false).unwrap());
    }
}
