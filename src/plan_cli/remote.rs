use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Sender};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use dotm::bundle::{BundleError, BundleSelector, Cache, LocatedBundle};
use dotm::target::withdrawal::{Candidate, Decisions};
use dotm::target::{Plan, RemountCandidate, RemountMode, RemountPolicy};
use dotm::transport::{self, ssh};

#[cfg(test)]
use crate::output::IconMode;
use crate::output::{self, Color, Output, Tone, clean};
use crate::runtime::RuntimeContext;

use super::render::{self, Phase};
use super::{
    ConfirmationSummary, Deployment, Options, Outcome, Report, TargetResponse, Terminal,
    current_package, diagnostic, host_report, preview_report, verify_current_confirmation,
    workspace, write_json,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ApplyPreview<'a> {
    host: &'a str,
    bundle_sha256: &'a str,
    preview_report: Value,
}

pub(super) fn write_apply_preview(
    stdout: &mut impl Write,
    outcome: &Outcome,
    plan: &Plan,
) -> io::Result<()> {
    let host = outcome.host.as_deref().expect("verified package host");
    let bundle_sha256 = outcome
        .bundle_sha256
        .as_deref()
        .expect("verified package digest");
    serde_json::to_writer(
        &mut *stdout,
        &ApplyPreview {
            host,
            bundle_sha256,
            preview_report: preview_report(outcome, plan)?,
        },
    )?;
    writeln!(stdout)
}

pub(super) fn run(
    options: Options<'_>,
    Deployment {
        apply,
        confirm,
        remount,
        terminal,
    }: Deployment<'_>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    ui: Output,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
    let command = if apply { "apply" } else { "plan" };
    let mut selected = options.hosts.explicit_hosts();
    let workspace = workspace(ctx).and_then(|(settings, root)| {
        if options.hosts.all {
            selected = options.hosts.selected(&root)?;
        }
        if let Some(name) = selected.iter().find(|name| !ssh::valid_alias(name)) {
            return Err(dotm::config::Error::Invalid(format!(
                "{name:?} 不是有效的 OpenSSH 主机别名或 IP 地址"
            )));
        }
        let addresses = ssh::addresses(&root, stderr)?;
        let cache = Cache::from_environment()
            .map_err(dotm::config::Error::Io)?
            .for_batch();
        Ok((root, addresses, cache, settings.user.jobs()))
    });
    let err_color = if options.json {
        Color::Never
    } else {
        options.color
    };
    if let Err(error) = &workspace
        && selected.is_empty()
    {
        output::write_error(stderr, err_color, diagnostic(error, options.json))?;
        let mut outcome = Outcome::default();
        outcome.failure(error.exit_code(), error);
        if options.json {
            write_json(stdout, &outcome, apply)?;
        }
        return Ok(outcome.exit_code);
    }
    let mut report = Report {
        schema_version: 1,
        exit_code: 0,
        command,
        install_id: None,
        hosts: Vec::with_capacity(selected.len()),
        incomplete_reasons: &[],
        errors: &[],
    };
    let results = match workspace {
        Ok((root, addresses, cache, jobs)) => {
            let hosts = selected.iter().map(String::as_str).map(|name| HostRun {
                name,
                address: addresses.get(name).copied(),
                diagnostics: Vec::new(),
                selection: None,
                connection: Connection::Normal,
            });
            let hosts = check_connections(hosts.collect(), jobs, apply && !confirm)?;
            let context = RunContext {
                workspace: (&root, &cache),
                options: &options,
                jobs,
                remount_mode: remount,
            };
            if confirm {
                let operator = terminal.expect("confirmation requires an interactive terminal");
                match run_confirmed(hosts, &context, operator, (stdout, stderr), ui)? {
                    ConfirmedBatch::Applied(results) => results,
                    ConfirmedBatch::Stopped(code) => return Ok(code),
                }
            } else {
                run_hosts(hosts, &context, apply, terminal, |preview| {
                    render::host(stdout, ui, &preview, Phase::Preview)?;
                    stdout.flush()
                })?
            }
        }
        Err(error) => selected
            .iter()
            .map(String::as_str)
            .map(|name| {
                (
                    HostRun {
                        name,
                        address: None,
                        diagnostics: Vec::new(),
                        selection: None,
                        connection: Connection::Normal,
                    },
                    Err((error.exit_code(), error.to_string())),
                )
            })
            .collect(),
    };
    for (host, result) in results {
        stderr.write_all(&host.diagnostics)?;
        let name = host.name;
        let (code, mut host_result, showed_plan) = match result {
            Ok(result) => result,
            Err((code, reason)) => {
                output::write_error(
                    stderr,
                    err_color,
                    format!("SSH {}: {}", clean(name), diagnostic(&reason, options.json)),
                )?;
                (code, failed_host(name, code, &reason, apply), false)
            }
        };
        report.exit_code = report.exit_code.max(code);
        if options.selector.is_some()
            && let Some(selection) = host.selection
        {
            host_result["bundle_selection"] = serde_json::to_value(selection)?;
        }
        if !options.json {
            let phase = match (apply, showed_plan) {
                (true, true) => Phase::Applied,
                (true, false) => Phase::PreflightFailed,
                (false, _) => Phase::Plan,
            };
            render::host(stdout, ui, &host_result, phase)?;
        }
        report.hosts.push(host_result);
    }
    if options.json {
        serde_json::to_writer(&mut *stdout, &report)?;
        writeln!(stdout)?;
    } else if report.hosts.len() > 1 {
        render::summary(stdout, ui, &report.hosts, apply)?;
    }
    Ok(report.exit_code)
}

