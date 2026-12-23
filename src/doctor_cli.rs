use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use clap::Args;
use dotm::build;
use dotm::bundle::lock_workspace_preview;
use dotm::config::{self, Workspace, WorkspaceSource};
use dotm::secrets::workspace;
use dotm::target::inspect::{Check, CheckStatus, InspectMode, InspectRequest, InspectResponse};
use serde::Serialize;

use crate::inspect_cli::{self, Options, ProbeError, TargetResult, config_exit_code};
use crate::output::{HeadingIcon, Output, Tone, clean};
use crate::runtime::RuntimeContext;

#[derive(Args)]
pub(super) struct DoctorArgs {
    #[command(flatten)]
    options: Options,
    /// 有警告时也返回失败
    #[arg(long)]
    strict: bool,
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    command: &'static str,
    strict: bool,
    exit_code: u8,
    initiator: Vec<Check>,
    hosts: Vec<HostReport>,
}

#[derive(Serialize)]
struct HostReport {
    host: String,
    status: &'static str,
    exit_code: u8,
    dotm_version: Option<String>,
    checks: Vec<Check>,
    errors: Vec<&'static str>,
}

struct Initiator {
    checks: Vec<Check>,
    jobs: usize,
    expected_recipient: Option<String>,
    identity_required: bool,
    workspace: Result<Option<Workspace>, config::Error>,
}

pub(super) fn run(args: DoctorArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let remote = args.options.remote();
    let mut initiator = check_initiator(remote, ctx);
    let request = InspectRequest {
        mode: InspectMode::Doctor,
        history_limit: 0,
        verbose: false,
        expected_recipient: initiator.expected_recipient,
        identity_required: initiator.identity_required,
    };
    let hosts = if remote && initiator.workspace.is_err() {
        Vec::new()
    } else {
        let workspace = initiator.workspace.as_ref().ok().and_then(Option::as_ref);
        match args.options.targets(workspace) {
            Ok(targets) => inspect_cli::inspect_targets(targets, initiator.jobs, &request)
                .into_iter()
                .map(|target| host_report(target, args.strict))
                .collect(),
            Err(error) => {
                initiator.checks.push(check(
                    "ssh_targets",
                    CheckStatus::Error,
                    clean(&error.to_string()),
                    config_exit_code(&error),
                ));
                Vec::new()
            }
        }
    };
    let exit_code = hosts
        .iter()
        .map(|host| host.exit_code)
        .fold(check_exit_code(&initiator.checks, args.strict), u8::max);
    let report = Report {
        schema_version: 1,
        command: "doctor",
        strict: args.strict,
        exit_code,
        initiator: initiator.checks,
        hosts,
    };

    let mut out = io::stdout().lock();
    if args.options.json {
        inspect_cli::write_json(&mut out, &report)?;
    } else {
        let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
        writeln!(out, "{}", ui.heading(HeadingIcon::Doctor, "发起端"))?;
        write_checks(&mut out, ui, &report.initiator)?;
        for host in report.hosts {
            writeln!(out)?;
            ui.header(
                &mut out,
                &host.host,
                host.dotm_version.as_deref().unwrap_or_default(),
            )?;
            write_checks(&mut out, ui, &host.checks)?;
            for error in host.errors {
                writeln!(out, "  {}", ui.paint(Tone::Bad, error))?;
            }
        }
    }
    Ok(exit_code)
}

fn host_report(target: TargetResult, strict: bool) -> HostReport {
    let TargetResult { host, result } = target;
    let (host, error) = match result {
        Ok(InspectResponse::Doctor(report)) => {
            let exit_code = report
                .exit_code
                .max(check_exit_code(&report.checks, strict));
            return HostReport {
                host: host
                    .or(report.logical_host)
                    .unwrap_or_else(|| "local".to_owned()),
                status: host_status(exit_code),
                exit_code,
                dotm_version: Some(report.dotm_version),
                checks: report.checks,
                errors: Vec::new(),
            };
        }
        Ok(InspectResponse::Status(_)) => (
            host,
            ProbeError {
                code: 1,
                message: "目标返回了错误的探测类型",
            },
        ),
        Err(error) => (host, error),
    };
    HostReport {
        host: host.unwrap_or_else(|| "local".to_owned()),
        status: host_status(error.code),
        exit_code: error.code,
        dotm_version: None,
        checks: Vec::new(),
        errors: vec![error.message],
    }
}

