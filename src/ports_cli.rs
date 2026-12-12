use std::ffi::OsString;
use std::io::{self, Write};

use dotm::build::{self, PortEntry, PortStatus, PortValue, SourceLocation};
use dotm::bundle::lock_workspace_reader;
use serde::Serialize;

const USAGE: &str = "Usage: dotm ports [--host <name> ...] [--json]\n       dotm ports get <name> [--host <name>] [--json]";

enum Command {
    List {
        hosts: Vec<String>,
        json: bool,
    },
    Get {
        name: String,
        host: Option<String>,
        json: bool,
    },
}

enum ParseError {
    Usage,
    InvalidPortName(String),
}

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

#[derive(Serialize)]
struct GetReport {
    schema_version: u32,
    command: &'static str,
    host: String,
    name: String,
    status: &'static str,
    exit_code: u8,
    port: Option<PortEntry>,
    errors: Vec<String>,
}

pub fn run(arguments: &[OsString]) -> io::Result<u8> {
    match parse_options(arguments) {
        Ok(Command::List { hosts, json }) => run_list(hosts, json),
        Ok(Command::Get { name, host, json }) => run_get(name, host, json),
        Err(ParseError::Usage) => {
            eprintln!("{USAGE}");
            Ok(2)
        }
        Err(ParseError::InvalidPortName(name)) => {
            eprintln!(
                "dotm: invalid port name {name:?}; expected 1 to 64 lowercase ASCII letters, digits, or underscores starting with a letter"
            );
            Ok(2)
        }
    }
}

fn run_list(mut hosts: Vec<String>, json: bool) -> io::Result<u8> {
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

fn run_get(name: String, host: Option<String>, json: bool) -> io::Result<u8> {
    let (workspace, local_host) = match crate::prepare_build(host.is_none()) {
        Ok(result) => result,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let host = host.or(local_host).expect("explicit or local host");
    let _reader = lock_workspace_reader(&workspace)?;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let (port, errors, exit_code) = match build::evaluate(&workspace, &host) {
        Ok(evaluation) => {
            stderr.write_all(&evaluation.logs)?;
            match evaluation
                .ports
                .into_iter()
                .find(|entry| entry.name == name)
            {
                Some(entry) => (Some(entry), Vec::new(), 0),
                None => {
                    let message = format!("host {host:?}: port {name:?} is not defined");
                    (None, vec![message], 1)
                }
            }
        }
        Err(error) => {
            stderr.write_all(&error.logs)?;
            (None, vec![error.to_string()], error.exit_code())
        }
    };
    if json {
        let report = GetReport {
            schema_version: 1,
            command: "ports get",
            host,
            name,
            status: if port.is_some() { "ok" } else { "error" },
            exit_code,
            port,
            errors,
        };
        serde_json::to_writer(&mut stdout, &report)?;
        writeln!(stdout)?;
    } else if let Some(entry) = port {
        writeln!(stdout, "{}", format_value(&entry.value))?;
    } else {
        for message in errors {
            writeln!(stderr, "{message}")?;
        }
    }
    Ok(exit_code)
}

fn parse_options(arguments: &[OsString]) -> Result<Command, ParseError> {
    let (get, arguments) = match arguments {
        [first, rest @ ..] if first == "get" => (true, rest),
        _ => (false, arguments),
    };
    let mut arguments = arguments.iter();
    let mut hosts = Vec::new();
    let mut name = None;
    let mut json = false;
    while let Some(argument) = arguments.next() {
        match argument.to_str().ok_or(ParseError::Usage)? {
            "--host" if !get || hosts.is_empty() => {
                let host = arguments
                    .next()
                    .and_then(|host| host.to_str())
                    .filter(|host| !host.is_empty())
                    .ok_or(ParseError::Usage)?;
                hosts.push(host.to_owned());
            }
            "--json" if !json => json = true,
            value if get && name.is_none() && !value.is_empty() && !value.starts_with('-') => {
                name = Some(value.to_owned());
            }
            _ => return Err(ParseError::Usage),
        }
    }
    if !get {
        return Ok(Command::List { hosts, json });
    }
    let name = name.ok_or(ParseError::Usage)?;
    if !valid_port_name(&name) {
        return Err(ParseError::InvalidPortName(name));
    }
    Ok(Command::Get {
        name,
        host: hosts.pop(),
        json,
    })
}

fn valid_port_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .skip(1)
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn format_value(value: &PortValue) -> String {
    match value {
        PortValue::Single { port } => port.to_string(),
        PortValue::List { ports } => ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(","),
        PortValue::Range { start, end } => format!("{start}..{end}"),
    }
}

fn write_table(output: &mut impl Write, host: &str, ports: &[PortEntry]) -> io::Result<()> {
    writeln!(output, "Host {host}:")?;
    if ports.is_empty() {
        return writeln!(output, "  (no ports)");
    }

    let rows: Vec<_> = ports
        .iter()
        .map(|port| {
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
            (port, format_value(&port.value), status)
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