type HostResult = Result<(u8, Value, bool), (u8, String)>;
type HostResults<'a> = Vec<(HostRun<'a>, HostResult)>;

enum ConfirmedBatch<'a> {
    Applied(HostResults<'a>),
    Stopped(u8),
}

struct PlannedHost {
    package: LocatedBundle,
    report: Value,
    candidates: Vec<Candidate>,
    remounts: Vec<RemountCandidate>,
}

struct HostRun<'a> {
    name: &'a str,
    address: Option<IpAddr>,
    diagnostics: Vec<u8>,
    selection: Option<super::BundleSelection>,
    connection: Connection,
}

#[derive(Clone, Copy, PartialEq)]
enum Connection {
    Normal,
    Batch,
    NeedsPrompt,
}

enum Exchange<'a> {
    Plan,
    ConfirmationPlan,
    Apply {
        decisions: Option<&'a Decisions>,
        remount: Option<&'a RemountPolicy>,
        show_plan: bool,
    },
    WithdrawalPreview,
}

fn check_connections(
    hosts: Vec<HostRun<'_>>,
    jobs: usize,
    apply: bool,
) -> io::Result<Vec<HostRun<'_>>> {
    if hosts.len() < 2 || jobs <= 1 || !ssh::may_prompt() {
        return Ok(hosts);
    }
    run_jobs(
        hosts,
        jobs,
        |_| false,
        |mut host, _| {
            host.check_connection(apply);
            host
        },
        |_| Ok(()),
    )
}

struct RunContext<'a> {
    workspace: (&'a Path, &'a Cache),
    options: &'a Options<'a>,
    jobs: usize,
    remount_mode: Option<RemountMode>,
}

