//! A scan reads a single target. Only the initiating process ever edits the workspace.
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use clap::{Args, Subcommand};
use dotm::bundle::{self, VerifiedBundle};
use dotm::state::StatePaths;
use dotm::sync::{Entry, Request, Status};
use dotm::{config, secrets, target};
use serde::Serialize;

use crate::cli::SingleHostArgs;
use crate::output::{self, Output};
use crate::runtime::RuntimeContext;

mod adapter;
mod exchange;
mod report;
mod workspace;

pub(super) use exchange::serve;

#[derive(Args)]
pub(super) struct SyncArgs {
    #[command(subcommand)]
    command: Option<SyncCommand>,
    #[command(flatten)]
    target: TargetArgs,
}

#[derive(Subcommand)]
enum SyncCommand {
    /// 对比受管文件与工作区及上次成功部署的差异
    Diff(TargetArgs),
    /// 将目标机受管文件修改同步回工作区
    Pull(PullArgs),
}

#[derive(Args)]
pub(super) struct TargetArgs {
    #[command(flatten)]
    selector: SingleHostArgs,
    /// 输出单行 JSON 报告
    #[arg(long)]
    json: bool,
    /// 选择目标文件或子树（绝对路径或带引号的 ~/路径）
    #[arg(value_parser = target_path)]
    path: Option<PathBuf>,
}

fn target_path(value: &str) -> Result<PathBuf, &'static str> {
    let path = Path::new(value);
    if !(path.is_absolute() || path.starts_with("~"))
        || path.components().any(|part| part == Component::ParentDir)
    {
        return Err("请使用目标绝对路径或带引号的 ~/路径（不能包含 '..'）");
    }
    Ok(path.components().collect())
}

#[derive(Args)]
pub(super) struct PullArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    /// 仅预演检查，不写入工作区改动
    #[arg(long)]
    dry_run: bool,
    /// 允许删除递归目录源中在目标端已缺失的文件
    #[arg(long)]
    delete: bool,
    /// 允许修改被多个主机或路径共享的源文件
    #[arg(long)]
    allow_shared: bool,
    /// 允许更新整文件加密的敏感项
    #[arg(long)]
    secret: bool,
}

struct Failure(u8, String);

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::PermissionDenied => 3,
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => 4,
            _ => 1,
        };
        let message = if code == 3 {
            format!("{error}。{}", dotm::daemon::SOCKET_ACCESS_HINT)
        } else {
            error.to_string()
        };
        Self(code, message)
    }
}

impl From<config::Error> for Failure {
    fn from(error: config::Error) -> Self {
        Self(error.exit_code(), error.to_string())
    }
}

#[derive(Serialize)]
struct Report {
    schema_version: u8,
    command: &'static str,
    host: Option<String>,
    dry_run: bool,
    exit_code: u8,
    entries: Vec<report::Row>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    workspace_paths: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(super) fn run(args: SyncArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match args.command.unwrap_or(SyncCommand::Diff(args.target)) {
        SyncCommand::Diff(target) => run_target(&target, None, ctx),
        SyncCommand::Pull(options) => run_target(&options.target, Some(&options), ctx),
    }
}

fn run_target(args: &TargetArgs, pull: Option<&PullArgs>, ctx: &RuntimeContext) -> io::Result<u8> {
    let mut report = Report {
        schema_version: 1,
        command: if pull.is_some() {
            "sync_pull"
        } else {
            "sync_diff"
        },
        host: args.selector.host.clone(),
        dry_run: pull.is_some_and(|p| p.dry_run),
        exit_code: 0,
        entries: vec![],
        workspace_paths: vec![],
        error: None,
    };
    if let Err(Failure(code, message)) = inspect(args, pull, &mut report, ctx) {
        output::eprint_error(
            if args.json {
                crate::output::Color::Never
            } else {
                ctx.color
            },
            &message,
        );
        report.exit_code = code;
        report.error = Some(message);
    }
    let mut out = io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &report)?;
        writeln!(out)?;
    } else if report.error.is_none() {
        report::write(
            &mut out,
            &report,
            Output::new(ctx.color, false).with_icons(ctx.icons),
        )?;
    }
    Ok(report.exit_code)
}

