use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::builder::{NonEmptyStringValueParser, PathBufValueParser, TypedValueParser};
use clap::error::{ContextKind, ErrorKind};
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::output::{self, Color, Output, Tone};
use crate::{
    completion_cli, disk_cli, import_cli, install_cli, key_cli, plan_cli, ports_cli, secret_cli,
    sync_cli,
};

#[derive(Parser)]
#[command(
    name = "dotm",
    bin_name = "dotm",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("DOTM_GIT_COMMIT"), ")"),
    about = "构建并部署 dotm 配置包",
    disable_help_subcommand = true
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// 在本地离线构建配置包
    Build(HostListArgs),
    /// 列出或查询当前工作区端口
    Ports(ports_cli::PortsArgs),
    /// 初始化本机磁盘、生成磁盘脚本或准备 Arch 软件包
    #[command(subcommand)]
    Disk(disk_cli::DiskCommand),
    /// 生成 Arch LiveCD 安装器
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
    /// 对比受管文件与工作区及上次成功部署的差异
    Diff(sync_cli::TargetArgs),
    /// 将目标机受管文件修改同步回工作区
    Pull(sync_cli::PullArgs),
    #[command(name = "__sync-read", hide = true, disable_help_flag = true)]
    SyncRead {
        #[arg(long)]
        host_probe: bool,
    },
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
    #[command(name = "__import-read", hide = true, disable_help_flag = true)]
    ImportRead,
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

fn localized_command() -> clap::Command {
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
        let mut command = localized_command();
        let tokens = arguments.get(1..).unwrap_or_default();
        check_spelling(&command, tokens)?;
        let mut matches = match command.try_get_matches_from_mut(arguments) {
            Ok(matches) => matches,
            // Clap can report help or version before checking later arguments.
            Err(error)
                if error.kind() == ErrorKind::DisplayHelp && !standalone_help(&command, tokens) =>
            {
                return Err(command.error(
                    ErrorKind::UnknownArgument,
                    "请仅在命令路径末尾单独传入 --help 或 -h 查看帮助",
                ));
            }
            Err(error)
                if error.kind() == ErrorKind::DisplayVersion
                    && !matches!(tokens, [flag] if flag == "--version" || flag == "-V") =>
            {
                return Err(command.error(
                    ErrorKind::UnknownArgument,
                    "请仅单独传入 --version 或 -V 查看版本",
                ));
            }
            Err(error) => return Err(error),
        };
        Self::from_arg_matches_mut(&mut matches)
    }
}

fn standalone_help(root: &clap::Command, tokens: &[OsString]) -> bool {
    let Some((flag, path)) = tokens.split_last() else {
        return false;
    };
    (flag == "--help" || flag == "-h")
        && path
            .iter()
            .try_fold(root, |command, name| {
                command
                    .find_subcommand(name.to_str()?)
                    .filter(|command| !command.is_hide_set())
            })
            .is_some()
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
        let command = arguments.get(1).and_then(|arg| arg.to_str());
        match command {
            Some(name @ ("build" | "secret")) => {
                let mut root = localized_command();
                let command = root.find_subcommand_mut(name).expect("public subcommand");
                // Secret arguments can contain plaintext accidentally supplied by a caller.
                let usage = match arguments
                    .get(2)
                    .and_then(|arg| arg.to_str())
                    .and_then(|arg| command.find_subcommand_mut(arg))
                {
                    Some(subcommand) => subcommand.render_usage(),
                    None => command.render_usage(),
                };
                let usage = usage.to_string();
                let usage = usage.strip_prefix("Usage: ").unwrap_or(&usage);
                writeln!(io::stderr().lock(), "用法: {usage}")?;
                return Ok(2);
            }
            Some("ports") => return ports_cli::usage_error(),
            Some("plan" | "apply") => {
                let json = arguments[2..].iter().any(|arg| arg == "--json");
                return plan_cli::usage_error(command == Some("apply"), json);
            }
            Some("__install-apply") => return plan_cli::install_usage_error(),
            Some("__import-read" | "__sync-read" | "__complete") => return Ok(2),
            _ => {}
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

// Clap accepts attached option values and ignores a trailing `--`. Retain dotm's
// spelling rules using the same command metadata that parses the arguments.
fn check_spelling(root: &clap::Command, arguments: &[OsString]) -> Result<(), clap::Error> {
    if let [name, options @ ..] = arguments
        && name == "__install-apply"
        && !matches!(options, [bundle, stdin, json] if bundle == "--bundle" && stdin == "-" && json == "--json")
    {
        return Err(clap::Error::raw(ErrorKind::InvalidValue, "无效的安装参数"));
    }

    let mut command = root;
    let mut rest = arguments.iter();
    while let Some(token) = rest.next() {
        let bin = command.get_bin_name();
        let takes_path_operands = matches!(
            bin,
            Some(
                "dotm import"
                    | "dotm decrypt"
                    | "dotm secret set"
                    | "dotm secret edit"
                    | "dotm secret remove"
            )
        );
        if token == "--" {
            if takes_path_operands || command.get_positionals().any(|arg| arg.is_last_set()) {
                break;
            }
            return Err(command
                .clone()
                .error(ErrorKind::UnknownArgument, "此处不允许传入 '--'"));
        }

        if token == "-" && takes_path_operands || token.is_empty() && bin == Some("dotm import") {
            return Err(command.clone().error(
                ErrorKind::InvalidValue,
                format!("无效的路径或名称 {token:?}"),
            ));
        }

        let bytes = token.as_encoded_bytes();
        let option = if let Some(long) = bytes.strip_prefix(b"--") {
            let equals = long.iter().position(|&byte| byte == b'=');
            let name = &long[..equals.unwrap_or(long.len())];
            command
                .get_arguments()
                .find(|arg| arg.get_long().is_some_and(|long| long.as_bytes() == name))
                .map(|arg| (arg, equals.is_some()))
        } else if let [b'-', flag, attached @ ..] = bytes {
            command
                .get_arguments()
                .find(|arg| arg.get_short() == Some(char::from(*flag)))
                .map(|arg| (arg, !attached.is_empty()))
        } else {
            None
        };
        if let Some((arg, attached)) = option {
            if attached {
                return Err(command.clone().error(
                    ErrorKind::UnknownArgument,
                    format!("请将 {token:?} 的选项值作为独立参数传入"),
                ));
            }
            if arg.get_action().takes_values()
                && rest.as_slice().first().is_some_and(|value| {
                    arg.is_allow_hyphen_values_set()
                        || value == "-"
                        || !value.as_encoded_bytes().starts_with(b"-")
                })
            {
                rest.next();
            }
        } else if let Some(subcommand) = token
            .to_str()
            .and_then(|name| command.find_subcommand(name))
        {
            command = subcommand;
        } else if bin == Some("dotm config set") {
            // Once the key is present, the next token is its literal value.
            break;
        }
    }
    Ok(())
}
