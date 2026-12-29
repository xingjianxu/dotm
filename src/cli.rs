use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::builder::{NonEmptyStringValueParser, PathBufValueParser, TypedValueParser};
use clap::error::{ContextKind, ErrorKind};
use clap::parser::ValueSource;
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use dotm::target::inspect::InspectMode;

use crate::output::{self, Color, IconMode, Output, Tone};
use crate::{
    builtin_cli, check_cli, completion_cli, disk_cli, doctor_cli, env_cli, import_cli, init_cli,
    install_cli, networks_cli, plan_cli, ports_cli, repo_cli, secret_cli, status_cli, sync_cli,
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
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Command,
    #[arg(skip)]
    pub json_command: Option<String>,
}

#[derive(Args, Default)]
pub(super) struct GlobalArgs {
    /// 指定配置工作区目录
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// 设置终端输出颜色
    #[arg(long, global = true, value_enum)]
    pub color: Option<Color>,
    /// 设置文本报告的标题图标
    #[arg(long, global = true, value_enum)]
    pub icons: Option<IconMode>,
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// 在本地离线构建配置包
    Build(HostReportArgs),
    /// 查看内置 module 与 feature
    Builtin(builtin_cli::BuiltinArgs),
    /// 离线检查配置工作区
    Check(check_cli::CheckArgs),
    /// 列出或查询当前工作区网络拓扑与派生属性
    Networks(networks_cli::NetworksArgs),
    /// 列出或查询当前工作区端口
    Ports(ports_cli::PortsArgs),
    /// 初始化本机磁盘、生成磁盘脚本或准备 Arch 软件包
    #[command(subcommand)]
    Disk(disk_cli::DiskCommand),
    /// 生成 Arch 安装器或构建、写入裸盘镜像
    #[command(subcommand)]
    Installer(install_cli::InstallerCommand),
    /// 从 GitHub 下载并安装最新的 dotm Arch 包
    Update,
    /// 查看或修改本地 dotm 设置
    Config(ConfigArgs),
    /// 预览目标机上的变更
    Plan(plan_cli::PlanArgs),
    /// 在目标机上应用变更
    Apply(plan_cli::ApplyArgs),
    #[command(name = "__target", hide = true, disable_help_flag = true)]
    Target(plan_cli::TargetArgs),
    /// 查看目标机部署状态与历史
    Status(status_cli::StatusArgs),
    /// 检查发起端配置与目标机运行环境
    Doctor(doctor_cli::DoctorArgs),
    #[command(name = "__inspect", hide = true, disable_help_flag = true)]
    Inspect {
        #[arg(long, value_enum)]
        mode: InspectMode,
    },
    /// 比较或回收目标机受管文件的实机修改
    Sync(sync_cli::SyncArgs),
    /// 管理配置仓库的 Git 同步
    Repo(repo_cli::RepoArgs),
    #[command(name = "__sync-read", hide = true, disable_help_flag = true)]
    SyncRead {
        #[arg(long)]
        host_probe: bool,
    },
    /// 创建本地工作区或克隆配置仓库并初始化本机
    Init(init_cli::InitArgs),
    /// 将本地路径导入当前工作区
    Import(import_cli::ImportArgs),
    /// 加解密敏感项与管理工作区密钥
    #[command(subcommand)]
    Secret(secret_cli::SecretCommand),
    /// 查看已部署环境变量或在该环境中运行程序
    Env(env_cli::EnvArgs),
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
    #[command(
        name = "__initialize-disk-directories",
        hide = true,
        disable_help_flag = true
    )]
    InitializeDiskDirectories,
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
pub(super) struct HostSelectorArgs {
    /// 选择主机，可重复指定或用逗号分隔
    #[arg(short = 'H', long = "host", value_name = "NAME", value_delimiter = ',', allow_hyphen_values = true, value_parser = NonEmptyStringValueParser::new())]
    pub hosts: Vec<String>,
    /// 选择工作区的全部逻辑主机
    #[arg(long, conflicts_with = "hosts")]
    pub all: bool,
}

impl HostSelectorArgs {
    pub fn explicit_hosts(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.hosts
            .iter()
            .filter(|host| seen.insert(host.as_str()))
            .cloned()
            .collect()
    }

    pub fn selected(&self, root: &Path) -> Result<Vec<String>, dotm::config::Error> {
        use dotm::config::Error;
        if !self.all {
            return Ok(self.explicit_hosts());
        }
        let discovered = dotm::build::discover_hosts(root).map_err(Error::Io)?;
        let mut hosts = discovered.hosts;
        hosts.extend(discovered.conflicts.into_iter().map(|entry| entry.host));
        hosts.extend(discovered.invalid.into_iter().map(|entry| entry.host));
        if hosts.is_empty() {
            return Err(Error::Invalid("工作区没有可选的逻辑主机".to_owned()));
        }
        hosts.sort();
        hosts.dedup();
        Ok(hosts)
    }
}

