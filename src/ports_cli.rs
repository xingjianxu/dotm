use std::io::{self, Write};

use clap::{Args, Subcommand};
use console::measure_text_width;
use dotm::build::{Evaluation, PortEntry, PortStatus, PortValue, SourceLocation};
use dotm::config;
use serde::Serialize;

use crate::cli::{HostSelectorArgs, SingleHostArgs, nonempty_without_dash};
use crate::output::{Output, Tone, clean, pad_right};
use crate::query_cli::{self, Lookup};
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

#[derive(Default, Serialize)]
struct PortList {
    ports: Vec<PortEntry>,
}

#[derive(Serialize)]
struct Port {
    name: String,
    port: Option<PortEntry>,
}

pub(super) fn run(options: PortsArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match options.command {
        None => query_cli::list(
            ctx,
            "ports",
            options.hosts,
            options.json,
            |evaluation| PortList {
                ports: evaluation.ports,
            },
            |out, host, data, ui| write_table(out, host, &data.ports, ui),
        ),
        Some(PortsCommand::Get { name, target, json }) => {
            query_cli::get(ctx, target.host, json, Port { name, port: None })
        }
    }
}

impl Lookup for Port {
    const COMMAND: &'static str = "ports_get";

    fn validate(&self) -> Result<(), config::Error> {
        if !valid_port_name(&self.name) {
            return Err(config::Error::Invalid(format!(
                "端口名 {:?} 无效；须为 1 至 64 个以小写字母开头的 ASCII 小写字母、数字或下划线",
                self.name
            )));
        }
        Ok(())
    }

    fn lookup(&mut self, evaluation: Evaluation) -> Result<(), String> {
        self.port = evaluation
            .ports
            .into_iter()
            .find(|entry| entry.name == self.name);
        if self.port.is_none() {
            return Err(format!(
                "主机 {:?}：端口 {:?} 未定义",
                evaluation.host, self.name
            ));
        }
        Ok(())
    }

    fn write_value(&self, out: &mut impl Write) -> io::Result<()> {
        let entry = self.port.as_ref().expect("successful port query");
        writeln!(out, "{}", format_value(&entry.value))
    }
}

pub(super) fn usage_error() -> io::Result<u8> {
    writeln!(io::stderr().lock(), "{USAGE}")?;
    Ok(2)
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
