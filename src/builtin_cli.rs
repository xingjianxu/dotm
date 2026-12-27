use std::collections::BTreeSet;
use std::io::{self, Write};

use clap::{Args, Subcommand, ValueEnum, builder::NonEmptyStringValueParser};
use console::measure_text_width;
use dotm::{build, resources};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::output::{Color, HeadingIcon, Output, Tone, clean, eprint_error, pad_right};
use crate::runtime::RuntimeContext;

const CATALOG_PATH: &str = "builtin/catalog.json";
const SCHEMA_VERSION: u8 = 1;

#[derive(Args)]
pub(super) struct BuiltinArgs {
    #[command(subcommand)]
    command: Option<BuiltinCommand>,
    #[command(flatten)]
    list: ListArgs,
}

#[derive(Subcommand)]
enum BuiltinCommand {
    /// 列出可用的内置 module 与 feature
    List(ListArgs),
    /// 查询内置单元的参数与调用示例
    Info(InfoArgs),
}

#[derive(Args)]
pub(super) struct ListArgs {
    /// 选择内置单元类型
    #[arg(long, value_enum, default_value = "all")]
    kind: ListKind,
    /// 按固有作用域筛选
    #[arg(long, value_enum)]
    scope: Option<Scope>,
    /// 按名称、摘要或软件包名筛选
    #[arg(long, value_name = "关键词", value_parser = NonEmptyStringValueParser::new())]
    filter: Option<String>,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(super) struct InfoArgs {
    /// 内置单元名称，可带 builtin/ 前缀
    #[arg(value_name = "名称", value_parser = NonEmptyStringValueParser::new())]
    name: String,
    /// 指定所查内置单元的类型
    #[arg(long, value_enum)]
    kind: Option<Kind>,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum ListKind {
    All,
    Module,
    Feature,
}

impl ListKind {
    fn includes(self, kind: Kind) -> bool {
        matches!(
            (self, kind),
            (Self::All, _) | (Self::Module, Kind::Module) | (Self::Feature, Kind::Feature)
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Module,
    Feature,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Feature => "feature",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
enum Scope {
    System,
    User,
}

impl Scope {
    fn label(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
        }
    }
}

#[derive(Deserialize)]
struct Catalog {
    schema_version: u8,
    units: Vec<Unit>,
}

#[derive(Deserialize, Serialize)]
struct Unit {
    #[serde(flatten)]
    summary: UnitSummary,
    params: Vec<Parameter>,
    ports: Vec<String>,
    #[serde(default)]
    outputs: Vec<String>,
    dependencies: Vec<Dependency>,
    example: String,
}

#[derive(Deserialize, Serialize)]
struct UnitSummary {
    name: String,
    kind: Kind,
    scope: Scope,
    summary: String,
    packages: String,
    package_source: String,
    targets: Vec<String>,
    doc_url: String,
}

#[derive(Deserialize, Serialize)]
struct Parameter {
    name: String,
    required: bool,
    default: Value,
    default_expr: Option<String>,
    values: Option<Vec<String>>,
    values_expr: Option<String>,
    merge: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    value_type: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Dependency {
    kind: Kind,
    name: String,
}

fn load() -> io::Result<Catalog> {
    let bytes = resources::read(CATALOG_PATH)?;
    let catalog: Catalog = serde_json::from_slice(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("内置目录 {CATALOG_PATH} 无效: {error}"),
        )
    })?;
    if catalog.schema_version != SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("内置目录版本 {} 不受支持", catalog.schema_version),
        ));
    }
    Ok(catalog)
}

pub(super) fn run(args: BuiltinArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let command = args.command.unwrap_or(BuiltinCommand::List(args.list));
    let (name, json) = match &command {
        BuiltinCommand::List(args) => ("builtin_list", args.json),
        BuiltinCommand::Info(args) => ("builtin_info", args.json),
    };
    let catalog = match load() {
        Ok(catalog) => catalog,
        Err(error) => {
            let code = if error.kind() == io::ErrorKind::PermissionDenied {
                3
            } else {
                1
            };
            return report_error(name, json, ctx.color, code, &error.to_string());
        }
    };
    match command {
        BuiltinCommand::List(args) => list(&catalog, args, ctx.color),
        BuiltinCommand::Info(args) => info(&catalog, args, ctx),
    }
}