fn run_confirmed<'a>(
    hosts: Vec<HostRun<'a>>,
    context: &RunContext<'_>,
    terminal: &mut Terminal,
    (stdout, stderr): (&mut impl Write, &mut impl Write),
    ui: Output,
) -> io::Result<ConfirmedBatch<'a>> {
    let RunContext {
        workspace,
        options,
        jobs,
        remount_mode,
    } = *context;
    let checked = run_jobs(
        hosts,
        jobs,
        HostRun::needs_prompt,
        |mut host, _| {
            let result = host.preview_for_confirmation(workspace, options);
            (host, result)
        },
        |_| Ok(()),
    )?;
    let mut ready = Vec::with_capacity(checked.len());
    let mut summary = ConfirmationSummary::default();
    let mut exit_code = 0;
    for (mut host, result) in checked {
        stderr.write_all(&std::mem::take(&mut host.diagnostics))?;
        match result {
            Ok(preview) => {
                let pending = render::host(stdout, ui, &preview.report, Phase::Plan)?;
                summary.record(&preview.report, pending);
                ready.push((host, preview));
            }
            Err(Ok((code, report, _))) => {
                exit_code = exit_code.max(code);
                render::host(stdout, ui, &report, Phase::Plan)?;
            }
            Err(Err((code, reason))) => {
                exit_code = exit_code.max(code);
                output::write_error(
                    stderr,
                    options.color,
                    format!("SSH {}: {}", clean(host.name), diagnostic(reason, false)),
                )?;
            }
        }
    }
    if exit_code != 0 {
        writeln!(stdout, "至少一台目标机预检失败，未执行应用")?;
        return Ok(ConfirmedBatch::Stopped(exit_code));
    }
    if !summary.confirm(terminal, stdout)? {
        return Ok(ConfirmedBatch::Stopped(0));
    }

    let mut approved = Vec::with_capacity(ready.len());
    for (host, preview) in ready {
        let decisions =
            terminal.confirm(host.name, &preview.package.info.sha256, &preview.candidates)?;
        let remount = match remount_mode {
            Some(mode) => Some(RemountPolicy::from(mode)),
            None if !preview.remounts.is_empty() => {
                Some(terminal.confirm_remount(host.name, &preview.remounts)?)
            }
            None => None,
        };
        approved.push((host, preview.package, decisions, remount));
    }
    let results = run_jobs(
        approved,
        jobs,
        |(host, _, _, _)| host.needs_prompt(),
        |(mut host, package, decisions, remount), events| {
            if let Err(error) =
                verify_current_confirmation(workspace, &package, &mut host.diagnostics)
            {
                return (host, Err((error.exit_code(), error.to_string())));
            }
            let result = host.request_bundle(
                &package,
                Exchange::Apply {
                    decisions: Some(&decisions),
                    remount: remount.as_ref(),
                    show_plan: true,
                },
                |preview| {
                    events
                        .send(Event::Preview(preview))
                        .map_err(|_| io::ErrorKind::BrokenPipe.into())
                },
            );
            (host, result)
        },
        |preview| {
            render::host(stdout, ui, &preview, Phase::Preview)?;
            stdout.flush()
        },
    )?;
    Ok(ConfirmedBatch::Applied(results))
}

fn run_hosts<'a>(
    hosts: Vec<HostRun<'a>>,
    context: &RunContext<'_>,
    apply: bool,
    terminal: Option<&mut Terminal>,
    display: impl FnMut(Value) -> io::Result<()>,
) -> io::Result<HostResults<'a>> {
    let RunContext {
        workspace,
        options,
        jobs,
        remount_mode,
    } = *context;
    let show_plan = apply && !options.json;
    let ready = if let Some(terminal) = terminal {
        let checked = run_jobs(
            hosts,
            jobs,
            HostRun::needs_prompt,
            |mut host, _| {
                let preview = host.preflight(workspace, options);
                (host, preview)
            },
            |_| Ok(()),
        )?;
        checked
            .into_iter()
            .map(|(host, preview)| {
                let confirmed = preview.and_then(|(sha256, candidates, remounts)| {
                    let decisions = terminal
                        .confirm(host.name, &sha256, &candidates)
                        .map_err(|error| Err((1, error.to_string())))?;
                    let remount = match remount_mode {
                        Some(mode) => Some(RemountPolicy::from(mode)),
                        None if !remounts.is_empty() => Some(
                            terminal
                                .confirm_remount(host.name, &remounts)
                                .map_err(|error| Err((1, error.to_string())))?,
                        ),
                        None => None,
                    };
                    Ok(Some((decisions, remount)))
                });
                (host, confirmed)
            })
            .collect()
    } else {
        hosts.into_iter().map(|host| (host, Ok(None))).collect()
    };
    let default_remount = remount_mode.map(RemountPolicy::from);
    run_jobs(
        ready,
        jobs,
        |(host, _)| host.needs_prompt(),
        |(mut host, ready), events| {
            let result = match ready {
                Err(result) => result,
                Ok(approval) => {
                    let (decisions, remount) = match &approval {
                        Some((decisions, remount)) => (Some(decisions), remount.as_ref()),
                        None => (None, default_remount.as_ref()),
                    };
                    host.request(
                        workspace,
                        options,
                        apply,
                        (decisions, remount),
                        show_plan,
                        |plan| {
                            events
                                .send(Event::Preview(plan))
                                .map_err(|_| io::ErrorKind::BrokenPipe.into())
                        },
                    )
                }
            };
            (host, result)
        },
        display,
    )
}

