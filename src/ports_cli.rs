use std::io::{self, Write};

use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Subcommand};
use console::measure_text_width;
use dotm::build::{self, PortEntry, PortStatus, PortValue, SourceLocation};
use dotm::bundle::lock_workspace_reader;
use serde::Serialize;

use crate::cli::{HostListArgs, nonempty_without_dash};
use crate::output::{self, Color, Output, Tone, clean, pad_right};

const USAGE: &str = "用法: dotm ports [--host <名称> ...] [--json] [--color auto|always|never]\n      dotm ports get <名称> [--host <名称>] [--json]";

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub(super) struct PortsArgs {
    #[command(flatten)]
    list: HostListArgs,
    #[command(subcommand)]
    command: Option<PortsCommand>,
}

#[derive(Subcommand)]
enum PortsCommand {
    /// 打印单个端口的有效值
    Get {
        #[arg(value_parser = nonempty_without_dash)]
        name: String,
        /// 选择逻辑主机名
        #[arg(long, value_name = "NAME", allow_hyphen_values = true, value_parser = NonEmptyStringValueParser::new())]
        host: Option<String>,
        /// 输出机器可读的 JSON
        #[arg(long)]
        json: bool,
    },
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

pub(super) fn run(options: PortsArgs) -> io::Result<u8> {
    match options.command {
        None => run_list(options.list.hosts, options.list.json, options.list.color),
        Some(PortsCommand::Get { name, host, json }) => {
            if !valid_port_name(&name) {
                output::eprint_error(
                    Color::Auto,
                    format!(
                        "端口名 {name:?} 无效；须为 1 至 64 个以小写字母开头的 ASCII 小写字母、数字或下划线"
                    ),
                );
                return Ok(2);
            }
            run_get(name, host, json)
        }
    }
}

pub(super) fn usage_error() -> io::Result<u8> {
    writeln!(io::stderr().lock(), "{USAGE}")?;
    Ok(2)
}

fn run_list(mut hosts: Vec<String>, json: bool, color: Color) -> io::Result<u8> {
    let ui = Output::new(color, false);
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
            output::write_error(&mut stderr, color, error)?;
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
            output::write_error(&mut stderr, Color::Auto, message)?;
        }
    }
    Ok(exit_code)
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
            PortStatus::Active => ("已占用", Tone::Good),
            PortStatus::Fixed => ("固定", Tone::Info),
            PortStatus::Reserved => ("保留", Tone::Warn),
            PortStatus::Defined => ("已定义", Tone::Muted),
        };
        let status = if port.shared {
            format!("{status} (共享)")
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
    let label = if ui.terminal { "端口" } else { "" };
    ui.header(output, host, label)?;
    if ports.is_empty() {
        return writeln!(output, "  {}", ui.paint(Tone::Muted, "(无端口)"));
    }

    let rows: Vec<_> = ports.iter().map(PortRow::from).collect();
    let [name_width, value_width, status_width, source_width] =
        rows.iter().fold([4, 4, 6, 4], |mut widths, row| {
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
            Tone::Muted,
            format!(
                "{}  {}  {}  来源",
                pad_right("名称", name_width),
                pad_right("端口", value_width),
                pad_right("状态", status_width),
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
        let status = ui.paint(tone, pad_right(&status, status_width));
        write!(
            output,
            "  {}  {}  {status}  {source}",
            pad_right(name, name_width),
            pad_right(&value, value_width),
        )?;
        if claims.is_empty() {
            writeln!(output)?;
            continue;
        }
        let joined = claims.join(", ");
        if leading_width + measure_text_width(&source) + 8 + measure_text_width(&joined) <= ui.width
        {
            writeln!(output, "  {} {joined}", ui.paint(Tone::Muted, "占用:"))?;
        } else {
            writeln!(output)?;
            write_claims(output, ui, &claims)?;
        }
    }
    Ok(())
}

fn write_port_details(output: &mut impl Write, ui: Output, row: PortRow<'_>) -> io::Result<()> {
    let status = ui.paint(row.tone, &row.status);
    if 6 + measure_text_width(row.name)
        + measure_text_width(&row.value)
        + measure_text_width(&row.status)
        <= ui.width
    {
        writeln!(output, "  {}  {}  {status}", row.name, row.value)?;
    } else {
        writeln!(output, "  {}", ui.paint(Tone::Title, row.name))?;
        writeln!(output, "    端口: {}", row.value)?;
        writeln!(output, "    状态: {status}")?;
    }
    writeln!(output, "    来源: {}", row.source)?;
    write_claims(output, ui, &row.claims)
}

fn write_claims(output: &mut impl Write, ui: Output, claims: &[String]) -> io::Result<()> {
    if claims.is_empty() {
        return Ok(());
    }
    let joined = claims.join(", ");
    if 10 + measure_text_width(&joined) <= ui.width {
        writeln!(output, "    占用: {joined}")
    } else {
        writeln!(output, "    占用:")?;
        for source in claims {
            writeln!(output, "      {source}")?;
        }
        Ok(())
    }
}

fn format_location(location: &SourceLocation) -> String {
    format!("{}:{}", clean(&location.path), location.line)
}
