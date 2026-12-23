use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::builder::{NonEmptyStringValueParser, PathBufValueParser, TypedValueParser};
use clap::error::{ContextKind, ErrorKind};
use clap::parser::ValueSource;
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use dotm::target::inspect::InspectMode;

use crate::output::{self, Color, IconMode, Output, Tone};
use crate::{
    builtin_cli, check_cli, completion_cli, disk_cli, doctor_cli, import_cli, init_cli,
    install_cli, key_cli, plan_cli, ports_cli, repo_cli, secret_cli, status_cli, sync_cli,
};

#[derive(Parser)]
#[command(
    name = "dotm",
    bin_name = "dotm",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("DOTM_GIT_COMMIT"), ")"),
    about = "构建并部署 dotm 配置包",
    disable_help_subcommand = true,
    infer_subcommands = true,
    infer_long_args = true
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// 在本地离线构建配置包
    Build(HostReportArgs),
    /// 查看内置 module 与 feature
    #[command(subcommand)]
    Builtin(builtin_cli::BuiltinCommand),
    /// 离线检查配置工作区
    Check(check_cli::CheckArgs),
    /// 列出或查询当前工作区端口
    Ports(ports_cli::PortsArgs),
    /// 初始化本机磁盘、生成磁盘脚本或准备 Arch 软件包
    #[command(subcommand)]
    Disk(disk_cli::DiskCommand),
    /// 生成 Arch 安装器或构建、写入裸盘镜像
    #[command(subcommand)]
    Installer(install_cli::InstallerCommand),
    /// 查看或修改本地 dotm 设置
    Config {
        #[command(subcommand)]
        command: Option<ConfigCommand>,
    },
    /// 预览目标机上的变更
    Plan(plan_cli::PlanArgs),
    /// 在目标机上应用变更
    Apply(plan_cli::PlanArgs),
    /// 查看目标机部署状态与历史
    Status(status_cli::StatusArgs),
    /// 检查发起端配置与目标机运行环境
    Doctor(doctor_cli::DoctorArgs),
    #[command(name = "__inspect", hide = true, disable_help_flag = true)]
    Inspect {
        #[arg(long, value_enum)]
        mode: InspectMode,
    },
    /// 对比受管文件与工作区及上次成功部署的差异
    Diff(sync_cli::TargetArgs),
    /// 将目标机受管文件修改同步回工作区
    Pull(sync_cli::PullArgs),
    /// 管理配置仓库的 Git 同步
    #[command(subcommand)]
    Repo(repo_cli::RepoCommand),
    #[command(name = "__sync-read", hide = true, disable_help_flag = true)]
    SyncRead {
        #[arg(long)]
        host_probe: bool,
    },
    /// 克隆配置仓库到指定位置（默认 /etc/dotm）并完成初始化
    Init(init_cli::InitArgs),
    /// 将本地路径导入当前工作区
    Import(import_cli::ImportArgs),
    /// 管理工作区 age 密钥
    #[command(subcommand)]
    Key(key_cli::KeyCommand),
    /// 解密单个 age 文件
    Decrypt(key_cli::DecryptArgs),
    /// 在已部署环境中运行命令
    #[command(subcommand)]
    Env(EnvCommand),
    /// 管理工作区敏感配置项
    #[command(subcommand)]
    Secret(secret_cli::SecretCommand),
    #[command(name = "__complete", hide = true, disable_help_flag = true)]
    Complete {
        #[arg(value_enum)]
        kind: completion_cli::Kind,
    },
    #[command(name = "__initialize-state", hide = true, disable_help_flag = true)]
    InitializeState,
    #[command(name = "__daemon", hide = true, disable_help_flag = true)]
    Daemon,
    #[command(name = "__build-image", hide = true, disable_help_flag = true)]
    BuildImage {
        #[arg(long)]
        output: PathBuf,
    },
    #[command(name = "__disk-provision", hide = true, disable_help_flag = true)]
    DiskProvision,
    #[command(name = "__reload-daemon", hide = true, disable_help_flag = true)]
    ReloadDaemon,
    #[command(name = "__install-apply", hide = true, disable_help_flag = true)]
    InstallApply {
        #[arg(long, value_parser = ["-"])]
        bundle: String,
        #[arg(long, required = true)]
        json: bool,
    },
    #[command(name = "__action-env-exec", hide = true, disable_help_flag = true)]
    ActionEnvExec(ExecArgs),
}