fn inspect(
    args: &TargetArgs,
    pull: Option<&PullArgs>,
    report: &mut Report,
    ctx: &RuntimeContext,
) -> Result<(), Failure> {
    let (root, local) = match crate::prepare_build(args.selector.host.is_none(), ctx) {
        Err(config::Error::State(error)) if error.permission_denied() => {
            if let Some(host) = exchange::local_host_via_daemon()? {
                let (root, _) = crate::prepare_build(false, ctx)?;
                (root, Some(host))
            } else {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, error).into());
            }
        }
        result => result?,
    };
    let root = fs::canonicalize(root)?;
    let host = report
        .host
        .get_or_insert_with(|| local.expect("local host"));
    let _lock = if pull.is_some() && !report.dry_run {
        secrets::workspace::lock(&root)?
    } else {
        bundle::lock_workspace_preview(&root)?
    };
    let package = bundle::encode_sync(&root, host).map_err(|error| {
        if let bundle::BundleError::Build(e) = &error {
            let _ = io::stderr().write_all(&e.logs);
        }
        Failure(error.exit_code(), error.to_string())
    })?;
    io::stderr().write_all(&package.logs)?;
    let request = Request {
        path: args.path.clone(),
        secret: pull.is_some_and(|p| p.secret),
    };
    let bundle = &package.verified;
    let mut entries = if let Some(host) = &args.selector.host {
        exchange::read_remote(&root, host, &request, &package)?
    } else if let Some(entries) = exchange::try_read_via_daemon(&request, &package)? {
        entries
    } else {
        target::sync::scan(bundle, &StatePaths::default(), &request)?
    };
    validate(bundle, &request, &mut entries)?;
    if !package.inputs.matches_workspace(&root) {
        return Err(Failure(
            4,
            "workspace changed while inspecting target".into(),
        ));
    }
    let decisions = if let Some(options) = pull {
        let (decisions, workspace_paths) =
            workspace::pull(&root, bundle, &package.inputs, &entries, options)?;
        report.workspace_paths = workspace_paths;
        decisions
    } else {
        entries
            .iter()
            .map(|e| (report::advice(e.status).into(), false))
            .collect()
    };
    report.entries = entries
        .iter()
        .zip(decisions)
        .map(|(entry, decision)| report::row(bundle, entry, decision))
        .collect();
    if report.entries.iter().any(|entry| entry.blocked) {
        report.exit_code = 4;
    }
    Ok(())
}

fn validate(
    bundle: &VerifiedBundle,
    request: &Request,
    entries: &mut [Entry],
) -> Result<(), Failure> {
    if entries.is_empty() && request.path.is_some() {
        return Err(Failure(
            4,
            "no managed file matches the selected target path".into(),
        ));
    }
    // A remote report cannot remove protection declared in the local workspace.
    // Include backup policies contributed separately from the winning content.
    let protected: std::collections::BTreeSet<_> = bundle
        .manifest
        .declarations
        .iter()
        .filter(|decl| {
            decl.kind == "file"
                && (decl
                    .attributes
                    .get("backup")
                    .is_some_and(|value| value.get("value").unwrap_or(value) == "hidden")
                    || decl.content.as_ref().is_some_and(|content| {
                        matches!(content.data, bundle::BlobData::Sensitive { .. })
                    }))
        })
        .filter_map(|decl| {
            let arg = decl.arguments.first()?;
            Some((
                decl.target_user.as_deref(),
                Path::new(arg.get("value").unwrap_or(arg).as_str()?),
            ))
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for entry in entries {
        let invalid = || Failure(4, "invalid target response for the selected files".into());
        let decl = bundle
            .manifest
            .declarations
            .get(entry.declaration)
            .ok_or_else(invalid)?;
        if !entry.path.is_absolute()
            || !seen.insert(&entry.path)
            || entry.path.components().any(|c| c == Component::ParentDir)
            || (entry.status == Status::Added) != entry.relative.is_some()
        {
            return Err(invalid());
        }
        let raw = decl
            .arguments
            .first()
            .and_then(|arg| arg.get("value").unwrap_or(arg).as_str());
        if matches!(decl.kind.as_str(), "file" | "directory") {
            let mut declared = PathBuf::from(raw.ok_or_else(invalid)?);
            if let Some(relative) = &entry.relative {
                if relative.as_os_str().is_empty()
                    || !relative
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
                {
                    return Err(invalid());
                }
                declared.push(relative);
            }
            if protected.contains(&(decl.target_user.as_deref(), declared.as_path())) {
                entry.hidden = true;
            }
            let valid = if let Ok(suffix) = declared.strip_prefix("~") {
                entry.path.ends_with(suffix)
            } else {
                declared == entry.path
            };
            if !valid
                || request.path.as_ref().is_some_and(|path| {
                    !entry.path.starts_with(path) && !declared.starts_with(path)
                })
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}
