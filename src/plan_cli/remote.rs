use std::io::{self, Write};
use std::net::IpAddr;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::Value;

use dotm::bundle::{BundleError, Cache, LocatedBundle};
use dotm::transport::{self, ssh};

use super::{Options, Outcome, Report, current_package, host_report, workspace};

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

pub(super) fn run(
    options: Options<'_>,
    apply: bool,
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
                host,
                addresses.get(host).copied(),
                root,
                cache,
                &options,
                command,
                stderr,
            ),
            Err(error) => Err((error.exit_code(), error.to_string())),
        };
        let (code, host_result) = match result {
            Ok(result) => result,
            Err((code, reason)) => {
                writeln!(stderr, "dotm: SSH {host:?}: {reason}")?;
                let result = failed_host(host, code, &reason, apply);
                (code, result)
            }
        };
        exit_code = exit_code.max(code);
        if options.json {
            report.hosts.push(host_result);
        } else {
            write_text(stdout, host, &host_result)?;
        }
    }
    if options.json {
        serde_json::to_writer(&mut *stdout, &report)?;
        writeln!(stdout)?;
    }
    Ok(exit_code)
}

fn run_host(
    host: &str,
    address: Option<IpAddr>,
    root: &Path,
    cache: &Cache,
    options: &Options<'_>,
    command: &str,
    stderr: &mut impl Write,
) -> Result<(u8, Value), (u8, String)> {
    let mut ssh = ssh::command(host, address).map_err(|error| (2, error.to_string()))?;
    let package =
        current_package(cache, root, host, options.selector, stderr).map_err(|error| {
            if let BundleError::Build(error) = &error {
                let _ = stderr.write_all(&error.logs);
            }
            (error.exit_code(), error.to_string())
        })?;
    if options.sudo {
        ssh.args(["sudo", "-n", "--"]);
    }
    ssh.args(["/usr/bin/dotm", command, "--bundle", "-", "--json"]);
    exchange(ssh, host, command, &package, stderr)
}

fn exchange(
    mut ssh: Command,
    host: &str,
    command: &str,
    package: &LocatedBundle,
    stderr: &mut impl Write,
) -> Result<(u8, Value), (u8, String)> {
    let mut child = ssh
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| (1, format!("cannot start ssh: {error}")))?;
    let input = child.stdin.take().expect("piped stdin");
    // Drain both output pipes while sending the request. A target can refuse early.
    let (output, sent) = std::thread::scope(|scope| {
        let sender =
            scope.spawn(move || transport::send(input, &package.bytes, &package.info.sha256));
        (
            child.wait_with_output(),
            sender.join().expect("SSH request writer"),
        )
    });
    let output = output.map_err(|error| (1, format!("cannot collect ssh output: {error}")))?;
    if !output.stderr.is_empty() {
        writeln!(stderr, "dotm: SSH {host:?} diagnostics:")
            .and_then(|()| stderr.write_all(&output.stderr))
            .map_err(|error| (1, error.to_string()))?;
    }
    if output.status.success() {
        sent.map_err(|error| (1, format!("cannot send bundle: {error}")))?;
    }
    let code = output
        .status
        .code()
        .and_then(|code| u8::try_from(code).ok());
    let response = serde_json::from_slice::<Response>(&output.stdout).ok();
    let (Some(code @ 0..=4), Some(mut response)) = (code, response) else {
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        let cause = diagnostic.lines().find(|line| line.starts_with("sudo:"));
        return Err((
            1,
            match cause {
                Some(cause) => cause.to_owned(),
                None => format!(
                    "SSH target returned {} without a valid report",
                    output.status
                ),
            },
        ));
    };
    if response.schema_version == 1 && response.command == command {
        // Rejections before the manifest is read have no target-side host name.
        if response.hosts.is_empty()
            && code != 0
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
            return Ok((code, result));
        }
        if response.hosts.len() == 1 {
            let result = response.hosts.remove(0);
            if result["host"] == host
                && result["exit_code"] == code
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
                return Ok((code, result));
            }
        }
    }
    Err((1, "SSH target report does not match the request".to_owned()))
}

fn failed_host(host: &str, code: u8, reason: &str, apply: bool) -> Value {
    let mut outcome = Outcome {
        host: Some(host.to_owned()),
        ..Outcome::default()
    };
    outcome.failure(code, reason);
    serde_json::to_value(host_report(&outcome, apply)).expect("serializable host result")
}

fn write_text(stdout: &mut impl Write, host: &str, result: &Value) -> io::Result<()> {
    let status = result["status"].as_str().unwrap_or("failed");
    writeln!(stdout, "Host {host}: {status}")?;
    if let Some(digest) = result["bundle_sha256"].as_str() {
        writeln!(stdout, "Bundle SHA-256: {digest}")?;
    }
    if result["will_bind"] == true && status == "complete" {
        writeln!(stdout, "First apply will bind this machine to {host}.")?;
    }
    for change in result["changes"].as_array().into_iter().flatten() {
        let Some(path) = change["path"].as_str() else {
            continue;
        };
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
            writeln!(stdout, "  backup: {backup}")?;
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
    Ok(())
}