#[derive(Args)]
pub(super) struct HostListArgs {
    /// 选择逻辑主机名，可重复指定多个主机
    #[arg(long = "host", value_name = "NAME", allow_hyphen_values = true, value_parser = NonEmptyStringValueParser::new())]
    pub hosts: Vec<String>,
    /// 输出机器可读的 JSON
    #[arg(long)]
    pub json: bool,
    /// 设置终端输出颜色
    #[arg(long, value_enum, default_value = "auto")]
    pub color: Color,
}

#[derive(Args)]
pub(super) struct HostReportArgs {
    #[command(flatten)]
    pub list: HostListArgs,
    /// 设置文本报告的标题图标
    #[arg(long, value_enum, default_value = "auto")]
    pub icons: IconMode,
}

#[derive(Subcommand)]
pub(super) enum ConfigCommand {
    /// 设置本地配置项
    #[command(override_usage = "dotm config set <KEY> <VALUE>")]
    Set {
        #[arg(required = true, num_args = 2, allow_hyphen_values = true, value_names = ["KEY", "VALUE"])]
        setting: Vec<String>,
    },
    /// 清除本地配置项
    Unset {
        #[arg(allow_hyphen_values = true)]
        key: String,
    },
}

#[derive(Subcommand)]
pub(super) enum EnvCommand {
    /// 在已部署的系统和用户环境变量下运行指定程序
    #[command(override_usage = "dotm env exec -- <PROGRAM> [ARGS]...")]
    Exec(ExecArgs),
}

#[derive(Args)]
pub(super) struct ExecArgs {
    /// 要运行的程序及其参数
    #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND")]
    argv: Vec<OsString>,
}

impl ExecArgs {
    pub fn run(self, action: bool) -> io::Result<u8> {
        let [program, args @ ..] = self.argv.as_slice() else {
            unreachable!("clap requires a program");
        };
        if program.is_empty() {
            writeln!(
                io::stderr().lock(),
                "用法: dotm env exec -- <program> [arguments...]"
            )?;
            return Ok(2);
        }
        Err(dotm::target::environment::exec(program, args, action))
    }
}

pub(super) fn localized_command() -> clap::Command {
    fn style(command: clap::Command) -> clap::Command {
        let mut command = command
            .help_template("{about-with-newline}\n用法: {usage}\n\n{all-args}{after-help}")
            .subcommand_help_heading("命令")
            .mut_args(|arg| {
                let heading = if arg.is_positional() {
                    "参数"
                } else {
                    "选项"
                };
                let arg = arg.help_heading(heading);
                match arg.get_id().as_str() {
                    "help" => arg.help("显示帮助"),
                    "version" => arg.help("显示版本与 Git 提交 ID"),
                    _ => arg,
                }
            })
            .mut_subcommands(style);
        command.build();
        command
    }
    let mut command = Cli::command();
    command.build();
    style(command)
}

impl Cli {
    pub fn parse_arguments(arguments: &[OsString]) -> Result<Self, clap::Error> {
        let mut matches = localized_command().try_get_matches_from_mut(arguments)?;
        Self::from_arg_matches_mut(&mut matches)
    }
}

