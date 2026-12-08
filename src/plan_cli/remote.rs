use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use dotm::bundle::{BundleError, Cache, LocatedBundle};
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
    mut terminal: Option<&mut Terminal>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> io::Result<u8> {
    let command = if apply { "apply" } else { "plan" };
    let workspace = workspace().and_then(|(_, root)| {
        let addresses = ssh::addresses(&root, stderr)?;
        let cache = Cache::from_environment().map_err(dotm::config::Error::Io)?;
        Ok((root, addresses, cache))
    });
    let mut report = Report {
        schema_version: 1,
        command,
        hosts: Vec::with_capacity(options.hosts.len()),
        incomplete_reasons: &[],
        errors: &[],
    };
    let mut exit_code = 0;
    for &host in &options.hosts {
        let result = match &workspace {
            Ok((root, addresses, cache)) => run_host(
                (host, addresses.get(host).copied()),
                (root, cache),
                &options,
                command,
                terminal.as_deref_mut(),
                (apply && !options.json).then_some(&mut *stdout as &mut dyn Write),
                stderr,
            ),
            Err(error) => Err((error.exit_code(), error.to_string())),
        };
        let (code, host_result, showed_plan) = match result {
            Ok(result) => result,
            Err((code, reason)) => {
                writeln!(stderr, "dotm: SSH {host:?}: {reason}")?;
                let result = failed_host(host, code, &reason, apply);
                (code, result, false)
            }
        };
        exit_code = exit_code.max(code);
        if options.json {
            report.hosts.push(host_result);
        } else {
            write_text(stdout, host, &host_result, showed_plan)?;
        }
    }
    if options.json {
        serde_json::to_writer(&mut *stdout, &report)?;
        writeln!(stdout)?;
    }
    Ok(exit_code)
}

enum Exchange<'d, 'w> {
    Plan,
    Apply {
        decisions: Option<&'d Decisions>,
        display: Option<&'w mut dyn Write>,
    },
    WithdrawalPreview,
}

fn run_host(
    target: (&str, Option<IpAddr>),
    workspace: (&Path, &Cache),
    options: &Options<'_>,
    command: &str,
    terminal: Option<&mut Terminal>,
    display: Option<&mut dyn Write>,
    stderr: &mut impl Write,
) -> Result<(u8, Value, bool), (u8, String)> {
    let (root, cache) = workspace;
    let (host, address) = target;
    let connect = || {
        let mut ssh = ssh::command(host, address).map_err(|error| (2, error.to_string()))?;
        if options.sudo {
            ssh.args(["sudo", "-n", "--"]);
        }
        ssh.args(["/usr/bin/dotm", command, "--bundle", "-", "--json"]);
        Ok(ssh)
    };
    let ssh = connect()?;
    let package =
        current_package(cache, root, host, options.selector, stderr).map_err(|error| {
            if let BundleError::Build(error) = &error {
                let _ = stderr.write_all(&error.logs);
            }
            (error.exit_code(), error.to_string())
        })?;
    let decisions = if let Some(terminal) = terminal {
        let (code, preview, showed_plan) = exchange(
            connect()?,
            host,
            &package,
            Exchange::WithdrawalPreview,
            stderr,
        )?;
        if code != 0 {
            return Ok((code, preview, showed_plan));
        }
        let candidates: Vec<Candidate> =
            serde_json::from_value(preview["delete_candidates"].clone())
                .map_err(|error| (1, format!("invalid SSH withdrawal preflight: {error}")))?;
        Some(
            terminal
                .confirm(host, &package.info.sha256, &candidates)
                .map_err(|error| (1, error.to_string()))?,
        )
    } else {
        None
    };
    let request = if command == "apply" {
        Exchange::Apply {
            decisions: decisions.as_ref(),
            display,
        }
    } else {
        Exchange::Plan
    };
    exchange(ssh, host, &package, request, stderr)
}

fn exchange(
    mut ssh: Command,
    host: &str,
    package: &LocatedBundle,
    request: Exchange<'_, '_>,
    stderr: &mut impl Write,
) -> Result<(u8, Value, bool), (u8, String)> {
    let withdrawal_preview = matches!(request, Exchange::WithdrawalPreview);
    let (command, decisions, display) = match request {
        Exchange::Apply { decisions, display } => ("apply", decisions, display),
        Exchange::Plan | Exchange::WithdrawalPreview => ("plan", None, None),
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
    let show_apply_plan = display.is_some();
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
        let response = read_response(output, display, host, &package.info.sha256);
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
    display: Option<&mut dyn Write>,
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
                writeln!(display, "{}", frame.apply_plan.trim_end_matches('\n'))
                    .and_then(|()| display.flush())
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
            for attribute in ["enabled", "running"] {
                let setting = &unit[attribute];
                if let Some(after) = setting["after"].as_bool() {
                    let before = setting["before"]
                        .as_bool()
                        .map_or("unknown", |value| if value { "true" } else { "false" });
                    writeln!(
                        stdout,
                        "Systemd unit {name} ({account}): {attribute} {before} -> {after}"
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