enum Event<R> {
    Preview(Value),
    Finished(usize, R),
}

fn run_jobs<T: Send, R: Send>(
    inputs: Vec<T>,
    jobs: usize,
    needs_prompt: impl Fn(&T) -> bool,
    work: impl Fn(T, &Sender<Event<R>>) -> R + Sync,
    mut display: impl FnMut(Value) -> io::Result<()>,
) -> io::Result<Vec<R>> {
    let mut results: Vec<_> = (0..inputs.len()).map(|_| None).collect();
    let (parallel, interactive): (Vec<_>, Vec<_>) = inputs
        .into_iter()
        .enumerate()
        .partition(|(_, input)| !needs_prompt(input));
    run_queue(parallel, jobs, &work, &mut display, &mut results)?;
    run_queue(interactive, 1, &work, &mut display, &mut results)?;
    Ok(results
        .into_iter()
        .map(|result| result.expect("host result"))
        .collect())
}

fn run_queue<T: Send, R: Send>(
    inputs: Vec<(usize, T)>,
    jobs: usize,
    work: &(impl Fn(T, &Sender<Event<R>>) -> R + Sync),
    display: &mut impl FnMut(Value) -> io::Result<()>,
    results: &mut [Option<R>],
) -> io::Result<()> {
    let count = inputs.len();
    let queue = Mutex::new(inputs.into_iter());
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        for _ in 0..jobs.min(count) {
            let send = send.clone();
            let queue = &queue;
            scope.spawn(move || {
                loop {
                    let next = queue.lock().expect("batch queue").next();
                    let Some((index, input)) = next else { break };
                    let result = work(input, &send);
                    if send.send(Event::Finished(index, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(send);
        let mut displayed = Ok(());
        for event in receive {
            match event {
                Event::Preview(plan) if displayed.is_ok() => displayed = display(plan),
                Event::Preview(..) => {}
                Event::Finished(index, result) => results[index] = Some(result),
            }
        }
        displayed
    })
}

impl HostRun<'_> {
    fn connect(&self, command: &str) -> Result<Command, (u8, String)> {
        let mut ssh = if self.connection == Connection::Batch {
            ssh::batch_command(self.name, self.address)
        } else {
            ssh::command(self.name, self.address)
        }
        .map_err(|error| (2, error.to_string()))?;
        ssh.args(["/usr/bin/dotm", "__target", "--mode", command, "--json"]);
        Ok(ssh)
    }

    fn needs_prompt(&self) -> bool {
        self.connection == Connection::NeedsPrompt
    }

    fn check_connection(&mut self, apply: bool) {
        self.connection = Connection::Batch;
        let command = if apply { "apply" } else { "plan" };
        if let Ok(mut ssh) = self.connect(command)
            // EOF before the control frame can never apply a package. Only the
            // SSH-layer status matters here; discard the target's rejection.
            && ssh.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .status().is_ok_and(|status| status.code() == Some(255))
        {
            self.connection = Connection::NeedsPrompt;
        }
    }

    fn package(
        &mut self,
        (root, cache): (&Path, &Cache),
        selector: Option<BundleSelector<'_>>,
        strict: bool,
    ) -> Result<LocatedBundle, (u8, String)> {
        current_package(
            cache,
            root,
            self.name,
            selector,
            strict,
            &mut self.selection,
            &mut self.diagnostics,
        )
        .map_err(|error| {
            if let BundleError::Build(error) = &error {
                self.diagnostics.extend_from_slice(&error.logs);
            }
            (error.exit_code(), error.to_string())
        })
    }

    fn preflight(
        &mut self,
        workspace: (&Path, &Cache),
        options: &Options<'_>,
    ) -> Result<(String, Vec<Candidate>, Vec<RemountCandidate>), HostResult> {
        let ssh = self.connect("apply").map_err(Err)?;
        let package = self
            .package(workspace, options.selector, options.strict_bundle)
            .map_err(Err)?;
        let result = exchange(
            ssh,
            self.name,
            &package,
            Exchange::WithdrawalPreview,
            |_| Ok(()),
            &mut self.diagnostics,
        )
        .map_err(Err)?;
        if result.0 != 0 {
            return Err(Ok(result));
        }
        let candidates = serde_json::from_value(result.1["delete_candidates"].clone())
            .map_err(|error| Err((1, format!("invalid SSH withdrawal preflight: {error}"))))?;
        let remounts = remount_candidates(&result.1)?;
        Ok((package.info.sha256, candidates, remounts))
    }

    fn preview_for_confirmation(
        &mut self,
        workspace: (&Path, &Cache),
        options: &Options<'_>,
    ) -> Result<PlannedHost, HostResult> {
        let package = self
            .package(workspace, options.selector, options.strict_bundle)
            .map_err(Err)?;
        let result = self
            .request_bundle(&package, Exchange::ConfirmationPlan, |_| Ok(()))
            .map_err(Err)?;
        if result.0 != 0 {
            return Err(Ok(result));
        }
        let candidates = serde_json::from_value(result.1["delete_candidates"].clone())
            .map_err(|error| Err((1, format!("SSH 目标返回无效的删除候选: {error}"))))?;
        let remounts = remount_candidates(&result.1)?;
        Ok(PlannedHost {
            package,
            report: result.1,
            candidates,
            remounts,
        })
    }

    fn request_bundle(
        &mut self,
        package: &LocatedBundle,
        request: Exchange<'_>,
        display: impl FnOnce(Value) -> io::Result<()>,
    ) -> HostResult {
        let ssh = self.connect(if matches!(request, Exchange::Apply { .. }) {
            "apply"
        } else {
            "plan"
        })?;
        exchange(
            ssh,
            self.name,
            package,
            request,
            display,
            &mut self.diagnostics,
        )
    }

    fn request(
        &mut self,
        workspace: (&Path, &Cache),
        options: &Options<'_>,
        apply: bool,
        (approval, remount): (Option<&Decisions>, Option<&RemountPolicy>),
        show_plan: bool,
        display: impl FnOnce(Value) -> io::Result<()>,
    ) -> HostResult {
        let ssh = self.connect(if apply { "apply" } else { "plan" })?;
        let package = self.package(workspace, options.selector, options.strict_bundle)?;
        if approval.is_some_and(|approved| approved.bundle_sha256() != package.info.sha256) {
            return Err((
                1,
                "configuration changed since withdrawal preflight; retry apply".to_owned(),
            ));
        }
        let request = if apply {
            Exchange::Apply {
                decisions: approval,
                remount,
                show_plan,
            }
        } else {
            Exchange::Plan
        };
        exchange(
            ssh,
            self.name,
            &package,
            request,
            display,
            &mut self.diagnostics,
        )
    }
}

fn remount_candidates(report: &Value) -> Result<Vec<RemountCandidate>, HostResult> {
    let value = &report["disks"]["remounts"];
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value.clone())
        .map_err(|error| Err((1, format!("SSH 目标返回无效的 remount 候选: {error}"))))
}

fn exchange(
    mut ssh: Command,
    host: &str,
    package: &LocatedBundle,
    request: Exchange<'_>,
    display: impl FnOnce(Value) -> io::Result<()>,
    stderr: &mut impl Write,
) -> Result<(u8, Value, bool), (u8, String)> {
    let withdrawal_preview = matches!(request, Exchange::WithdrawalPreview);
    let confirmation = matches!(request, Exchange::ConfirmationPlan);
    let (command, decisions, remount, show_apply_plan) = match request {
        Exchange::Apply {
            decisions,
            remount,
            show_plan,
        } => ("apply", decisions, remount, show_plan),
        Exchange::Plan | Exchange::ConfirmationPlan | Exchange::WithdrawalPreview => {
            ("plan", None, None, false)
        }
    };
    let mut child = ssh
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| (1, format!("无法启动 ssh: {error}")))?;
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let mut diagnostics = child.stderr.take().expect("piped stderr");
    // Keep both output pipes flowing during authentication, send, and execution.
    let (status, response, diagnostics, sent) = std::thread::scope(|scope| {
        let sender = scope.spawn(move || {
            if withdrawal_preview {
                transport::send_withdrawal_preview(input, &package.bytes, &package.info.sha256)
            } else {
                transport::send_with_options(
                    input,
                    &package.bytes,
                    &package.info.sha256,
                    show_apply_plan,
                    decisions,
                    remount,
                )
            }
        });
        let diagnostic_reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            diagnostics.read_to_end(&mut bytes).map(|_| bytes)
        });
        let response = read_response(
            output,
            show_apply_plan.then_some(display),
            host,
            &package.info,
        );
        (
            child.wait(),
            response,
            diagnostic_reader.join().expect("SSH diagnostic reader"),
            sender.join().expect("SSH request writer"),
        )
    });
    let collect_error = |error| (1, format!("无法收集 ssh 输出: {error}"));
    let status = status.map_err(collect_error)?;
    let diagnostics = diagnostics.map_err(collect_error)?;
    if !diagnostics.is_empty() {
        let label = Output::stderr(crate::output::Color::Auto)
            .paint(Tone::Muted, format!("SSH {} 诊断:", clean(host)));
        writeln!(stderr, "{label}")
            .and_then(|()| stderr.write_all(&diagnostics))
            .map_err(|error| (1, error.to_string()))?;
    }
    if status.success() {
        sent.map_err(|error| (1, format!("无法发送配置包: {error}")))?;
    }
    let (output, showed_plan) = response.map_err(collect_error)?;
    let code = status.code().and_then(|code| u8::try_from(code).ok());
    let response = serde_json::from_slice::<TargetResponse>(&output).ok();
    let (Some(code @ 0..=4), Some(mut response)) = (code, response) else {
        return Err((1, format!("SSH 目标返回 {status}，且未包含有效报告")));
    };
    if response.matches_process_exit(code)
        && (!confirmation || code != 0 || response.is_confirmable())
    {
        // A target can reject the control frame before it receives a manifest
        // and has a host to attach to the report.
        if response.hosts.is_empty()
            && code != 0
            && (response.command == command || withdrawal_preview && response.command == "apply")
            && (!response.errors.is_empty() || !response.incomplete_reasons.is_empty())
        {
            let mut result = failed_host(host, code, "远程目标拒绝了请求", command == "apply");
            result["errors"] = response.errors.into();
            result["incomplete_reasons"] = response.incomplete_reasons.into();
            return Ok((code, result, showed_plan));
        }
        if response.command == command && response.hosts.len() == 1 {
            let result = response.hosts.remove(0);
            if (code != 0 || !show_apply_plan || showed_plan)
                && valid_host_report(&result, host, &package.info, code, command == "apply")
            {
                return Ok((code, result, showed_plan));
            }
        }
    }
    Err((1, "SSH 目标返回的报告与请求不匹配".to_owned()))
}

