use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Sender};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use dotm::bundle::{BundleError, BundleSelector, Cache, LocatedBundle};
use dotm::target::Plan;
use dotm::target::withdrawal::{Candidate, Decisions, Resolution};
use dotm::transport::{self, ssh};

use super::{
    Options, Outcome, Report, Terminal, current_package, host_report, workspace, write_candidate,
};

#[derive(Deserialize)]
struct Response {
    schema_version: u32,
    command: String,
    hosts: Vec<Value>,
    #[serde(default)]
    incomplete_reasons: Vec<Value>,
    #[serde(default)]
    errors: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
struct ApplyPreview<'a> {
    host: &'a str,
    bundle_sha256: &'a str,
    apply_plan: String,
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
    let mut text = Vec::new();
    writeln!(text, "Bundle SHA-256: {bundle_sha256}")?;
    super::write_text(&mut text, outcome, plan)?;
    let apply_plan = String::from_utf8(text).map_err(io::Error::other)?;
    serde_json::to_writer(
        &mut *stdout,
        &ApplyPreview {
            host,
            bundle_sha256,
            apply_plan,
        },
    )?;
    writeln!(stdout)
}

pub(super) fn run(
    options: Options<'_>,
    apply: bool,
    terminal: Option<&mut Terminal>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<u8> {
    let command = if apply { "apply" } else { "plan" };
    let workspace = workspace().and_then(|(settings, root)| {
        let addresses = ssh::addresses(&root, stderr)?;
        let cache = Cache::from_environment().map_err(dotm::config::Error::Io)?;
        Ok((root, addresses, cache, settings.user.jobs()))
    });
    let mut report = Report {
        schema_version: 1,
        command,
        install_id: None,
        hosts: Vec::with_capacity(options.hosts.len()),
        incomplete_reasons: &[],
        errors: &[],
    };
    let results = match workspace {
        Ok((root, addresses, cache, jobs)) => {
            let hosts = options.hosts.iter().map(|&name| HostRun {
                name,
                address: addresses.get(name).copied(),
                diagnostics: Vec::new(),
                selection: None,
                connection: Connection::Normal,
            });
            run_hosts(
                hosts.collect(),
                jobs,
                (&root, &cache),
                &options,
                apply,
                terminal,
                stdout,
            )?
        }
        Err(error) => options
            .hosts
            .iter()
            .map(|&name| {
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
    let mut exit_code = 0;
    for (host, result) in results {
        stderr.write_all(&host.diagnostics)?;
        let name = host.name;
        let (code, mut host_result, showed_plan) = match result {
            Ok(result) => result,
            Err((code, reason)) => {
                writeln!(stderr, "dotm: SSH {name:?}: {reason}")?;
                (code, failed_host(name, code, &reason, apply), false)
            }
        };
        exit_code = exit_code.max(code);
        if options.json {
            if options.selector.is_some()
                && let Some(selection) = host.selection
            {
                host_result["bundle_selection"] = serde_json::to_value(selection)?;
            }
            report.hosts.push(host_result);
        } else {
            write_text(stdout, name, &host_result, showed_plan)?;
        }
    }
    if options.json {
        serde_json::to_writer(&mut *stdout, &report)?;
        writeln!(stdout)?;
    }
    Ok(exit_code)
}

type HostResult = Result<(u8, Value, bool), (u8, String)>;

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
    Apply {
        decisions: Option<&'a Decisions>,
        show_plan: bool,
    },
    WithdrawalPreview,
}

fn run_hosts<'a>(
    hosts: Vec<HostRun<'a>>,
    jobs: usize,
    workspace: (&Path, &Cache),
    options: &Options<'_>,
    apply: bool,
    terminal: Option<&mut Terminal>,
    stdout: &mut impl Write,
) -> io::Result<Vec<(HostRun<'a>, HostResult)>> {
    let label_preview = hosts.len() > 1;
    let show_plan = apply && !options.json;
    let hosts = if label_preview && jobs > 1 && ssh::may_prompt() {
        run_jobs(
            hosts,
            jobs,
            |_| false,
            |mut host, _| {
                host.check_connection(options.sudo, apply);
                host
            },
            |_| Ok(()),
        )?
    } else {
        hosts
    };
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
                let confirmed = preview.and_then(|(sha256, candidates)| {
                    terminal
                        .confirm(host.name, &sha256, &candidates)
                        .map(Some)
                        .map_err(|error| Err((1, error.to_string())))
                });
                (host, confirmed)
            })
            .collect()
    } else {
        hosts.into_iter().map(|host| (host, Ok(None))).collect()
    };
    run_jobs(
        ready,
        jobs,
        |(host, _)| host.needs_prompt(),
        |(mut host, ready), events| {
            let name = host.name;
            let result = match ready {
                Err(result) => result,
                Ok(approval) => host.request(
                    workspace,
                    options,
                    apply,
                    approval.as_ref(),
                    show_plan,
                    |plan| {
                        let text = if label_preview {
                            format!("Host {name}: apply preview\n{plan}")
                        } else {
                            plan.to_owned()
                        };
                        events
                            .send(Event::Preview(text))
                            .map_err(|_| io::ErrorKind::BrokenPipe.into())
                    },
                ),
            };
            (host, result)
        },
        |preview| writeln!(stdout, "{preview}").and_then(|()| stdout.flush()),
    )
}

