use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use clap::builder::NonEmptyStringValueParser;
use dotm::build::{self, ruby_command};
use dotm::bundle::{DisksConfig, lock_workspace_reader};
use dotm::resources;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::cli::single_host;
use crate::runtime::RuntimeContext;

mod provision;
mod snapper;
pub(super) use provision::serve as serve_provision;

const RUBY_API: &[&str] = &[
    "src/disk_cli/declarations.rb",
    "src/disk_cli/layout.rb",
    "src/disk_cli/source.rb",
];
const EVALUATOR: &str = "src/disk_cli/evaluate.rb";
pub(super) const RUNTIME: &str = "src/disk_cli/runtime.sh";
pub(super) const REINSTALL: &str = "src/disk_cli/reinstall.sh";
pub(super) const SNAPPER: &str = "src/disk_cli/snapper.sh";

/// Capture the scripts used in this generation and recheck them before publishing.
#[derive(Default)]
pub(super) struct ScriptSources(BTreeMap<&'static str, String>);

impl ScriptSources {
    pub(super) fn read(&mut self, path: &'static str) -> io::Result<&str> {
        use std::collections::btree_map::Entry;

        Ok(match self.0.entry(path) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(resources::read_text(path)?),
        })
    }

    pub(super) fn check_current(&self) -> io::Result<()> {
        for (path, source) in &self.0 {
            if resources::read_text(path)? != *source {
                return Err(io::Error::other(format!(
                    "{} changed during script generation",
                    resources::root().join(path).display()
                )));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RubyResponse {
    Success(Box<EvaluatedLayout>),
    Error { diagnostic: String },
}

#[derive(Deserialize)]
pub(super) struct EvaluatedLayout {
    pub layout: Layout,
    pub disks: DisksConfig,
    pub install: Option<Value>,
    pub layout_source: Option<String>,
    pub read_files: BTreeMap<String, String>,
    #[serde(skip)]
    pub missing_paths: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Layout {
    pub devices: Vec<Device>,
    pub partitions: Vec<Partition>,
    pub mounts: Vec<Mount>,
    pub snapshots: Vec<Snapshot>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Device {
    pub name: String,
    pub device: String,
    pub table: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Partition {
    pub disk: usize,
    pub num: usize,
    pub name: String,
    pub size: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub fs: String,
    pub fslabel: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Mount {
    pub part: usize,
    pub path: String,
    pub subvol: String,
    pub options: String,
    pub store: u8,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub name: String,
    pub source: usize,
    pub store: usize,
    pub timeline: String,
    pub age: u32,
    pub hourly: u32,
    pub daily: u32,
    pub weekly: u32,
    pub monthly: u32,
    pub quarterly: u32,
    pub yearly: u32,
}

#[derive(Subcommand)]
pub(super) enum DiskCommand {
    /// 生成离线磁盘配置脚本
    Script {
        /// 选择逻辑主机名
        #[arg(short = 'H', long, value_name = "NAME", allow_hyphen_values = true, value_parser = single_host)]
        host: String,
        /// 指定输出路径（默认为 disk-<name>.sh）
        #[arg(short = 'o', long, value_name = "FILE", allow_hyphen_values = true)]
        output: Option<PathBuf>,
        /// 使用离线软件包目录
        #[arg(long, allow_hyphen_values = true, value_name = "DIR")]
        arch_packages: Option<PathBuf>,
    },
    /// 从已有 Arch 根目录准备 Snapper 所需的离线签名软件包集合
    PreparePackages {
        /// 从此 Arch 根目录读取软件包
        #[arg(long, allow_hyphen_values = true, value_name = "DIR")]
        arch_root: PathBuf,
        /// 指定输出目录
        #[arg(short = 'o', long, allow_hyphen_values = true, value_name = "DIR")]
        output: PathBuf,
    },
    /// 按主机声明在本机预览或重建一块整盘
    Provision {
        /// 要初始化的逻辑盘名
        #[arg(value_name = "DISK", value_parser = NonEmptyStringValueParser::new())]
        disk: String,
        /// 选择磁盘声明所属的逻辑主机（默认为本机），设备始终在本机解析
        #[arg(short = 'H', long, value_name = "HOST", allow_hyphen_values = true, value_parser = single_host)]
        host: Option<String>,
        /// 绑定选中的动态盘到本机整盘路径
        #[arg(long, value_name = "DISK=PATH", value_parser = NonEmptyStringValueParser::new())]
        device: Option<String>,
        /// 只读预览所选设备、分区和格式化布局
        #[arg(long)]
        dry_run: bool,
    },
}

pub(super) fn run(command: DiskCommand, ctx: &RuntimeContext) -> io::Result<u8> {
    let ui = crate::output::Output::new(ctx.color, false);
    match command {
        DiskCommand::Script {
            host,
            output,
            arch_packages,
        } => generate(&host, output.as_deref(), arch_packages.as_deref(), ctx),
        DiskCommand::PreparePackages { arch_root, output } => {
            snapper::prepare(&arch_root, &output)?;
            writeln!(
                io::stdout().lock(),
                "{} 已准备 Arch 软件包集合: {}",
                ui.paint(crate::output::Tone::Good, "✓"),
                crate::output::clean(&output.to_string_lossy()),
            )?;
            Ok(0)
        }
        DiskCommand::Provision {
            disk,
            host,
            device,
            dry_run,
        } => provision::run(host, disk, device, dry_run, ctx),
    }
}

fn generate(
    host: &str,
    output: Option<&Path>,
    packages: Option<&Path>,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
    let ui = crate::output::Output::new(ctx.color, false);
    if host.chars().any(char::is_control) {
        crate::output::eprint_error(ctx.color, "主机名不能包含控制字符");
        return Ok(2);
    }
    let (workspace, _) = match crate::prepare_build(false, ctx) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error), ctx.color),
    };
    let _reader = lock_workspace_reader(&workspace)?;
    let mut scripts = ScriptSources::default();
    let layout = match evaluate_layout(&workspace, host, None, &mut scripts) {
        Ok(evaluation) => evaluation.layout,
        Err(DiskError::Configuration { message, exit_code }) => {
            crate::output::eprint_error(ctx.color, message);
            return Ok(exit_code);
        }
        Err(DiskError::Io(error)) => return Err(error),
    };

    let payload = match (layout.snapshots.is_empty(), packages) {
        (true, _) => String::new(),
        (false, Some(path)) => snapper::render(path, scripts.read(SNAPPER)?)?,
        (false, None) => {
            crate::output::eprint_error(
                ctx.color,
                format!(
                    "主机 {host:?} 启用了 Snapper；请通过 --arch-packages 提供已准备的软件包集合"
                ),
            );
            return Ok(2);
        }
    };

    let mut script = String::from("#!/usr/bin/env bash\nset -Eeuo pipefail\n");
    script.push_str(&script_data(host, &layout));
    script.push_str(scripts.read(RUNTIME)?);
    script.push('\n');
    script.push_str(scripts.read(REINSTALL)?);
    script.push('\n');
    script.push_str(&payload);
    script.push_str("\ndisk_main \"$@\"\n");
    let default_output = format!("disk-{host}.sh");
    let output = output.unwrap_or_else(|| Path::new(&default_output));
    publish(output, script.as_bytes(), &scripts)?;

    let mut stdout = io::stdout().lock();
    writeln!(
        stdout,
        "{} 已生成 {}",
        ui.paint(crate::output::Tone::Good, "✓"),
        crate::output::clean(&output.to_string_lossy()),
    )?;
    writeln!(
        stdout,
        "  {}  {:x}",
        ui.paint(crate::output::Tone::Muted, "SHA-256  "),
        Sha256::digest(script.as_bytes()),
    )?;
    writeln!(
        stdout,
        "  {}  {}",
        ui.paint(crate::output::Tone::Muted, "格式化工具"),
        layout.formatters().join(", "),
    )?;
    writeln!(
        stdout,
        "  {}  bash -- {} requirements",
        ui.paint(crate::output::Tone::Muted, "完整依赖  "),
        shell_display(output.as_os_str()),
    )?;
    Ok(0)
}

pub(super) enum DiskError {
    Configuration { message: String, exit_code: u8 },
    Io(io::Error),
}

impl From<io::Error> for DiskError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(super) fn evaluate_layout(
    workspace: &Path,
    host: &str,
    install_dsl: Option<&'static str>,
    scripts: &mut ScriptSources,
) -> Result<EvaluatedLayout, DiskError> {
    let entry =
        build::find_host_entry(workspace, host).map_err(|error| DiskError::Configuration {
            message: error.to_string(),
            exit_code: error.exit_code(),
        })?;
    let independent = format!("hosts/{host}/disks.rb");
    let independent_present = match fs::symlink_metadata(workspace.join(&independent)) {
        Ok(_) => true,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            false
        }
        Err(error) => {
            return Err(
                io::Error::new(error.kind(), format!("无法检查 {independent}: {error}")).into(),
            );
        }
    };

    let mut ruby = ruby_command(workspace);
    // The first fragment declares the script encoding. Set the same
    // encoding for argv, filesystem paths and IO even under the C locale.
    ruby.arg("--encoding=UTF-8:UTF-8");
    for path in RUBY_API {
        ruby.args(["-e", scripts.read(path)?]);
    }
    if let Some(path) = install_dsl {
        ruby.args(["-e", scripts.read(path)?]);
    }
    ruby.args([
        "-e",
        scripts.read(EVALUATOR)?,
        "--",
        host,
        &entry.path,
        if independent_present {
            &independent
        } else {
            ""
        },
    ]);
    if install_dsl.is_some() {
        ruby.arg("install");
    }
    let result = ruby.output().map_err(|error| {
        io::Error::new(error.kind(), format!("无法启动系统 Ruby 3.2+: {error}"))
    })?;
    io::stderr().lock().write_all(&result.stderr)?;
    match serde_json::from_slice(&result.stdout) {
        Ok(RubyResponse::Success(mut evaluation)) if result.status.success() => {
            if !independent_present {
                evaluation.missing_paths.push(independent);
            }
            Ok(*evaluation)
        }
        Ok(RubyResponse::Error { diagnostic }) => Err(DiskError::Configuration {
            message: format!("主机 {host:?}：{diagnostic}"),
            exit_code: 2,
        }),
        _ => Err(io::Error::other(format!("磁盘声明求值器执行失败（{}）", result.status)).into()),
    }
}

pub(super) fn script_data(host: &str, layout: &Layout) -> String {
    let mut script = String::from("readonly HOST=");
    shell_quote(&mut script, host);
    script.push('\n');
    layout.emit_data(&mut script);
    script
}

fn publish(output: &Path, bytes: &[u8], scripts: &ScriptSources) -> io::Result<()> {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged = NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    scripts.check_current()?;
    staged.persist_noclobber(output).map_err(|error| {
        io::Error::new(
            error.error.kind(),
            format!("无法发布 {output:?}: {}", error.error),
        )
    })?;
    Ok(())
}

impl Layout {
    fn formatters(&self) -> Vec<String> {
        self.partitions
            .iter()
            .map(|row| match row.fs.as_str() {
                "vfat" => "mkfs.fat".to_owned(),
                "swap" => "mkswap".to_owned(),
                filesystem => format!("mkfs.{filesystem}"),
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn emit_data(&self, script: &mut String) {
        columns(
            script,
            ["D_NAME", "D_DEVICE", "D_TABLE"],
            self.devices
                .iter()
                .map(|row| [row.name.clone(), row.device.clone(), row.table.clone()]),
        );
        columns(
            script,
            [
                "P_DISK",
                "P_NUM",
                "P_NAME",
                "P_SIZE",
                "P_TYPE",
                "P_LABEL",
                "P_FS",
                "P_FSLABEL",
            ],
            self.partitions.iter().map(|row| {
                [
                    row.disk.to_string(),
                    row.num.to_string(),
                    row.name.clone(),
                    row.size.clone(),
                    row.kind.clone(),
                    row.label.clone(),
                    row.fs.clone(),
                    row.fslabel.clone(),
                ]
            }),
        );
        columns(
            script,
            ["M_PART", "M_PATH", "M_SUBVOL", "M_OPTS", "M_STORE"],
            self.mounts.iter().map(|row| {
                [
                    row.part.to_string(),
                    row.path.clone(),
                    row.subvol.clone(),
                    row.options.clone(),
                    row.store.to_string(),
                ]
            }),
        );
        columns(
            script,
            [
                "S_NAME",
                "S_SOURCE",
                "S_STORE",
                "S_TIMELINE",
                "S_AGE",
                "S_HOURLY",
                "S_DAILY",
                "S_WEEKLY",
                "S_MONTHLY",
                "S_QUARTERLY",
                "S_YEARLY",
            ],
            self.snapshots.iter().map(|row| {
                [
                    row.name.clone(),
                    row.source.to_string(),
                    row.store.to_string(),
                    row.timeline.clone(),
                    row.age.to_string(),
                    row.hourly.to_string(),
                    row.daily.to_string(),
                    row.weekly.to_string(),
                    row.monthly.to_string(),
                    row.quarterly.to_string(),
                    row.yearly.to_string(),
                ]
            }),
        );
    }
}

fn columns<const N: usize>(
    script: &mut String,
    names: [&str; N],
    rows: impl Iterator<Item = [String; N]>,
) {
    let mut values: [String; N] = std::array::from_fn(|_| String::new());
    for row in rows {
        for (column, value) in values.iter_mut().zip(row) {
            column.push(' ');
            shell_quote(column, &value);
        }
    }
    for (name, entries) in names.iter().zip(values) {
        writeln!(script, "declare -gra {name}=({entries})")
            .expect("writing to a String cannot fail");
    }
}

fn shell_quote(output: &mut String, value: &str) {
    output.push('\'');
    output.push_str(&value.replace('\'', "'\\''"));
    output.push('\'');
}

pub(super) fn shell_display(value: &OsStr) -> String {
    let mut output = String::new();
    shell_quote(&mut output, &value.to_string_lossy());
    output
}