pub(super) fn report_error(arguments: &[OsString], error: clap::Error) -> io::Result<u8> {
    if matches!(
        error.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    ) {
        error.print()?;
        return Ok(0);
    }
    let code = error.exit_code() as u8;
    if code == 2 {
        // Clap's first error need not identify the chosen command. Recover the
        // command path for diagnostics without requiring its operands.
        let mut root = Cli::command().ignore_errors(true);
        if let Ok(matches) = root.try_get_matches_from_mut(arguments.iter().take(3))
            && let Some((name, matches)) = matches.subcommand()
        {
            match name {
                "build" | "secret" => {
                    let command = root.find_subcommand_mut(name).expect("matched subcommand");
                    // The original error can contain plaintext supplied by a secret caller.
                    let usage = match matches.subcommand_name() {
                        Some(name) => command
                            .find_subcommand_mut(name)
                            .expect("matched subcommand")
                            .render_usage(),
                        None => command.render_usage(),
                    };
                    let usage = usage.to_string();
                    let usage = usage.strip_prefix("Usage: ").unwrap_or(&usage);
                    writeln!(io::stderr().lock(), "用法: {usage}")?;
                    return Ok(2);
                }
                "ports" => return ports_cli::usage_error(),
                "plan" | "apply" => {
                    let command = root.find_subcommand_mut(name).expect("matched subcommand");
                    // A JSON request can follow the token that caused strict parsing to stop.
                    let json = arguments[2..]
                        .iter()
                        .take_while(|token| *token != "--")
                        .any(|token| {
                            command
                                .try_get_matches_from_mut([&arguments[0], token])
                                .is_ok_and(|matches| {
                                    matches.value_source("json") == Some(ValueSource::CommandLine)
                                })
                        });
                    return plan_cli::usage_error(name == "apply", json);
                }
                "__install-apply" => return plan_cli::install_usage_error(),
                "__sync-read" | "__complete" => return Ok(2),
                _ => {}
            }
        }
    }
    let mut stderr = io::stderr().lock();
    output::write_error(&mut stderr, Color::Auto, format_clap_error(&error))?;
    if let Some(usage) = error.get(ContextKind::Usage) {
        let ui = Output::stderr(Color::Auto);
        let usage = usage.to_string();
        let usage = usage.strip_prefix("Usage: ").unwrap_or(&usage);
        writeln!(
            stderr,
            "{}",
            ui.paint(Tone::Muted, format!("用法: {usage}"))
        )?;
    }
    Ok(code)
}

fn format_clap_error(error: &clap::Error) -> String {
    match error.kind() {
        ErrorKind::InvalidSubcommand => {
            let sub = error
                .get(ContextKind::InvalidSubcommand)
                .map(ToString::to_string)
                .unwrap_or_default();
            let mut message = format!("未知命令 {sub:?}");
            if let Some(suggestion) = error.get(ContextKind::SuggestedSubcommand) {
                message.push_str(&format!("（是不是要输入 {suggestion}？）"));
            }
            message
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand | ErrorKind::MissingSubcommand => {
            "缺少子命令".to_owned()
        }
        ErrorKind::MissingRequiredArgument => {
            let args = error
                .get(ContextKind::InvalidArg)
                .map(ToString::to_string)
                .unwrap_or_default();
            if args.is_empty() {
                "缺少必要参数".to_owned()
            } else {
                format!("缺少必要参数: {args}")
            }
        }
        ErrorKind::UnknownArgument => {
            if let Some(arg) = error.get(ContextKind::InvalidArg) {
                format!("未知参数或选项 {arg}")
            } else {
                first_clap_line(error)
            }
        }
        ErrorKind::ArgumentConflict => {
            if let (Some(arg), Some(prior)) = (
                error.get(ContextKind::InvalidArg),
                error.get(ContextKind::PriorArg),
            ) {
                format!("参数 {arg} 不能与 {prior} 同时使用")
            } else {
                first_clap_line(error)
            }
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            match (
                error.get(ContextKind::InvalidArg),
                error.get(ContextKind::InvalidValue),
            ) {
                (Some(arg), Some(val)) => format!("参数 {arg} 取值 {val:?} 无效"),
                _ => first_clap_line(error),
            }
        }
        _ => first_clap_line(error),
    }
}

fn first_clap_line(error: &clap::Error) -> String {
    let rendered = error.render().to_string();
    let line = rendered.lines().next().unwrap_or(&rendered);
    line.strip_prefix("error: ").unwrap_or(line).to_owned()
}

pub(super) fn path_without_dash() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.as_os_str().as_encoded_bytes().starts_with(b"-") {
            Err("路径不能以 '-' 开头；相对路径请加上 './'")
        } else {
            Ok(path)
        }
    })
}

pub(super) fn nonempty_without_dash(value: &str) -> Result<String, &'static str> {
    if value.is_empty() || value.starts_with('-') {
        Err("参数值不能为空且不能以 '-' 开头")
    } else {
        Ok(value.to_owned())
    }
}