fn list(catalog: &Catalog, args: ListArgs, color: Color) -> io::Result<u8> {
    let keyword = args.filter.as_deref().map(str::to_lowercase);
    let units: Vec<_> = catalog
        .units
        .iter()
        .map(|unit| &unit.summary)
        .filter(|unit| {
            args.kind.includes(unit.kind)
                && args.scope.is_none_or(|scope| unit.scope == scope)
                && keyword.as_ref().is_none_or(|keyword| {
                    [&unit.name, &unit.summary, &unit.packages]
                        .into_iter()
                        .any(|field| field.to_lowercase().contains(keyword))
                })
        })
        .collect();

    if args.json {
        write_json(&json!({
            "schema_version": SCHEMA_VERSION,
            "command": "builtin_list",
            "status": "ok",
            "exit_code": 0,
            "units": units,
            "errors": [],
        }))?;
    } else {
        let ui = Output::new(color, false);
        let mut stdout = io::stdout().lock();
        if units.is_empty() {
            writeln!(stdout, "未找到符合条件的内置单元")?;
        }
        for unit in units {
            writeln!(
                stdout,
                "{}  {} · {}  {}",
                ui.paint(Tone::Title, clean(&unit.name)),
                unit.kind.label(),
                unit.scope.label(),
                clean(&unit.summary),
            )?;
        }
    }
    Ok(0)
}

fn info(catalog: &Catalog, args: InfoArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let name = args.name.strip_prefix("builtin/").unwrap_or(&args.name);
    let mut matches = catalog.units.iter().filter(|unit| {
        unit.summary.name == name && args.kind.is_none_or(|kind| unit.summary.kind == kind)
    });
    let Some(unit) = matches.next() else {
        return report_error(
            "builtin_info",
            args.json,
            ctx.color,
            1,
            &format!("找不到内置单元 {:?}", args.name),
        );
    };
    if matches.next().is_some() {
        return report_error(
            "builtin_info",
            args.json,
            ctx.color,
            2,
            &format!(
                "内置单元 {:?} 同时存在于 module 和 feature 中，请指定 --kind module 或 --kind feature",
                name
            ),
        );
    }

    let kind = unit.summary.kind;
    let label = kind.label();
    let source_path = resources::root().join(format!("builtin/{label}s/{name}/{label}.rb"));
    let workspace_override = kind == Kind::Feature && overridden_feature(name, ctx);
    if args.json {
        #[derive(Serialize)]
        struct Info<'a> {
            #[serde(flatten)]
            unit: &'a Unit,
            source_path: &'a std::path::Path,
            workspace_override: bool,
        }
        write_json(&json!({
            "schema_version": SCHEMA_VERSION,
            "command": "builtin_info",
            "status": "ok",
            "exit_code": 0,
            "unit": Info { unit, source_path: &source_path, workspace_override },
            "errors": [],
        }))?;
    } else {
        let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
        let mut stdout = io::stdout().lock();
        write_info(&mut stdout, ui, unit)?;
        writeln!(stdout, "源码  {}", clean(&source_path.to_string_lossy()))?;
        writeln!(stdout, "文档  {}", clean(&unit.summary.doc_url))?;
        if workspace_override {
            writeln!(
                stdout,
                "{}",
                ui.paint(
                    Tone::Warn,
                    "当前工作区已覆盖此内置 feature；可用 builtin/ 前缀显式引用内置定义。"
                )
            )?;
        }
    }
    Ok(0)
}

fn overridden_feature(name: &str, ctx: &RuntimeContext) -> bool {
    ctx.user_settings()
        .and_then(|settings| ctx.workspace(&settings))
        .is_ok_and(|workspace| {
            workspace
                .is_some_and(|workspace| build::find_feature_entry(&workspace.root, name).is_ok())
        })
}

fn write_info(out: &mut impl Write, ui: Output, unit: &Unit) -> io::Result<()> {
    let summary = &unit.summary;
    writeln!(
        out,
        "{}  {} · {}",
        ui.heading(HeadingIcon::Resource, clean(&summary.name)),
        summary.kind.label(),
        summary.scope.label(),
    )?;
    writeln!(out, "{}", clean(&summary.summary))?;
    if summary.package_source != "none" {
        writeln!(
            out,
            "软件包  {} ({})",
            clean(&summary.packages),
            clean(&summary.package_source)
        )?;
    }
    if !summary.targets.is_empty() {
        writeln!(out, "受管目标")?;
        for target in &summary.targets {
            writeln!(out, "  {}", clean(target))?;
        }
    }

    writeln!(out, "\n{}", ui.paint(Tone::Title, "调用示例"))?;
    for line in unit.example.lines() {
        writeln!(out, "  {}", clean(line))?;
    }
    write_parameters(out, ui, &unit.params)?;
    if !unit.dependencies.is_empty() {
        writeln!(out, "\n{}", ui.paint(Tone::Title, "引用的内置单元"))?;
        for dependency in &unit.dependencies {
            writeln!(
                out,
                "  {}  {}",
                dependency.kind.label(),
                clean(&dependency.name)
            )?;
        }
    }
    if !unit.ports.is_empty() {
        writeln!(out, "\n统一端口  {}", clean(&unit.ports.join(", ")))?;
    }
    if !unit.outputs.is_empty() {
        writeln!(out, "\n模块输出  {}", clean(&unit.outputs.join(", ")))?;
    }
    writeln!(out)
}

