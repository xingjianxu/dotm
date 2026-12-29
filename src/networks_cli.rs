use std::io::{self, Write};

use clap::{Args, Subcommand};
use dotm::build::Evaluation;
use dotm::config;
use serde::Serialize;
use serde_json::Value;

use crate::cli::{HostSelectorArgs, SingleHostArgs, nonempty_without_dash};
use crate::output::{Output, Tone};
use crate::query_cli::{self, Lookup};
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

#[derive(Default, Serialize)]
struct NetworkList {
    networks: Option<Value>,
}

#[derive(Serialize)]
struct Property {
    path: String,
    value: Option<Value>,
}

pub(super) fn run(options: NetworksArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match options.command {
        None => query_cli::list(
            ctx,
            "networks",
            options.hosts,
            options.json,
            |evaluation| NetworkList {
                networks: evaluation.networks,
            },
            |out, host, data, ui| {
                write_summary(out, host, data.networks.as_ref(), options.explain, ui)
            },
        ),
        Some(NetworksCommand::Get { path, target, json }) => {
            query_cli::get(ctx, target.host, json, Property { path, value: None })
        }
    }
}

impl Lookup for Property {
    const COMMAND: &'static str = "networks_get";

    fn validate(&self) -> Result<(), config::Error> {
        if !valid_property_path(&self.path) {
            return Err(config::Error::Invalid(format!(
                "网络属性路径 {:?} 无效；须使用点分 ASCII 标识符，如 lan.interface 或 pnet.subnets",
                self.path
            )));
        }
        Ok(())
    }

    fn lookup(&mut self, evaluation: Evaluation) -> Result<(), String> {
        self.value = evaluation.networks.and_then(|mut snapshot| {
            snapshot
                .get_mut("properties")?
                .as_object_mut()?
                .remove(&self.path)
        });
        if self.value.is_none() {
            return Err(format!(
                "主机 {:?}：网络属性 {:?} 未定义",
                evaluation.host, self.path
            ));
        }
        Ok(())
    }

    fn write_value(&self, out: &mut impl Write) -> io::Result<()> {
        match self.value.as_ref().expect("successful network query") {
            Value::String(s) => writeln!(out, "{s}")?,
            Value::Array(items) => {
                for item in items {
                    match item {
                        Value::String(s) => writeln!(out, "{s}")?,
                        other => writeln!(out, "{other}")?,
                    }
                }
            }
            other => writeln!(out, "{other}")?,
        }
        Ok(())
    }
}

pub(super) fn usage_error() -> io::Result<u8> {
    writeln!(io::stderr().lock(), "{USAGE}")?;
    Ok(2)
}

fn valid_property_path(path: &str) -> bool {
    // Both names in <network>.addresses.<name>.address may be 64 bytes.
    const MAX_PATH_BYTES: usize = 64 + ".addresses.".len() + 64 + ".address".len();
    path.len() <= MAX_PATH_BYTES
        && path.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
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