enum Event<R> {
    Preview(String),
    Finished(usize, R),
}

// A worker handles one host at a time. Keep previews live on the stdout owner
// and retain the input index for the final report, regardless of finish order.
fn run_jobs<T: Send, R: Send>(
    inputs: Vec<T>,
    jobs: usize,
    needs_prompt: impl Fn(&T) -> bool,
    work: impl Fn(T, &Sender<Event<R>>) -> R + Sync,
    mut display: impl FnMut(String) -> io::Result<()>,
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
    display: &mut impl FnMut(String) -> io::Result<()>,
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
                Event::Preview(text) if displayed.is_ok() => displayed = display(text),
                Event::Preview(_) => {}
                Event::Finished(index, result) => results[index] = Some(result),
            }
        }
        displayed
    })
}

impl HostRun<'_> {
    fn connect(&self, sudo: bool, command: &str) -> Result<Command, (u8, String)> {
        let mut ssh = if self.connection == Connection::Batch {
            ssh::batch_command(self.name, self.address)
        } else {
            ssh::command(self.name, self.address)
        }
        .map_err(|error| (2, error.to_string()))?;
        if sudo {
            ssh.args(["sudo", "-n", "--"]);
        }
        ssh.args(["/usr/bin/dotm", command, "--bundle", "-", "--json"]);
        Ok(ssh)
    }

    fn needs_prompt(&self) -> bool {
        self.connection == Connection::NeedsPrompt
    }

    fn check_connection(&mut self, sudo: bool, apply: bool) {
        self.connection = Connection::Batch;
        let command = if apply { "apply" } else { "plan" };
        if let Ok(mut ssh) = self.connect(sudo, command)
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
    ) -> Result<(String, Vec<Candidate>), HostResult> {
        let ssh = self.connect(options.sudo, "apply").map_err(Err)?;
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
        Ok((package.info.sha256, candidates))
    }

    fn request(
        &mut self,
        workspace: (&Path, &Cache),
        options: &Options<'_>,
        apply: bool,
        approval: Option<&Decisions>,
        show_plan: bool,
        display: impl FnOnce(&str) -> io::Result<()>,
    ) -> HostResult {
        let ssh = self.connect(options.sudo, if apply { "apply" } else { "plan" })?;
        let selector = options
            .selector
            .or_else(|| approval.map(|approved| BundleSelector::Digest(approved.bundle_sha256())));
        let package = self.package(workspace, selector, options.strict_bundle)?;
        if approval.is_some_and(|approved| approved.bundle_sha256() != package.info.sha256) {
            return Err((
                1,
                "configuration changed since withdrawal preflight; retry apply".to_owned(),
            ));
        }
        let request = if apply {
            Exchange::Apply {
                decisions: approval,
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

fn exchange(
    mut ssh: Command,
    host: &str,
    package: &LocatedBundle,
    request: Exchange<'_>,
    display: impl FnOnce(&str) -> io::Result<()>,
    stderr: &mut impl Write,
) -> Result<(u8, Value, bool), (u8, String)> {
    let withdrawal_preview = matches!(request, Exchange::WithdrawalPreview);
    let (command, decisions, show_apply_plan) = match request {
        Exchange::Apply {
            decisions,
            show_plan,
        } => ("apply", decisions, show_plan),
        Exchange::Plan | Exchange::WithdrawalPreview => ("plan", None, false),
    };
    let mut child = ssh
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| (1, format!("cannot start ssh: {error}")))?;
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let mut diagnostics = child.stderr.take().expect("piped stderr");
    // Keep both output pipes flowing during authentication, send, and execution.
    let (status, response, diagnostics, sent) = std::thread::scope(|scope| {
        let sender = scope.spawn(move || {
            if withdrawal_preview {
                transport::send_withdrawal_preview(input, &package.bytes, &package.info.sha256)
            } else {
                transport::send_with_decisions(
                    input,
                    &package.bytes,
                    &package.info.sha256,
                    show_apply_plan,
                    decisions,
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
            &package.info.sha256,
        );
        (
            child.wait(),
            response,
            diagnostic_reader.join().expect("SSH diagnostic reader"),
            sender.join().expect("SSH request writer"),
        )
    });
    let collect_error = |error| (1, format!("cannot collect ssh output: {error}"));
    let status = status.map_err(collect_error)?;
    let diagnostics = diagnostics.map_err(collect_error)?;
    if !diagnostics.is_empty() {
        writeln!(stderr, "dotm: SSH {host:?} diagnostics:")
            .and_then(|()| stderr.write_all(&diagnostics))
            .map_err(|error| (1, error.to_string()))?;
    }
    if status.success() {
        sent.map_err(|error| (1, format!("cannot send bundle: {error}")))?;
    }
    let (output, showed_plan) = response.map_err(collect_error)?;
    let code = status.code().and_then(|code| u8::try_from(code).ok());
    let response = serde_json::from_slice::<Response>(&output).ok();
    let (Some(code @ 0..=4), Some(mut response)) = (code, response) else {
        let diagnostic = String::from_utf8_lossy(&diagnostics);
        let cause = diagnostic.lines().find(|line| line.starts_with("sudo:"));
        return Err((
            1,
            match cause {
                Some(cause) => cause.to_owned(),
                None => format!("SSH target returned {} without a valid report", status),
            },
        ));
    };
    if response.schema_version == 1 {
        // A receiver that rejects the new preview version reports the apply
        // argv it received before it has read the manifest or any package data.
        if response.hosts.is_empty()
            && code != 0
            && (response.command == command || withdrawal_preview && response.command == "apply")
            && (!response.errors.is_empty() || !response.incomplete_reasons.is_empty())
        {
            let mut result = failed_host(
                host,
                code,
                "remote target rejected the request",
                command == "apply",
            );
            result["errors"] = response.errors.into();
            result["incomplete_reasons"] = response.incomplete_reasons.into();
            return Ok((code, result, showed_plan));
        }
        if response.command == command && response.hosts.len() == 1 {
            let result = response.hosts.remove(0);
            if result["host"] == host
                && result["exit_code"] == code
                && (code != 0 || !show_apply_plan || showed_plan)
                && result["status"] == Outcome::status(code, command == "apply")
                && result["bundle_sha256"] == package.info.sha256
                && result["workspace_fingerprint"] == package.info.workspace_fingerprint
                && [
                    "changes",
                    "delete_candidates",
                    "actions",
                    "incomplete_reasons",
                    "errors",
                ]
                .iter()
                .all(|field| result[field].is_array())
            {
                return Ok((code, result, showed_plan));
            }
        }
    }
    Err((1, "SSH target report does not match the request".to_owned()))
}

fn read_response(
    output: impl Read,
    display: Option<impl FnOnce(&str) -> io::Result<()>>,
    host: &str,
    digest: &str,
) -> io::Result<(Vec<u8>, bool)> {
    let mut output = BufReader::new(output);
    let mut response = Vec::new();
    let mut preview = None;
    if let Some(display) = display {
        output.read_until(b'\n', &mut response)?;
        if let Ok(frame) = serde_json::from_slice::<ApplyPreview<'_>>(&response) {
            preview = Some(if frame.host == host && frame.bundle_sha256 == digest {
                display(frame.apply_plan.trim_end_matches('\n'))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "SSH apply preview does not match the request",
                ))
            });
            response.clear();
        }
    }
    // Drain even after a local display error so the SSH process can finish.
    output.read_to_end(&mut response)?;
    let showed_plan = preview.is_some();
    preview.transpose()?;
    Ok((response, showed_plan))
}

fn failed_host(host: &str, code: u8, reason: &str, apply: bool) -> Value {
    let mut outcome = Outcome {
        host: Some(host.to_owned()),
        ..Outcome::default()
    };
    outcome.failure(code, reason);
    serde_json::to_value(host_report(&outcome, apply)).expect("serializable host result")
}

fn write_text(
    stdout: &mut impl Write,
    host: &str,
    result: &Value,
    showed_plan: bool,
) -> io::Result<()> {
    let status = result["status"].as_str().unwrap_or("failed");
    writeln!(stdout, "Host {host}: {status}")?;
    if !showed_plan && let Some(digest) = result["bundle_sha256"].as_str() {
        writeln!(stdout, "Bundle SHA-256: {digest}")?;
    }
    if result["will_bind"] == true && status == "complete" {
        writeln!(stdout, "First apply will bind this machine to {host}.")?;
    }
    if !showed_plan
        && let Some(value) = result.get("packages")
        && let Ok(packages) = dotm::target::PackagePlan::deserialize(value)
    {
        super::write_packages(stdout, &packages)?;
    }
    if !showed_plan && let Some(stage) = result["pam_login"].as_str() {
        writeln!(stdout, "{stage}")?;
    }
    for account in result["accounts"].as_array().into_iter().flatten() {
        let Some(name) = account["name"].as_str() else {
            continue;
        };
        let created = account["creation_result"] == "completed";
        let updated = account["update_result"] == "completed";
        let preview = !showed_plan
            && account["creation_result"].is_null()
            && account["update_result"].is_null();
        let create = account["create"] == true;
        if created {
            writeln!(stdout, "Account {name}: created")?;
        } else if account["creation_result"] == "failed" {
            writeln!(stdout, "Account {name}: creation failed")?;
        }
        if updated {
            writeln!(stdout, "Account {name}: updated")?;
        } else if account["update_result"] == "failed" {
            writeln!(stdout, "Account {name}: update failed")?;
        }
        if preview {
            let status = if create { "create" } else { "reuse" };
            writeln!(stdout, "Account {name}: {status}")?;
            if let Some(group_create) = account["sysuser"]["group_create"].as_bool() {
                super::write_sysuser_group(stdout, name, group_create)?;
            }
        }
        for row in account["attributes"].as_array().into_iter().flatten() {
            let Some(attribute) = row["attribute"].as_str() else {
                continue;
            };
            let needs_change = row["needs_change"] == true;
            if preview
                || (needs_change && super::account_attribute_completed(attribute, created, updated))
            {
                super::write_account_attribute(
                    stdout,
                    attribute,
                    &row["before"],
                    &row["after"],
                    needs_change,
                    preview && create,
                )?;
            }
        }
        let linger = &account["linger"];
        if let Some(after) = linger["after"].as_bool() {
            if linger["result"] == "completed" {
                writeln!(stdout, "Account {name}: set linger to {after}")?;
            } else if preview {
                if let Some(before) = linger["before"].as_bool() {
                    writeln!(stdout, "  linger: {before} -> {after}")?;
                } else {
                    writeln!(stdout, "  linger after creation: {after}")?;
                }
            }
        }
    }
    for shell in result["login_shells"].as_array().into_iter().flatten() {
        if showed_plan && shell["result"] != "completed" {
            continue;
        }
        if let (Some(name), Some(operation)) = (shell["name"].as_str(), shell["operation"].as_str())
        {
            super::write_login_shell_change(
                stdout,
                name,
                shell["before"].as_str(),
                shell["after"].as_str(),
                operation,
            )?;
        }
    }
    for change in result["changes"].as_array().into_iter().flatten() {
        let backup_label = if change["encrypted_backup"] == true {
            "encrypted backup"
        } else {
            "backup"
        };
        let Some(path) = change["path"].as_str() else {
            continue;
        };
        if showed_plan {
            if let Some(result) = change["result"].as_str() {
                writeln!(stdout, "{path}: {result}")?;
            }
            if let Some(backup) = change["actual_backup_path"].as_str() {
                if change["encrypted_backup"] == true {
                    writeln!(stdout, "  encrypted backup: {backup}")?;
                } else {
                    writeln!(stdout, "  backed up to {backup}")?;
                }
            }
            continue;
        }
        let action = match change["change"].as_str() {
            Some("take_over") => "take over without modifying",
            Some("management_unknown") => "management state unknown",
            Some(action) => action,
            None => continue,
        };
        writeln!(stdout, "{path}: {action}")?;
        if let Some(backup) = change["actual_backup_path"]
            .as_str()
            .or_else(|| change["backup_path"].as_str())
        {
            writeln!(stdout, "  {backup_label}: {backup}")?;
        }
        if let Some(result) = change["result"].as_str() {
            writeln!(stdout, "  result: {result}")?;
        }
        for diff in change["diff"].as_array().into_iter().flatten() {
            if let Some(attribute) = diff["attribute"].as_str() {
                writeln!(
                    stdout,
                    "  {attribute}: {} -> {}",
                    diff["before"], diff["after"]
                )?;
            }
        }
        if let Some(sources) = change["sources"].as_object() {
            for (attribute, sites) in sources {
                for site in sites.as_array().into_iter().flatten() {
                    if let (Some(path), Some(line)) = (site["path"].as_str(), site["line"].as_u64())
                    {
                        writeln!(stdout, "  {attribute} from {path}:{line}")?;
                    }
                }
            }
        }
    }
    if !showed_plan {
        for unit in result["systemd_units"].as_array().into_iter().flatten() {
            let Some(name) = unit["name"].as_str() else {
                continue;
            };
            let account = unit["account"].as_str().unwrap_or("system");
            let running_status = unit["running_status"].as_str();
            for attribute in ["enabled", "running"] {
                let setting = &unit[attribute];
                if let Some(after) = setting["after"].as_bool() {
                    let before = setting["before"]
                        .as_bool()
                        .map_or("unknown", |value| if value { "true" } else { "false" });
                    let suffix =
                        if attribute == "running" && running_status == Some("skipped_offline") {
                            " (skipped_offline)"
                        } else {
                            ""
                        };
                    writeln!(
                        stdout,
                        "Systemd unit {name} ({account}): {attribute} {before} -> {after}{suffix}"
                    )?;
                }
            }
        }
        for environment in result["environment"].as_array().into_iter().flatten() {
            let account = environment["account"].as_str().unwrap_or("system");
            let entry = environment["entry"]
                .as_str()
                .unwrap_or("the next env exec or user action");
            let path = environment["path"].as_str().unwrap_or_default();
            writeln!(
                stdout,
                "Environment ({account}), used on {entry} at {path}:"
            )?;
            for notice in environment["overrides"].as_array().into_iter().flatten() {
                if let (Some(name), Some(path)) = (notice["name"].as_str(), notice["path"].as_str())
                {
                    writeln!(stdout, "  {name} may be overridden by {path}")?;
                }
                for source in notice["sources"].as_array().into_iter().flatten() {
                    if let (Some(path), Some(line)) =
                        (source["path"].as_str(), source["line"].as_u64())
                    {
                        writeln!(stdout, "    {path}:{line}")?;
                    }
                }
            }
            for variable in environment["variables"].as_array().into_iter().flatten() {
                if let Some(name) = variable["name"].as_str() {
                    writeln!(
                        stdout,
                        "  {name}: {} -> {}",
                        variable["before"], variable["after"]
                    )?;
                    for source in variable["sources"].as_array().into_iter().flatten() {
                        if let (Some(path), Some(line)) =
                            (source["path"].as_str(), source["line"].as_u64())
                        {
                            writeln!(stdout, "    {path}:{line}")?;
                        }
                    }
                }
            }
        }
    }
    if !showed_plan && let Some(candidates) = result["delete_candidates"].as_array() {
        for candidate in candidates {
            if let Ok(candidate) = serde_json::from_value(candidate.clone()) {
                write_candidate(stdout, &candidate)?;
            }
        }
    }
    if let Some(withdrawals) = result["withdrawal_results"].as_object() {
        for (path, result) in withdrawals {
            if let Ok(result) = serde_json::from_value::<Resolution>(result.clone()) {
                writeln!(stdout, "{path}: {}", result.description())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn account_text_redacts_passwords_for_remote_preview_and_apply() {
    let hash = "$6$fixture$synthetic-remote-password-hash";
    let mut report = serde_json::json!({
        "status": "complete",
        "accounts": [{
            "name": "alice",
            "create": true,
            "attributes": [
                {"attribute": "comment", "before": null, "after": "Alice", "needs_change": true},
                {"attribute": "password", "before": hash, "after": hash, "needs_change": true},
            ],
        }],
    });
    let mut preview = Vec::new();
    write_text(&mut preview, "lab", &report, false).unwrap();
    let preview = String::from_utf8(preview).unwrap();
    assert!(preview.contains("Account alice: create"));
    assert!(preview.contains("password after creation: update (redacted)"));
    assert!(!preview.contains(hash));

    report["accounts"][0]["creation_result"] = "completed".into();
    report["accounts"][0]["update_result"] = "completed".into();
    let mut applied = Vec::new();
    write_text(&mut applied, "lab", &report, true).unwrap();
    let applied = String::from_utf8(applied).unwrap();
    assert!(applied.contains("Account alice: created"));
    assert!(applied.contains("Account alice: updated"));
    assert!(applied.contains("comment: null -> \"Alice\""));
    assert!(applied.contains("password: update (redacted)"));
    assert!(!applied.contains(hash));
}
