use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use dotm::build;
use dotm::bundle::lock_workspace_reader;
use dotm::config;
use dotm::state::StatePaths;
use serde::Serialize;
use serde_json::Value;

use crate::cli::{HostSelectorArgs, SingleHostArgs, nonempty_without_dash};
use crate::output::{self, Output, Tone};
use crate::runtime::RuntimeContext;

const USAGE: &str = "用法: dotm networks [-H <名称> ... | --all] [--explain] [--json]\n      dotm networks get <属性路径> [-H <名称>] [--json]";

#[derive(Args)]
pub(super) struct NetworksArgs {
    #[command(flatten)]
    hosts: HostSelectorArgs,
    /// 显示生成的模块与推导说明
    #[arg(long)]
    explain: bool,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    command: Option<NetworksCommand>,
}

#[derive(Subcommand)]
enum NetworksCommand {
    /// 打印单个网络属性的有效值
    Get {
        #[arg(value_parser = nonempty_without_dash)]
        path: String,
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
    networks: Option<Value>,
    errors: Vec<String>,
}

#[derive(Serialize)]
struct GetReport {
    schema_version: u32,
    command: &'static str,
    host: String,
    path: String,
    status: &'static str,
    exit_code: u8,
    value: Option<Value>,
    errors: Vec<String>,
}

pub(super) fn run(options: NetworksArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match options.command {
        None => run_list(options.hosts, options.explain, options.json, ctx),
        Some(NetworksCommand::Get { path, target, json }) => run_get(path, target.host, json, ctx),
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

fn run_list(
    target: HostSelectorArgs,
    explain: bool,
    json: bool,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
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
        command: "networks",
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
                            networks: evaluation.networks,
                            errors: Vec::new(),
                        }
                    }
                    Err(error) => {
                        stderr.write_all(&error.logs)?;
                        HostReport {
                            host,
                            status: "error",
                            exit_code: error.exit_code(),
                            networks: None,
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
                    write_summary(
                        &mut stdout,
                        &outcome.host,
                        outcome.networks.as_ref(),
                        explain,
                        ui,
                    )?;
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
    path: String,
    mut host: Option<String>,
    json: bool,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
    let mut stderr = io::stderr().lock();
    let result = (|| {
        if !valid_property_path(&path) {
            return Err(config::Error::Invalid(format!(
                "网络属性路径 {path:?} 无效；须使用点分 ASCII 标识符，如 lan.interface 或 pnet.subnets"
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
                let value = evaluation
                    .networks
                    .as_ref()
                    .and_then(|snap| snap.get("properties"))
                    .and_then(|props| props.get(&path))
                    .cloned();
                match value {
                    Some(found) => (Some(found), Vec::new(), 0),
                    None => (
                        None,
                        vec![format!("主机 {selected:?}：网络属性 {path:?} 未定义")],
                        1,
                    ),
                }
            }
            Err(error) => {
                stderr.write_all(&error.logs).map_err(config::Error::Io)?;
                (None, vec![error.to_string()], error.exit_code())
            }
        };
        Ok(result)
    })();
    let (value, errors, exit_code) =
        result.unwrap_or_else(|error| (None, vec![error.to_string()], error.exit_code()));
    let mut stdout = io::stdout().lock();
    if json {
        let report = GetReport {
            schema_version: 1,
            command: "networks_get",
            host: host.unwrap_or_else(|| "local".to_owned()),
            path,
            status: if value.is_some() { "ok" } else { "error" },
            exit_code,
            value,
            errors,
        };
        crate::inspect_cli::write_json(&mut stdout, &report)?;
    } else if let Some(val) = value {
        match val {
            Value::String(s) => writeln!(stdout, "{s}")?,
            Value::Number(n) => writeln!(stdout, "{n}")?,
            Value::Bool(b) => writeln!(stdout, "{b}")?,
            Value::Array(items) => {
                for item in items {
                    match item {
                        Value::String(s) => writeln!(stdout, "{s}")?,
                        other => writeln!(stdout, "{other}")?,
                    }
                }
            }
            other => writeln!(stdout, "{other}")?,
        }
    } else {
        for message in errors {
            output::write_error(&mut stderr, ctx.color, message)?;
        }
    }
    Ok(exit_code)
}

fn valid_property_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 128
        && !path.starts_with('.')
        && !path.ends_with('.')
        && !path.contains("..")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

fn write_summary(
    out: &mut impl Write,
    host: &str,
    snapshot: Option<&Value>,
    explain: bool,
    ui: Output,
) -> io::Result<()> {
    let label = if ui.terminal { "网络" } else { "" };
    ui.header(out, host, label)?;
    let Some(snap) = snapshot else {
        writeln!(out, "  {}", ui.paint(Tone::Muted, "未声明 networks DSL"))?;
        return Ok(());
    };
    let router = snap.get("router").and_then(Value::as_bool).unwrap_or(false);
    writeln!(out, "  角色: {}", if router { "router" } else { "host" })?;

    if let Some(nets) = snap.get("networks").and_then(Value::as_array)
        && !nets.is_empty()
    {
        writeln!(out, "  网络:")?;
        for net in nets {
            let name = net.get("name").and_then(Value::as_str).unwrap_or("");
            let kind = net.get("kind").and_then(Value::as_str).unwrap_or("");
            let iface = net.get("interface").and_then(Value::as_str).unwrap_or("-");
            let addrs: Vec<_> = net
                .get("addresses")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|a| a.get("cidr").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            let addr_text = if addrs.is_empty() {
                "-".to_owned()
            } else {
                addrs.join(", ")
            };
            writeln!(out, "    {name} ({kind})  接口={iface}  地址={addr_text}")?;
        }
    }

    if let Some(pppoes) = snap.get("pppoes").and_then(Value::as_array)
        && !pppoes.is_empty()
    {
        writeln!(out, "  PPPoE:")?;
        for p in pppoes {
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let over = p.get("over").and_then(Value::as_str).unwrap_or("-");
            let ifname = p.get("ifname").and_then(Value::as_str).unwrap_or("-");
            writeln!(out, "    {name}  承载={over}  接口={ifname}")?;
        }
    }

    if let Some(ets) = snap.get("easytiers").and_then(Value::as_array)
        && !ets.is_empty()
    {
        writeln!(out, "  EasyTier:")?;
        for et in ets {
            let name = et.get("name").and_then(Value::as_str).unwrap_or("");
            let iface = et.get("interface").and_then(Value::as_str).unwrap_or("-");
            let ipv4 = et.get("ipv4").and_then(Value::as_str).unwrap_or("-");
            writeln!(out, "    {name}  接口={iface}  地址={ipv4}")?;
        }
    }

    if let Some(eps) = snap.get("endpoints").and_then(Value::as_array)
        && !eps.is_empty()
    {
        writeln!(out, "  端点:")?;
        for ep in eps {
            let name = ep.get("name").and_then(Value::as_str).unwrap_or("");
            let addr = ep.get("address").and_then(Value::as_str).unwrap_or("-");
            let via = ep.get("via").and_then(Value::as_str).unwrap_or("-");
            writeln!(out, "    {name}  地址={addr}  经由={via}")?;
        }
    }

    if let Some(proxies) = snap.get("proxies").and_then(Value::as_array)
        && !proxies.is_empty()
    {
        writeln!(out, "  代理:")?;
        for proxy in proxies {
            let name = proxy.get("name").and_then(Value::as_str).unwrap_or("");
            let module = proxy.get("module").and_then(Value::as_str).unwrap_or("-");
            writeln!(out, "    {name}  模块={module}")?;
        }
    }

    if explain {
        if let Some(updates) = snap.get("ddns").and_then(Value::as_array) {
            write_ddns_explanation(out, updates)?;
        }
        if let Some(mods) = snap.get("generated_modules").and_then(Value::as_array)
            && !mods.is_empty()
        {
            writeln!(out, "  生成模块与推导:")?;
            for item in mods {
                let module = item.get("module").and_then(Value::as_str).unwrap_or("");
                let reason = item.get("reason").and_then(Value::as_str).unwrap_or("");
                let site = item.get("site").and_then(Value::as_str).unwrap_or("-");
                writeln!(out, "    {module}  ← {reason} ({site})")?;
            }
        }
        if let Some(entries) = snap.get("overrides").and_then(Value::as_array)
            && !entries.is_empty()
        {
            writeln!(out, "  主机裁决:")?;
            for item in entries {
                let module = item["implementation"].as_str().unwrap_or("-");
                let key = item["key"].as_str().unwrap_or("-");
                let action = if item["withdrawn"] == true {
                    "撤回"
                } else {
                    "覆盖"
                };
                if let Some(sources) = item["sources"].as_array() {
                    for site in sources {
                        let path = site["path"].as_str().unwrap_or("-");
                        let line = &site["line"];
                        writeln!(out, "    {module}  {action} {key} ({path}:{line})")?;
                    }
                }
            }
        }
    }

    Ok(())
}

fn write_ddns_explanation(out: &mut impl Write, updates: &[Value]) -> io::Result<()> {
    writeln!(out, "  DDNS 声明:")?;
    for update in updates {
        let name = update["name"].as_str().unwrap_or("-");
        let site = update["site"].as_str().unwrap_or("-");
        writeln!(out, "    {name} ({site})")?;
        for (key, family) in [("ipv4", "IPv4"), ("ipv6", "IPv6")] {
            let Some(source) = update.get(key) else {
                continue;
            };
            if let Some(interface) = source["interface"].as_str() {
                if let Some(network) = source["network"].as_str() {
                    writeln!(out, "      {family}  接口={interface}  网络={network}")?;
                } else {
                    writeln!(out, "      {family}  接口={interface}")?;
                }
            } else {
                writeln!(out, "      {family}  公网查询")?;
            }
        }
    }
    Ok(())
}