fn host_status(exit_code: u8) -> &'static str {
    match exit_code {
        0 => "ok",
        3 => "incomplete",
        _ => "error",
    }
}

fn check_exit_code(checks: &[Check], strict: bool) -> u8 {
    checks
        .iter()
        .map(|check| match check.status {
            CheckStatus::Error => check.exit_code.max(1),
            CheckStatus::Warn if strict => 1,
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

fn check_initiator(remote: bool, ctx: &RuntimeContext) -> Initiator {
    let settings = ctx.user_settings();
    let config_check = match &settings {
        Ok(_) => check("config_toml", CheckStatus::Ok, "用户配置可读取", 0),
        Err(error) => check(
            "config_toml",
            CheckStatus::Error,
            "无法读取用户 config.toml 或配置包含无效设置",
            config_exit_code(error),
        ),
    };
    let settings = settings.unwrap_or_default();
    let workspace = ctx.workspace(&settings);
    let repo = settings
        .repo
        .as_deref()
        .filter(|_| !ctx.has_explicit_workspace());
    let workspace_check = check_workspace(repo, workspace.as_ref());
    let workspace_ref = workspace.as_ref().ok().and_then(Option::as_ref);
    let (recipient_check, expected_recipient, identity_required) = check_recipient(workspace_ref);
    let builtin_check = if build::check_builtin_assets().is_ok() {
        check(
            "builtin_assets",
            CheckStatus::Ok,
            "内置 module 与 feature 入口可读取",
            0,
        )
    } else {
        with_hint(
            check(
                "builtin_assets",
                CheckStatus::Error,
                "内置 module 或 feature 入口缺失或无法读取",
                1,
            ),
            "请核对 dotm 的安装文件",
        )
    };
    Initiator {
        checks: vec![
            config_check,
            workspace_check,
            check_ruby(workspace_ref.is_some()),
            check_program("git", "git", "--version", false, "请安装 Git"),
            check_program("ssh", "ssh", "-V", remote, "请安装 OpenSSH 客户端"),
            builtin_check,
            recipient_check,
        ],
        jobs: settings.jobs(),
        expected_recipient,
        identity_required,
        workspace,
    }
}

fn check_workspace(
    repo: Option<&Path>,
    workspace: Result<&Option<Workspace>, &config::Error>,
) -> Check {
    let id = "workspace";
    if let Some(repo) = repo {
        match config::is_workspace(repo) {
            Ok(true) => {}
            Ok(false) => {
                return with_hint(
                    check(id, CheckStatus::Error, "用户配置的 repo 不是可用工作区", 2),
                    "请运行 dotm config set repo <绝对路径> 或 dotm init",
                );
            }
            Err(error) => {
                return with_hint(
                    check(
                        id,
                        CheckStatus::Error,
                        "无法读取用户配置的 repo",
                        config_exit_code(&error),
                    ),
                    "请检查工作区权限或运行 dotm config set repo <绝对路径>",
                );
            }
        }
    }
    match workspace {
        Ok(Some(workspace)) => {
            let source = match workspace.source {
                WorkspaceSource::CommandLine => "命令行工作区",
                WorkspaceSource::Environment => "DOTM_WORKSPACE",
                WorkspaceSource::CurrentDirectory => "当前目录",
                WorkspaceSource::Config => "用户 repo",
                WorkspaceSource::Installed => "系统工作区",
            };
            let mut result = check(id, CheckStatus::Ok, format!("已定位工作区（{source}）"), 0);
            result.detail = Some(workspace.root.to_string_lossy().into_owned());
            result
        }
        Ok(None) => check(id, CheckStatus::Skip, "没有可用的发起端工作区", 0),
        Err(error) => with_hint(
            check(
                id,
                CheckStatus::Error,
                "无法定位工作区",
                config_exit_code(error),
            ),
            "请检查当前目录与仓库权限",
        ),
    }
}

fn check_ruby(required: bool) -> Check {
    let output = build::ruby_command(Path::new("/"))
        .env_remove("RUBYLIB")
        .args(["-rerb", "-e", "puts RUBY_VERSION"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    if let Ok(output) = output
        && output.status.success()
        && let Ok(version) = std::str::from_utf8(&output.stdout)
    {
        let version = version.trim();
        let mut parts = version.split('.');
        let major = parts.next().and_then(|value| value.parse::<u64>().ok());
        let minor = parts.next().and_then(|value| value.parse::<u64>().ok());
        if major.zip(minor).is_some_and(|version| version >= (3, 2)) {
            return check(
                "ruby",
                CheckStatus::Ok,
                format!("Ruby {} 与 ERB 可运行", clean(version)),
                0,
            );
        }
    }
    let status = if required {
        CheckStatus::Error
    } else {
        CheckStatus::Warn
    };
    with_hint(
        check(
            "ruby",
            status,
            "Ruby 3.2+ 或 ERB 不可用",
            u8::from(required),
        ),
        "发起端需要 Ruby 3.2 或以上及 ruby-erb",
    )
}

fn check_program(id: &str, program: &str, argument: &str, required: bool, hint: &str) -> Check {
    if Command::new(program)
        .arg(argument)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
    {
        return check(id, CheckStatus::Ok, format!("{program} 可运行"), 0);
    }
    let status = if required {
        CheckStatus::Error
    } else {
        CheckStatus::Warn
    };
    with_hint(
        check(id, status, format!("{program} 不可用"), u8::from(required)),
        hint,
    )
}

fn check_recipient(workspace: Option<&Workspace>) -> (Check, Option<String>, bool) {
    let id = "secrets.workspace_recipient";
    let check = |status, summary, code| Check::new(id, "secrets", status, summary, code);
    let error = |summary, error: io::Error| {
        let code = match error.kind() {
            io::ErrorKind::PermissionDenied => 3,
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => 4,
            _ => 1,
        };
        check(CheckStatus::Error, summary, code)
    };
    let Some(workspace) = workspace else {
        return (
            check(CheckStatus::Skip, "没有工作区公钥需要核对", 0),
            None,
            false,
        );
    };
    let _guard = match lock_workspace_preview(&workspace.root) {
        Ok(guard) => guard,
        Err(cause) => return (error("无法取得工作区的只读视图", cause), None, false),
    };
    let recipient = match workspace::optional_public(&workspace.root) {
        Ok(key) => key,
        Err(cause) => return (error("无法核验工作区 age 公钥", cause), None, false),
    };
    let has_ciphertexts = match workspace::ciphertexts_present(&workspace.root) {
        Ok(present) => present,
        Err(cause) => return (error("无法核验工作区密文清单", cause), recipient, false),
    };
    let check = if recipient.is_some() {
        check(CheckStatus::Ok, "工作区 age 公钥有效", 0)
    } else if has_ciphertexts {
        with_hint(
            check(CheckStatus::Error, "工作区含有密文但缺少 age 公钥", 4),
            "请恢复工作区的 keys/dotm.pub",
        )
    } else {
        check(CheckStatus::Ok, "工作区无需 age 公钥", 0)
    };
    let identity_required = has_ciphertexts && recipient.is_some();
    (check, recipient, identity_required)
}

fn check(name: &str, status: CheckStatus, summary: impl Into<String>, code: u8) -> Check {
    Check::new(
        &format!("initiator.{name}"),
        "initiator",
        status,
        summary,
        code,
    )
}

fn with_hint(mut item: Check, hint: &str) -> Check {
    item.hint = Some(hint.to_owned());
    item
}

fn write_checks(out: &mut impl Write, ui: Output, checks: &[Check]) -> io::Result<()> {
    for check in checks {
        let (label, tone) = match check.status {
            CheckStatus::Ok => ("通过", Tone::Good),
            CheckStatus::Warn => ("警告", Tone::Warn),
            CheckStatus::Error => ("失败", Tone::Bad),
            CheckStatus::Skip => ("跳过", Tone::Muted),
        };
        writeln!(
            out,
            "  {} {}  {}",
            ui.paint_bold(tone, label),
            clean(&check.id),
            clean(&check.summary)
        )?;
        if let Some(detail) = &check.detail {
            writeln!(out, "    {}", clean(detail))?;
        }
        if let Some(hint) = &check.hint {
            writeln!(out, "    {}", ui.paint(Tone::Muted, clean(hint)))?;
        }
    }
    Ok(())
}