fn read_response(
    output: impl Read,
    display: Option<impl FnOnce(Value) -> io::Result<()>>,
    host: &str,
    bundle: &dotm::bundle::BundleInfo,
) -> io::Result<(Vec<u8>, bool)> {
    let mut output = BufReader::new(output);
    let mut response = Vec::new();
    let mut preview = None;
    if let Some(display) = display {
        output.read_until(b'\n', &mut response)?;
        if let Ok(frame) = serde_json::from_slice::<ApplyPreview<'_>>(&response) {
            let mismatch = || {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "SSH apply preview does not match the request",
                )
            };
            preview = Some(
                if frame.host != host
                    || frame.bundle_sha256 != bundle.sha256
                    || !valid_host_report(&frame.preview_report, host, bundle, 0, false)
                {
                    Err(mismatch())
                } else {
                    display(frame.preview_report)
                },
            );
            response.clear();
        }
    }
    // Drain even after a local display error so the SSH process can finish.
    output.read_to_end(&mut response)?;
    let showed_plan = preview.is_some();
    preview.transpose()?;
    Ok((response, showed_plan))
}

pub(super) fn valid_host_report(
    report: &Value,
    host: &str,
    bundle: &dotm::bundle::BundleInfo,
    code: u8,
    apply: bool,
) -> bool {
    report["host"] == host
        && report["exit_code"] == code
        && report["status"] == Outcome::status(code, apply)
        && report["bundle_sha256"] == bundle.sha256
        && report["workspace_fingerprint"] == bundle.workspace_fingerprint
        && [
            "changes",
            "delete_candidates",
            "actions",
            "incomplete_reasons",
            "errors",
        ]
        .iter()
        .all(|field| report[field].is_array())
}