#[derive(Args)]
pub(super) struct SingleHostArgs {
    /// 选择单台主机
    #[arg(short = 'H', long, value_name = "NAME", allow_hyphen_values = true, value_parser = single_host)]
    pub host: Option<String>,
}

pub(super) fn single_host(value: &str) -> Result<String, &'static str> {
    if value.is_empty() || value.contains(',') {
        return Err("请选择一个非空主机名");
    }
    Ok(value.to_owned())
}

#[derive(Args)]
pub(super) struct HostReportArgs {
    #[command(flatten)]
    pub selector: HostSelectorArgs,
    /// 输出机器可读的 JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Args)]
pub(super) struct ConfigArgs {
    #[command(subcommand)]
    pub command: Option<ConfigCommand>,
    /// 输出机器可读的 JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Subcommand)]
pub(super) enum ConfigCommand {
    /// 读取单个生效设置项
    Get {
        key: String,
        /// 输出机器可读的 JSON
        #[arg(long)]
        json: bool,
    },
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

#[derive(Args)]
pub(super) struct ExecArgs {
    /// 要运行的程序及其参数
    #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND")]
    pub argv: Vec<OsString>,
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
        let remote_host = match command.get_name() {
            "plan" | "apply" | "status" | "doctor" => Some("hosts"),
            "sync" | "diff" | "pull" => Some("host"),
            _ => None,
        };
        let mut command = command
            .help_template("{about-with-newline}\n用法: {usage}\n\n{all-args}{after-help}")
            .subcommand_help_heading("命令")
            .mut_args(|arg| {
                // Offline logical names may look like options. Check SSH names
                // before any host in a remote batch can be contacted.
                let arg = if remote_host.is_some_and(|id| arg.get_id() == id) {
                    arg.allow_hyphen_values(false).value_parser(ssh_host)
                } else {
                    arg
                };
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
    let command = style(command);
    let groups = grouped_help(&command);
    command.help_template(format!(
        "{{about-with-newline}}\n用法: {{usage}}\n\n{groups}全局选项\n{{options}}{{after-help}}"
    ))
}

fn grouped_help(command: &clap::Command) -> String {
    let sections: &[(&str, &[&str])] = &[
        (
            "日常部署与巡检",
            &["plan", "apply", "status", "doctor", "check", "build"],
        ),
        ("实机采集与双向同步", &["import", "sync"]),
        (
            "工作区、设置与查询",
            &[
                "init", "repo", "config", "ports", "networks", "builtin", "env",
            ],
        ),
        ("敏感配置与密钥", &["secret"]),
        ("磁盘与装机", &["disk", "installer"]),
        ("软件包更新", &["update"]),
    ];
    let mut help = String::new();
    for (title, names) in sections {
        writeln!(help, "【{title}】").expect("writing to a String");
        for name in *names {
            let child = command
                .find_subcommand(name)
                .expect("listed public command");
            let about = child.get_about().expect("public command description");
            writeln!(help, "  {name:<11} {about}").expect("writing to a String");
        }
        help.push('\n');
    }
    help
}

#[test]
fn grouped_help_lists_each_public_command_once() {
    let command = Cli::command();
    let mut expected: Vec<_> = command
        .get_subcommands()
        .filter(|child| !child.is_hide_set())
        .map(|child| child.get_name())
        .collect();
    let help = grouped_help(&command);
    let mut actual: Vec<_> = help
        .lines()
        .filter_map(|line| line.strip_prefix("  ")?.split_whitespace().next())
        .collect();
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, expected);
}

impl Cli {
    pub fn parse_arguments(arguments: &[OsString]) -> Result<Self, clap::Error> {
        let mut matches = localized_command().try_get_matches_from_mut(arguments)?;
        check_default_args(&matches, arguments)?;
        let json_command = json_command(&matches);
        let mut cli = Self::from_arg_matches_mut(&mut matches)?;
        cli.json_command = json_command;
        Ok(cli)
    }
}

fn ssh_host(value: &str) -> Result<String, &'static str> {
    if dotm::transport::ssh::valid_alias(value) {
        Ok(value.to_owned())
    } else {
        Err("请输入有效的 OpenSSH 主机别名或 IP 地址")
    }
}

fn check_default_args(
    matches: &clap::ArgMatches,
    arguments: &[OsString],
) -> Result<(), clap::Error> {
    let Some((group, matches)) = matches.subcommand() else {
        return Ok(());
    };
    let Some(child) = matches.subcommand_name() else {
        if group == "env"
            && arguments.last().is_some_and(|argument| argument == "--")
            && matches.value_source("argv") != Some(ValueSource::CommandLine)
        {
            return Err(clap::Error::raw(
                ErrorKind::MissingRequiredArgument,
                "用法: dotm env -- <PROGRAM> [ARGS]...",
            ));
        }
        return Ok(());
    };
    let default_args: &[(&str, &str)] = match group {
        "builtin" => &[
            ("kind", "--kind"),
            ("scope", "--scope"),
            ("filter", "--filter"),
            ("json", "--json"),
        ],
        "config" => &[("json", "--json")],
        "env" => &[("json", "--json"), ("argv", "<PROGRAM>")],
        "networks" => &[
            ("hosts", "--host"),
            ("all", "--all"),
            ("json", "--json"),
            ("explain", "--explain"),
        ],
        "ports" => &[("hosts", "--host"), ("all", "--all"), ("json", "--json")],
        "repo" => &[("fetch", "--fetch"), ("json", "--json")],
        "sync" => &[("host", "--host"), ("path", "[PATH]"), ("json", "--json")],
        _ => return Ok(()),
    };
    if let Some((_, flag)) = default_args
        .iter()
        .find(|(id, _)| matches.value_source(id) == Some(ValueSource::CommandLine))
    {
        return Err(clap::Error::raw(
            ErrorKind::ArgumentConflict,
            format!("{flag} 不能与 {group} {child} 同时使用；子命令的选项须写在子命令后"),
        ));
    }
    Ok(())
}

fn json_command(matches: &clap::ArgMatches) -> Option<String> {
    let (command, mut matches) = matches.subcommand()?;
    let mut name = command.to_owned();
    while let Some((subcommand, nested)) = matches.subcommand() {
        name.push('_');
        name.push_str(subcommand);
        matches = nested;
    }
    if matches.try_get_one::<bool>("json").ok().flatten() != Some(&true) {
        return None;
    }
    Some(report_name(&name))
}

fn report_name(name: &str) -> String {
    match name {
        "builtin" => "builtin_list".to_owned(),
        "repo" => "repo_status".to_owned(),
        "sync" => "sync_diff".to_owned(),
        _ => name.replace('-', "_"),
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
        fn lenient(command: clap::Command) -> clap::Command {
            command.ignore_errors(true).mut_subcommands(lenient)
        }
        let mut root = lenient(localized_command());
        if let Ok(matches) = root.try_get_matches_from_mut(arguments)
            && let Some((name, matches)) = matches.subcommand()
        {
            match name {
                "build" | "secret" => {
                    let command = root.find_subcommand_mut(name).expect("matched subcommand");
                    // The original error can contain plaintext supplied by a secret caller.
                    let mut child = command;
                    let mut leaf = matches;
                    let mut label = name.to_owned();
                    while let Some((name, nested)) = leaf.subcommand() {
                        child = child.find_subcommand_mut(name).expect("matched subcommand");
                        leaf = nested;
                        label.push('_');
                        label.push_str(name);
                    }
                    let usage = child.render_usage();
                    let usage = usage.to_string();
                    let usage = usage.strip_prefix("Usage: ").unwrap_or(&usage);
                    if matches!(label.as_str(), "build" | "secret_key_public")
                        && requests_json(arguments)
                    {
                        return crate::report_command_error(
                            code,
                            &format!("用法: {usage}"),
                            Some(&label),
                            Color::Never,
                        );
                    }
                    writeln!(io::stderr().lock(), "用法: {usage}")?;
                    return Ok(2);
                }
                "networks" if !requests_json(arguments) => return networks_cli::usage_error(),
                "ports" if !requests_json(arguments) => return ports_cli::usage_error(),
                "plan" | "apply" => {
                    let command = root.find_subcommand_mut(name).expect("matched subcommand");
                    // A JSON request can follow the token that caused strict parsing to stop.
                    let json = arguments[1..]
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
            let mut leaf = matches;
            let mut label = name.to_owned();
            let mut command = root.find_subcommand(name).expect("matched subcommand");
            while let Some((subcommand, nested)) = leaf.subcommand() {
                label.push('_');
                label.push_str(subcommand);
                leaf = nested;
                command = command
                    .find_subcommand(subcommand)
                    .expect("matched subcommand");
            }
            let group_requests_json =
                matches.try_get_one::<bool>("json").ok().flatten() == Some(&true);
            if (group_requests_json || command.get_arguments().any(|arg| arg.get_id() == "json"))
                && requests_json(arguments)
            {
                let label = report_name(&label);
                let message = format_clap_error(&error);
                match label.as_str() {
                    "init" => return init_cli::report_argument_error(leaf, &message),
                    "import" => {
                        let dry_run_requested = arguments[1..]
                            .iter()
                            .take_while(|arg| *arg != "--")
                            .any(|arg| arg == "--dry-run");
                        return import_cli::report_argument_error(
                            leaf,
                            dry_run_requested,
                            &message,
                        );
                    }
                    _ => {}
                }
                return crate::report_command_error(code, &message, Some(&label), Color::Never);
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

fn requests_json(arguments: &[OsString]) -> bool {
    arguments[1..]
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| {
            arg.to_str()
                .is_some_and(|arg| matches!(arg, "--j" | "--js" | "--jso" | "--json"))
        })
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