fn write_parameters(out: &mut impl Write, ui: Output, parameters: &[Parameter]) -> io::Result<()> {
    if parameters.is_empty() {
        return Ok(());
    }

    writeln!(out)?;
    let headers = ["参数", "必填或默认值", "可选值", "合并策略"];
    let rows: Vec<_> = parameters
        .iter()
        .map(|parameter| {
            let default = match (parameter.required, &parameter.default_expr) {
                (true, _) => "必填".to_owned(),
                (false, Some(default)) => clean(default),
                (false, None) => "可选".to_owned(),
            };
            let values = parameter
                .values
                .as_ref()
                .map(|values| values.join(" / "))
                .or_else(|| parameter.values_expr.clone())
                .unwrap_or_default();
            let values = match &parameter.value_type {
                Some(kind) if values.is_empty() => format!(":{kind}"),
                Some(kind) => format!(":{kind} {values}"),
                None => values,
            };
            let merge = parameter.merge.as_deref().unwrap_or_default();
            [
                format!("{}:", clean(&parameter.name)),
                default,
                clean(&values),
                clean(merge),
            ]
        })
        .collect();
    let widths = rows
        .iter()
        .fold(headers.map(measure_text_width), |mut widths, row| {
            for (width, value) in widths.iter_mut().zip(row) {
                *width = (*width).max(measure_text_width(value));
            }
            widths
        });
    if widths.iter().sum::<usize>() + 8 <= ui.width {
        let header = headers
            .iter()
            .enumerate()
            .map(|(index, label)| {
                if index != 3 {
                    pad_right(label, widths[index])
                } else {
                    (*label).to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("  ");
        writeln!(out, "  {}", ui.paint(Tone::Title, header))?;
        for [name, default, values, merge] in rows {
            let first = ui.paint(Tone::Info, pad_right(&name, widths[0]));
            let default = pad_right(&default, widths[1]);
            let values = pad_right(&values, widths[2]);
            let fields = format!("{default}  {values}  {merge}");
            writeln!(out, "  {first}  {}", fields.trim_end())?;
        }
    } else {
        writeln!(out, "{}", ui.paint(Tone::Title, "参数"))?;
        for [name, default, values, merge] in rows {
            writeln!(out, "  {}  {default}", ui.paint(Tone::Info, name))?;
            if !values.is_empty() {
                writeln!(out, "    可选值 {values}")?;
            }
            if !merge.is_empty() {
                writeln!(out, "    合并策略 {merge}")?;
            }
        }
    }
    Ok(())
}

fn report_error(
    command: &str,
    json: bool,
    color: Color,
    code: u8,
    message: &str,
) -> io::Result<u8> {
    if json {
        let mut value = json!({
            "schema_version": SCHEMA_VERSION,
            "command": command,
            "status": "error",
            "exit_code": code,
            "errors": [message],
        });
        if command == "builtin_info" {
            value["unit"] = Value::Null;
        } else {
            value["units"] = json!([]);
        }
        write_json(&value)?;
    } else {
        eprint_error(color, message);
    }
    Ok(code)
}

fn write_json(value: &Value) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)?;
    writeln!(stdout)
}

pub(super) fn complete() -> io::Result<u8> {
    let Ok(catalog) = load() else { return Ok(0) };
    let names: BTreeSet<_> = catalog
        .units
        .iter()
        .filter_map(|unit| {
            let summary = &unit.summary;
            (!summary.name.chars().any(char::is_control)).then_some(summary.name.as_str())
        })
        .collect();
    let mut stdout = io::stdout().lock();
    for name in names {
        writeln!(stdout, "{name}")?;
    }
    Ok(0)
}