fn failed_host(host: &str, code: u8, reason: &str, apply: bool) -> Value {
    let mut outcome = Outcome {
        host: Some(host.to_owned()),
        ..Outcome::default()
    };
    outcome.failure(code, reason);
    serde_json::to_value(host_report(&outcome, &outcome.plan, apply))
        .expect("serializable host result")
}

#[cfg(test)]
#[test]
fn account_text_redacts_passwords_for_remote_preview_and_apply() {
    let hash = "$6$fixture$synthetic-remote-password-hash";
    let mut report = serde_json::json!({
        "host": "lab",
        "status": "complete",
        "exit_code": 0,
        "accounts": [{
            "name": "alice",
            "create": true,
            "attributes": [
                {"attribute": "comment", "before": null, "after": "Alice", "needs_change": true},
                {"attribute": "password", "before": hash, "after": hash, "needs_change": true},
            ],
        }],
    });
    let output = Output {
        color: false,
        width: 80,
        verbose: true,
        terminal: false,
        icons: IconMode::Never,
    };
    let mut preview = Vec::new();
    render::host(&mut preview, output, &report, Phase::Preview).unwrap();
    let preview = String::from_utf8(preview).unwrap();
    assert!(preview.contains("账号 alice: 新建"));
    assert!(preview.contains("密码（创建后）: 更新（已脱敏）"));
    assert!(!preview.contains(hash));

    report["accounts"][0]["creation_result"] = "completed".into();
    report["accounts"][0]["update_result"] = "completed".into();
    report["status"] = "succeeded".into();
    let mut applied = Vec::new();
    render::host(&mut applied, output, &report, Phase::Applied).unwrap();
    let applied = String::from_utf8(applied).unwrap();
    assert!(applied.contains("账号 alice: 已新建"));
    assert!(applied.contains("账号 alice: 已更新"));
    assert!(applied.contains(r#"comment: null → "Alice""#));
    assert!(applied.contains("密码: 更新（已脱敏）"));
    assert!(!applied.contains(hash));
}
