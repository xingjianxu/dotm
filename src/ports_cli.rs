use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use console::measure_text_width;
use dotm::build::{self, PortEntry, PortStatus, PortValue, SourceLocation};
use dotm::bundle::lock_workspace_reader;
use dotm::config;
use dotm::state::StatePaths;
use serde::Serialize;

use crate::cli::{HostSelectorArgs, SingleHostArgs, nonempty_without_dash};
use crate::output::{self, Output, Tone, clean, pad_right};
use crate::runtime::RuntimeContext;

const USAGE: &str = "用法: dotm ports [-H <名称> ... | --all] [--json]\n      dotm ports get <名称> [-H <名称>] [--json]";

#[derive(Args)]
pub(super) struct PortsArgs {
    #[command(flatten)]
    hosts: HostSelectorArgs,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    command: Option<PortsCommand>,
}

#[derive(Subcommand)]
enum PortsCommand {
    /// 打印单个端口的有效值
    Get {
        #[arg(value_parser = nonempty_without_dash)]
        name: String,
        #[command(flatten)]
        target: SingleHostArgs,
        /// 输出机器可读的 JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    command: &'static str,
    exit_code: u8,
    hosts: Vec<HostReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<String>,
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

pub(super) fn run(options: PortsArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match options.command {
        None => run_list(options.hosts, options.json, ctx),
        Some(PortsCommand::Get { name, target, json }) => run_get(name, target.host, json, ctx),
    }
}

pub(super) fn usage_error() -> io::Result<u8> {
    writeln!(io::stderr().lock(), "{USAGE}")?;
    Ok(2)
}

fn workspace(ctx: &RuntimeContext) -> Result<(PathBuf, config::MachineSettings), config::Error> {
    let settings = ctx.settings()?;
    let workspace = ctx
        .workspace(&settings.user)?
        .ok_or(config::Error::NoWorkspace)?;
    Ok((workspace.root, settings.machine))
}

fn local_host(root: &Path, machine: &config::MachineSettings) -> Result<String, config::Error> {
    let selection = config::select_local_host(root, machine, &StatePaths::default())?;
    Ok(selection.host.name)
}

fn run_list(target: HostSelectorArgs, json: bool, ctx: &RuntimeContext) -> io::Result<u8> {
    let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
    let setup = || {
        let (root, machine) = workspace(ctx)?;
        let reader = lock_workspace_reader(&root).map_err(config::Error::Io)?;
        let mut hosts = target.selected(&root)?;
        if hosts.is_empty() {
            hosts.push(local_host(&root, &machine)?);
        }
        Ok::<_, config::Error>((root, reader, hosts))
    };
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut report = Report {
        schema_version: 1,
        command: "ports",
        exit_code: 0,
        hosts: Vec::new(),
        errors: Vec::new(),
    };
    match setup() {
        Ok((root, _reader, hosts)) => {
            let mut printed_host = false;
            let batch = build::EvaluationBatch::default();
            for host in hosts {
                let outcome = match batch.evaluate(&root, &host) {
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
                report.exit_code = report.exit_code.max(outcome.exit_code);
                if json {
                    report.hosts.push(outcome);
                } else if let Some(error) = outcome.errors.first() {
                    output::write_error(&mut stderr, ctx.color, error)?;
                } else {
                    if printed_host {
                        writeln!(stdout)?;
                    }
                    write_table(&mut stdout, &outcome.host, &outcome.ports, ui)?;
                    printed_host = true;
                }
            }
        }
        Err(error) => {
            report.exit_code = error.exit_code();
            if json {
                report.errors.push(error.to_string());
            } else {
                output::write_error(&mut stderr, ctx.color, error)?;
            }
        }
    }
    if json {
        crate::inspect_cli::write_json(&mut stdout, &report)?;
    }
    Ok(report.exit_code)
}

fn run_get(
    name: String,
    mut host: Option<String>,
    json: bool,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
    let mut stderr = io::stderr().lock();
    let result = (|| {
        if !valid_port_name(&name) {
            return Err(config::Error::Invalid(format!(
                "端口名 {name:?} 无效；须为 1 至 64 个以小写字母开头的 ASCII 小写字母、数字或下划线"
            )));
        }
        let (root, machine) = workspace(ctx)?;
        let _reader = lock_workspace_reader(&root).map_err(config::Error::Io)?;
        if host.is_none() {
            host = Some(local_host(&root, &machine)?);
        }
        let selected = host.as_deref().expect("explicit or local host");
        let result = match build::evaluate(&root, selected) {
            Ok(evaluation) => {
                stderr
                    .write_all(&evaluation.logs)
                    .map_err(config::Error::Io)?;
                match evaluation
                    .ports
                    .into_iter()
                    .find(|entry| entry.name == name)
                {
                    Some(entry) => (Some(entry), Vec::new(), 0),
                    None => {
                        let message = format!("主机 {selected:?}：端口 {name:?} 未定义");
                        (None, vec![message], 1)
                    }
                }
            }
            Err(error) => {
                stderr.write_all(&error.logs).map_err(config::Error::Io)?;
                (None, vec![error.to_string()], error.exit_code())
            }
        };
        Ok(result)
    })();
    let (port, errors, exit_code) =
        result.unwrap_or_else(|error| (None, vec![error.to_string()], error.exit_code()));
    let mut stdout = io::stdout().lock();
    if json {
        let report = GetReport {
            schema_version: 1,
            command: "ports_get",
            host: host.unwrap_or_else(|| "local".to_owned()),
            name,
            status: if port.is_some() { "ok" } else { "error" },
            exit_code,
            port,
            errors,
        };
        crate::inspect_cli::write_json(&mut stdout, &report)?;
    } else if let Some(entry) = port {
        writeln!(stdout, "{}", format_value(&entry.value))?;
    } else {
        for message in errors {
            output::write_error(&mut stderr, ctx.color, message)?;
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
