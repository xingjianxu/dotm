use std::io::{self, Write};

use clap::Args;
use dotm::build::{self, BuildErrorKind};
use dotm::bundle::Cache;
use dotm::config::{self, Workspace};
use dotm::target::inspect::{
    InspectMode, InspectRequest, InspectResponse, MAX_HISTORY, PathDetail, StatusReport,
};
use serde::Serialize;

use crate::inspect_cli::{self, Options, ProbeError, TargetResult, config_exit_code};
use crate::output::{Output, Tone, clean};
use crate::runtime::RuntimeContext;

#[derive(Args)]
pub(super) struct StatusArgs {
    #[command(flatten)]
    options: Options,
    /// 显示最近 N 次应用，省略 N 时显示 5 次
    #[arg(long, num_args = 0..=1, default_missing_value = "5", value_name = "N", value_parser = clap::value_parser!(u16).range(1..=MAX_HISTORY as i64))]
    history: Option<u16>,
    /// 跳过工作区发现和缓存对照
    #[arg(long)]
    no_workspace: bool,
    /// 展开失败项目、待撤回路径和待重试动作
    #[arg(long)]
    verbose: bool,
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    command: &'static str,
    exit_code: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_error: Option<String>,
    hosts: Vec<HostReport>,
}

#[derive(Serialize)]
struct HostReport {
    host: String,
    #[serde(flatten)]
    probe: ProbeReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<WorkspaceComparison>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum ProbeReport {
    Status(Box<StatusReport>),
    Error {
        status: &'static str,
        exit_code: u8,
        errors: [&'static str; 1],
    },
}

impl ProbeReport {
    fn failure(error: ProbeError) -> Self {
        Self::Error {
            status: if error.code == 3 {
                "incomplete"
            } else {
                "error"
            },
            exit_code: error.code,
            errors: [error.message],
        }
    }

    fn exit_code(&self) -> u8 {
        match self {
            Self::Status(report) => report.exit_code,
            Self::Error { exit_code, .. } => *exit_code,
        }
    }
}

#[derive(Serialize)]
struct WorkspaceComparison {
    path: String,
    host_entry: &'static str,
    cache_status: &'static str,
    latest_cached_bundle_sha256: Option<String>,
}

pub(super) fn run(args: StatusArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let request = InspectRequest {
        mode: InspectMode::Status,
        history_limit: usize::from(args.history.unwrap_or_default()),
        verbose: args.verbose,
        expected_recipient: None,
        identity_required: false,
    };
    let skip_workspace = args.no_workspace
        && !args.options.all()
        && !(args.options.remote() && ctx.has_explicit_workspace());
    let settings = if skip_workspace && !args.options.remote() {
        Ok(config::UserSettings::default())
    } else {
        ctx.user_settings()
    };
    let jobs = settings.as_ref().map_or(4, config::UserSettings::jobs);
    let workspace = settings.and_then(|settings| {
        if skip_workspace {
            Ok(None)
        } else {
            ctx.workspace(&settings)
        }
    });
    let workspace_ref = workspace.as_ref().ok().and_then(Option::as_ref);
    let comparison = if args.no_workspace {
        None
    } else {
        workspace_ref
    };
    let mut workspace_error = workspace.as_ref().err().map(workspace_diagnostic);
    let hosts = if args.options.remote() && workspace_error.is_some() {
        Vec::new()
    } else {
        match args.options.targets(workspace_ref) {
            Ok(targets) => inspect_cli::inspect_targets(targets, jobs, &request)
                .into_iter()
                .map(|result| host_report(result, comparison))
                .collect(),
            Err(error) => {
                workspace_error = Some((config_exit_code(&error), clean(&error.to_string())));
                Vec::new()
            }
        }
    };
    let probe_code = hosts
        .iter()
        .map(|host| host.probe.exit_code())
        .max()
        .unwrap_or(0);
    let (workspace_code, workspace_error) = workspace_error
        .map(|(code, error)| (code, Some(error)))
        .unwrap_or_default();
    let report = Report {
        schema_version: 1,
        command: "status",
        exit_code: probe_code.max(workspace_code),
        workspace_error,
        hosts,
    };
    let mut out = io::stdout().lock();
    if args.options.json {
        inspect_cli::write_json(&mut out, &report)?;
    } else {
        let ui = Output::new(ctx.color, args.verbose).with_icons(ctx.icons);
        if let Some(error) = &report.workspace_error {
            writeln!(out, "{}", ui.paint(Tone::Warn, error))?;
        }
        for (index, host) in report.hosts.iter().enumerate() {
            if index > 0 {
                writeln!(out)?;
            }
            render(&mut out, ui, host)?;
        }
    }
    Ok(report.exit_code)
}

fn workspace_diagnostic(error: &config::Error) -> (u8, String) {
    let message = match error {
        config::Error::Invalid(_) => "用户 config.toml 无效",
        config::Error::Io(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            "当前账号无权读取用户配置或工作区"
        }
        _ => "无法读取用户配置或定位工作区",
    };
    (config_exit_code(error), message.to_owned())
}

fn host_report(result: TargetResult, workspace: Option<&Workspace>) -> HostReport {
    let TargetResult { host, result } = result;
    match result {
        Ok(InspectResponse::Status(report)) => {
            let host = host.or_else(|| report.logical_host.clone());
            let logical_host = report.logical_host.as_deref().or(host.as_deref());
            let comparison = workspace.map(|workspace| {
                compare_workspace(
                    workspace,
                    logical_host,
                    report
                        .last_success
                        .as_ref()
                        .map(|run| run.bundle_sha256.as_str()),
                )
            });
            HostReport {
                host: host.unwrap_or_else(|| "local".to_owned()),
                probe: ProbeReport::Status(report),
                workspace: comparison,
            }
        }
        Ok(InspectResponse::Doctor(_)) => HostReport {
            host: host.unwrap_or_else(|| "local".to_owned()),
            probe: ProbeReport::failure(ProbeError {
                code: 1,
                message: "目标返回了错误的探测类型",
            }),
            workspace: None,
        },
        Err(error) => HostReport {
            host: host.unwrap_or_else(|| "local".to_owned()),
            probe: ProbeReport::failure(error),
            workspace: None,
        },
    }
}

fn compare_workspace(
    workspace: &Workspace,
    host: Option<&str>,
    last_digest: Option<&str>,
) -> WorkspaceComparison {
    let host_entry = match host.map(|host| build::find_host_entry(&workspace.root, host)) {
        Some(Ok(entry)) if workspace.root.join(entry.path.as_str()).is_file() => "present",
        Some(Ok(_)) => "unavailable",
        Some(Err(error)) if error.kind == BuildErrorKind::MissingHostEntry => "missing",
        Some(Err(error)) if error.kind == BuildErrorKind::DuplicateHostEntry => "conflict",
        _ => "unavailable",
    };
    let (cache_status, latest_cached_bundle_sha256) = if let Some(host) = host {
        match Cache::from_environment()
            .and_then(|cache| cache.latest_cached_digest(&workspace.root, host))
        {
            Ok(Some(digest)) if last_digest == Some(digest.as_str()) => ("in_sync", Some(digest)),
            Ok(Some(digest)) => ("cached_newer", Some(digest)),
            Ok(None) => ("no_cache", None),
            Err(_) => ("unavailable", None),
        }
    } else {
        ("unavailable", None)
    };
    WorkspaceComparison {
        path: workspace.root.to_string_lossy().into_owned(),
        host_entry,
        cache_status,
        latest_cached_bundle_sha256,
    }
}

fn render(out: &mut impl Write, ui: Output, host: &HostReport) -> io::Result<()> {
    let report = match &host.probe {
        ProbeReport::Status(report) => report,
        ProbeReport::Error { errors, .. } => {
            ui.header(out, &host.host, "")?;
            for error in errors {
                writeln!(out, "  {}", ui.paint(Tone::Bad, error))?;
            }
            return Ok(());
        }
    };
    ui.header(out, &host.host, &report.dotm_version)?;
    let bound = report.binding.bound_host.as_deref().unwrap_or("未绑定");
    let configured = report
        .binding
        .configured_host
        .as_deref()
        .unwrap_or("未预设");
    let binding_tone = if report.binding.conflict {
        Tone::Bad
    } else {
        Tone::Info
    };
    writeln!(
        out,
        "  {}",
        ui.paint(
            binding_tone,
            format!("绑定 {}，预设 {}", clean(bound), clean(configured))
        )
    )?;
    let (state, tone) = match report.state.initialized {
        Some(true) => ("已初始化", Tone::Good),
        Some(false) => ("未初始化", Tone::Info),
        None => ("无法核验", Tone::Warn),
    };
    writeln!(out, "  状态库 {}", ui.paint(tone, state))?;
    for (flag, tone, message) in [
        (report.state.apply_in_progress, Tone::Warn, "应用正在运行"),
        (
            report.state.legacy_migration_pending,
            Tone::Warn,
            "旧状态待迁移",
        ),
        (
            report.state.journal_recovery_needed,
            Tone::Bad,
            "SQLite 日志待恢复",
        ),
    ] {
        if flag {
            writeln!(out, "  {}", ui.paint(tone, message))?;
        }
    }
    if let Some(run) = &report.last_success {
        writeln!(
            out,
            "  最近成功 #{}  {}  {}",
            run.run_id,
            clean(&run.finished_at),
            clean(&run.bundle_sha256)
        )?;
    }
    if let Some(run) = &report.latest_run {
        let tone = if report
            .last_success
            .as_ref()
            .is_some_and(|success| success.run_id == run.run_id)
        {
            Tone::Good
        } else {
            Tone::Bad
        };
        write_run(out, ui, tone, "最近应用", run)?;
    }
    let managed = &report.managed;
    let pending = &report.pending;
    writeln!(
        out,
        "  受管资源：文件 {}，目录 {}，符号链接 {}，fstab 磁盘项 {}，登录 Shell {}",
        managed.files,
        managed.directories,
        managed.symlinks,
        managed.disks_fstab,
        managed.login_shells
    )?;
    let pending_tone = if pending.withdrawals > 0
        || pending.actions > 0
        || pending.incomplete_intents > 0
        || pending.disk_directories > 0
    {
        Tone::Warn
    } else {
        Tone::Muted
    };
    writeln!(
        out,
        "  {}",
        ui.paint(
            pending_tone,
            format!(
                "待处理：撤回 {}，动作 {}，未完成事项 {}，磁盘目录 {}",
                pending.withdrawals,
                pending.actions,
                pending.incomplete_intents,
                pending.disk_directories
            )
        )
    )?;
    for path in &pending.withdrawal_details {
        writeln!(out, "    撤回 {}", path_label(path))?;
    }
    for action in &pending.action_details {
        writeln!(
            out,
            "    动作 {}  {}  {}  {}",
            clean(action.name.as_deref().unwrap_or("已隐藏")),
            clean(action.account.as_deref().unwrap_or("")),
            clean(&action.status),
            path_label(&action.watched)
        )?;
    }
    for task in &pending.disk_directory_details {
        writeln!(
            out,
            "    磁盘目录 {}  {}",
            path_label(&task.mountpoint),
            clean(task.error.as_deref().unwrap_or("")),
        )?;
    }
    for failure in &report.latest_failures {
        let name = failure
            .resource
            .as_ref()
            .map(path_label)
            .or_else(|| failure.name.as_deref().map(clean))
            .unwrap_or_else(|| "已隐藏".to_owned());
        writeln!(
            out,
            "    失败 {}  {}  {}  {}  {}",
            clean(&failure.category),
            name,
            clean(failure.account.as_deref().unwrap_or("")),
            clean(failure.operation.as_deref().unwrap_or("")),
            clean(&failure.status)
        )?;
    }
    for run in &report.history {
        let tone = if run.status == "succeeded" {
            Tone::Good
        } else {
            Tone::Warn
        };
        write_run(out, ui, tone, "历史", run)?;
    }
    for error in &report.errors {
        writeln!(out, "  {}", ui.paint(Tone::Bad, clean(error)))?;
    }
    if let Some(workspace) = &host.workspace {
        let entry = match workspace.host_entry {
            "present" => "主机入口存在",
            "missing" => "主机入口缺失",
            "conflict" => "主机入口冲突",
            _ => "主机入口无法核验",
        };
        let cached = match workspace.cache_status {
            "in_sync" => "缓存摘要与最近成功部署一致",
            "cached_newer" => "最新缓存摘要与最近成功部署不同",
            "no_cache" => "无缓存包",
            _ => "缓存无法核验",
        };
        writeln!(
            out,
            "  工作区 {}，{entry}，{cached}",
            clean(&workspace.path)
        )?;
    }
    Ok(())
}

fn path_label(path: &PathDetail) -> String {
    if path.sensitive {
        "<敏感路径>".to_owned()
    } else {
        clean(path.path.as_deref().unwrap_or("未知路径"))
    }
}

fn write_run(
    out: &mut impl Write,
    ui: Output,
    tone: Tone,
    label: &str,
    run: &dotm::target::inspect::ApplyRun,
) -> io::Result<()> {
    let status = match run.status.as_str() {
        "succeeded" => "成功",
        "failed" => "失败",
        "running" => "运行中",
        "interrupted" => "已中断",
        _ => "未知状态",
    };
    writeln!(
        out,
        "  {label} #{}  {}  {}  {}",
        run.run_id,
        ui.paint(tone, status),
        clean(run.finished_at.as_deref().unwrap_or(&run.started_at)),
        clean(&run.bundle_sha256)
    )?;
    if let Some(error) = &run.error {
        writeln!(out, "    {}", ui.paint(tone, clean(error)))?;
    }
    Ok(())
}
