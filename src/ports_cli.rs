use std::ffi::OsString;
use std::io::{self, Write};

use dotm::build::{self, PortEntry, PortStatus, PortValue, SourceLocation};
use dotm::bundle::lock_workspace_reader;
use serde::Serialize;

const USAGE: &str = "Usage: dotm ports [--host <name> ...] [--json]";

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    command: &'static str,
    hosts: Vec<HostReport>,
}

#[derive(Serialize)]
struct HostReport {
    host: String,
    status: &'static str,
    exit_code: u8,
    ports: Vec<PortEntry>,
    errors: Vec<String>,
}

pub fn run(arguments: &[OsString]) -> io::Result<u8> {
    let Some((mut hosts, json)) = parse_options(arguments) else {
        eprintln!("{USAGE}");
        return Ok(2);
    };
    let (workspace, local_host) = match crate::prepare_build(hosts.is_empty()) {
        Ok(result) => result,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let _reader = lock_workspace_reader(&workspace)?;
    hosts.extend(local_host);

    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut report = Report {
        schema_version: 1,
        command: "ports",
        hosts: Vec::new(),
    };
    let mut exit_code = 0;
    let mut printed_host = false;
    for host in hosts {
        let outcome = match build::evaluate(&workspace, &host) {
            Ok(evaluation) => {
                stderr.write_all(&evaluation.logs)?;
                HostReport {
                    host,
                    status: "ok",
                    exit_code: 0,
                    ports: evaluation.ports,
                    errors: Vec::new(),
                }
            }
            Err(error) => {
                stderr.write_all(&error.logs)?;
                HostReport {
                    host,
                    status: "error",
                    exit_code: error.exit_code(),
                    ports: Vec::new(),
                    errors: vec![error.to_string()],
                }
            }
        };
        exit_code = exit_code.max(outcome.exit_code);
        if json {
            report.hosts.push(outcome);
        } else if let Some(error) = outcome.errors.first() {
            writeln!(stderr, "{error}")?;
        } else {
            if printed_host {
                writeln!(stdout)?;
            }
            write_table(&mut stdout, &outcome.host, &outcome.ports)?;
            printed_host = true;
        }
    }

    if json {
        serde_json::to_writer(&mut stdout, &report)?;
        writeln!(stdout)?;
    }
    Ok(exit_code)
}

fn parse_options(arguments: &[OsString]) -> Option<(Vec<String>, bool)> {
    let mut arguments = arguments.iter();
    let mut hosts = Vec::new();
    let mut json = false;
    while let Some(argument) = arguments.next() {
        match argument.to_str()? {
            "--host" => {
                let host = arguments.next()?.to_str()?;
                if host.is_empty() {
                    return None;
                }
                hosts.push(host.to_owned());
            }
            "--json" if !json => json = true,
            _ => return None,
        }
    }
    Some((hosts, json))
}

fn write_table(output: &mut impl Write, host: &str, ports: &[PortEntry]) -> io::Result<()> {
    writeln!(output, "Host {host}:")?;
    if ports.is_empty() {
        return writeln!(output, "  (no ports)");
    }

    let rows: Vec<_> = ports
        .iter()
        .map(|port| {
            let value = match &port.value {
                PortValue::Single { port } => port.to_string(),
                PortValue::List { ports } => ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
                PortValue::Range { start, end } => format!("{start}..{end}"),
            };
            let status = match port.status {
                PortStatus::Active => "active",
                PortStatus::Fixed => "fixed",
                PortStatus::Reserved => "reserved",
                PortStatus::Defined => "defined",
            };
            let status = if port.shared {
                format!("{status} (shared)")
            } else {
                status.to_owned()
            };
            (port, value, status)
        })
        .collect();
    let name_width = rows
        .iter()
        .map(|(port, _, _)| port.name.len())
        .max()
        .unwrap_or(0);
    let value_width = rows
        .iter()
        .map(|(_, value, _)| value.len())
        .max()
        .unwrap_or(0);
    let status_width = rows
        .iter()
        .map(|(_, _, status)| status.len())
        .max()
        .unwrap_or(0);
    for (port, value, status) in rows {
        write!(
            output,
            "  {:<name_width$}  {value:<value_width$}  {status:<status_width$}  {}",
            port.name,
            format_location(&port.source),
        )?;
        if !port.claims.is_empty() && port.claims.as_slice() != std::slice::from_ref(&port.source) {
            let claims = port
                .claims
                .iter()
                .map(format_location)
                .collect::<Vec<_>>()
                .join(", ");
            write!(output, "  claims: {claims}")?;
        }
        writeln!(output)?;
    }
    Ok(())
}

fn format_location(location: &SourceLocation) -> String {
    format!("{}:{}", location.path, location.line)
}
