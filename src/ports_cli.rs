use std::ffi::OsString;
use std::io::{self, Write};

use console::measure_text_width;
use dotm::build::{self, PortEntry, PortStatus, PortValue, SourceLocation};
use dotm::bundle::lock_workspace_reader;
use serde::Serialize;

use crate::output::{Color, Output, Tone, clean};

const USAGE: &str = "Usage: dotm ports [--host <name> ...] [--json] [--color auto|always|never]\n       dotm ports get <name> [--host <name>] [--json]";

enum Command {
    List {
        hosts: Vec<String>,
        json: bool,
        color: Color,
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
        Ok(Command::List { hosts, json, color }) => {
            run_list(hosts, json, Output::new(color, false))
        }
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

fn run_list(mut hosts: Vec<String>, json: bool, ui: Output) -> io::Result<u8> {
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
            write_table(&mut stdout, &outcome.host, &outcome.ports, ui)?;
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
    let mut color = None;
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
            "--color" if !get && color.is_none() => {
                let value = arguments.next().ok_or(ParseError::Usage)?;
                color = Some(Color::parse(value).ok_or(ParseError::Usage)?);
            }
            value if get && name.is_none() && !value.is_empty() && !value.starts_with('-') => {
                name = Some(value.to_owned());
            }
            _ => return Err(ParseError::Usage),
        }
    }
    if !get {
        return Ok(Command::List {
            hosts,
            json,
            color: color.unwrap_or_default(),
        });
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

struct PortRow<'a> {
    name: &'a str,
    value: String,
    status: String,
    tone: Tone,
    source: String,
    claims: Vec<String>,
}

impl<'a> From<&'a PortEntry> for PortRow<'a> {
    fn from(port: &'a PortEntry) -> Self {
        let (status, tone) = match port.status {
            PortStatus::Active => ("active", Tone::Good),
            PortStatus::Fixed => ("fixed", Tone::Info),
            PortStatus::Reserved => ("reserved", Tone::Warn),
            PortStatus::Defined => ("defined", Tone::Muted),
        };
        let status = if port.shared {
            format!("{status} (shared)")
        } else {
            status.to_owned()
        };
        let claims = if port.claims.as_slice() == std::slice::from_ref(&port.source) {
            Vec::new()
        } else {
            port.claims.iter().map(format_location).collect()
        };
        Self {
            name: &port.name,
            value: format_value(&port.value),
            status,
            tone,
            source: format_location(&port.source),
            claims,
        }
    }
}

fn write_table(
    output: &mut impl Write,
    host: &str,
    ports: &[PortEntry],
    ui: Output,
) -> io::Result<()> {
    let label = if ui.terminal { "Ports" } else { "" };
    ui.header(output, host, label)?;
    if ports.is_empty() {
        return writeln!(output, "  {}", ui.paint(Tone::Muted, "(no ports)"));
    }

    let rows: Vec<_> = ports.iter().map(PortRow::from).collect();
    let [name_width, value_width, status_width, source_width] =
        rows.iter().fold([4, 4, 6, 6], |mut widths, row| {
            for (width, text) in
                widths
                    .iter_mut()
                    .zip([row.name, &row.value, &row.status, &row.source])
            {
                *width = (*width).max(measure_text_width(text));
            }
            widths
        });
    let leading_width = 8 + name_width + value_width + status_width;
    if leading_width + source_width > ui.width {
        for row in rows {
            write_port_details(output, ui, row)?;
        }
        return Ok(());
    }

    writeln!(
        output,
        "  {}",
        ui.paint(
            Tone::Title,
            format_args!(
                "{:<name_width$}  {:<value_width$}  {:<status_width$}  SOURCE",
                "NAME", "PORT", "STATUS"
            ),
        ),
    )?;
    for row in rows {
        let PortRow {
            name,
            value,
            status,
            tone,
            source,
            claims,
        } = row;
        let status = ui.paint(tone, format_args!("{status:<status_width$}"));
        write!(
            output,
            "  {name:<name_width$}  {value:<value_width$}  {status}  {source}",
        )?;
        if claims.is_empty() {
            writeln!(output)?;
            continue;
        }
        let joined = claims.join(", ");
        if leading_width + measure_text_width(&source) + 10 + measure_text_width(&joined)
            <= ui.width
        {
            writeln!(output, "  claims: {joined}")?;
        } else {
            writeln!(output)?;
            write_claims(output, ui, &claims)?;
        }
    }
    Ok(())
}

fn write_port_details(output: &mut impl Write, ui: Output, row: PortRow<'_>) -> io::Result<()> {
    let status = ui.paint(row.tone, &row.status);
    if 6 + row.name.len() + row.value.len() + row.status.len() <= ui.width {
        writeln!(output, "  {}  {}  {status}", row.name, row.value)?;
    } else {
        writeln!(output, "  {}", ui.paint(Tone::Title, row.name))?;
        writeln!(output, "    port: {}", row.value)?;
        writeln!(output, "    status: {status}")?;
    }
    writeln!(output, "    source: {}", row.source)?;
    write_claims(output, ui, &row.claims)
}

fn write_claims(output: &mut impl Write, ui: Output, claims: &[String]) -> io::Result<()> {
    if claims.is_empty() {
        return Ok(());
    }
    let joined = claims.join(", ");
    if 12 + measure_text_width(&joined) <= ui.width {
        writeln!(output, "    claims: {joined}")
    } else {
        writeln!(output, "    claims:")?;
        for source in claims {
            writeln!(output, "      {source}")?;
        }
        Ok(())
    }
}

fn format_location(location: &SourceLocation) -> String {
    format!("{}:{}", clean(&location.path), location.line)
}
