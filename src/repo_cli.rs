use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output as ProcessOutput, Stdio};

use clap::{Args, Subcommand};
use dotm::config::{self, SYSTEM_WORKSPACE, Workspace};
use serde::Serialize;

use crate::output::{self, HeadingIcon, Output, Tone, clean, pad_right};
use crate::runtime::RuntimeContext;

mod permissions;
mod sync;

const EXCLUDE_CURRENT_PATHSPEC: &str = ":(top,exclude).current";
const MAX_DISPLAY_CHANGES: usize = 20;
const AGE_SECRET_PREFIX: &[u8] = b"AGE-SECRET-KEY-";
const MIN_AGE_SECRET_BODY_LEN: usize = 20;

const IN_PROGRESS_MARKERS: &[&str] = &[
    "MERGE_HEAD",
    "REBASE_HEAD",
    "rebase-merge",
    "rebase-apply",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
];

#[derive(Args)]
pub(super) struct RepoArgs {
    #[command(subcommand)]
    command: Option<RepoCommand>,
    #[command(flatten)]
    status: sync::StatusArgs,
}

#[derive(Subcommand)]
enum RepoCommand {
    /// 查看工作区 Git 状态和上游提交关系
    Status(sync::StatusArgs),
    /// 从当前分支的 Git 上游更新工作区
    Pull(sync::PullArgs),
    /// 自动提交本地配置仓库改动并默认推送到上游远程分支
    Push(PushArgs),
}

#[derive(Args)]
pub(super) struct PushArgs {
    /// 自定义提交消息（省略时按变更文件自动生成）
    #[arg(short = 'm', long = "message", value_name = "MSG", value_parser = nonempty_message)]
    pub message: Option<String>,
    /// 仅在本地提交，不推送到远程
    #[arg(long = "no-push")]
    pub no_push: bool,
    /// 仅预览待提交/待推送内容，不修改索引、提交或远端
    #[arg(long = "dry-run")]
    pub dry_run: bool,
    /// 输出机器可读的 JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Conflict,
}

impl ChangeKind {
    fn symbol(self) -> &'static str {
        match self {
            Self::Added => "+",
            Self::Modified => "~",
            Self::Deleted => "-",
            Self::Renamed => "→",
            Self::Conflict => "!",
        }
    }

    fn tone(self) -> Tone {
        match self {
            Self::Added => Tone::Good,
            Self::Modified => Tone::Warn,
            Self::Deleted | Self::Conflict => Tone::Bad,
            Self::Renamed => Tone::Info,
        }
    }
}

#[derive(Debug)]
pub(super) struct RepoError {
    pub(super) code: u8,
    pub(super) message: String,
}

impl RepoError {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub(super) struct GitRepo {
    root: PathBuf,
    safe_directories: Vec<PathBuf>,
    shared_group: bool,
}

impl GitRepo {
    pub(super) fn new(root: PathBuf) -> Self {
        let system_path = Path::new(SYSTEM_WORKSPACE);
        let canonical = fs::canonicalize(&root).ok();
        let is_system =
            root == system_path || canonical.as_deref().is_some_and(|p| p == system_path);
        let mut safe_directories = Vec::new();
        if is_system {
            safe_directories.push(root.clone());
            if let Some(canon) = canonical
                && canon != root
            {
                safe_directories.push(canon);
            }
        }
        Self {
            root,
            safe_directories,
            shared_group: is_system,
        }
    }

    fn command(&self, write: bool) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.root);
        if !write {
            cmd.arg("--no-optional-locks");
        }
        for dir in &self.safe_directories {
            cmd.arg("-c")
                .arg(format!("safe.directory={}", dir.to_string_lossy()));
        }
        if write && self.shared_group {
            cmd.args(["-c", "core.sharedRepository=group"]);
            permissions::prepare_command(&mut cmd);
        }
        cmd
    }

    fn output(&self, args: &[&str], write: bool) -> Result<ProcessOutput, RepoError> {
        self.command(write)
            .args(args)
            .output()
            .map_err(|error| RepoError::new(1, format!("无法执行 git: {error}")))
    }

    fn push(&self, remote: &str, merge_ref: &str) -> Result<ProcessOutput, RepoError> {
        self.command(self.shared_group)
            .args(["push", "--", remote, &format!("HEAD:{merge_ref}")])
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| RepoError::new(1, format!("无法执行 git push: {error}")))
    }
}

struct Upstream {
    label: String,
    remote: String,
    merge_ref: String,
    ahead: usize,
}

pub(super) fn run(args: RepoArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match args.command.unwrap_or(RepoCommand::Status(args.status)) {
        RepoCommand::Status(args) => sync::run_status(&args, ctx),
        RepoCommand::Pull(args) => sync::run_pull(&args, ctx),
        RepoCommand::Push(args) => run_push(&args, ctx),
    }
}

#[derive(Serialize)]
struct Change {
    path: String,
    kind: ChangeKind,
}

fn report_changes(changes: BTreeMap<String, ChangeKind>) -> Vec<Change> {
    changes
        .into_iter()
        .map(|(path, kind)| Change { path, kind })
        .collect()
}

#[derive(Serialize)]
struct PushReport {
    schema_version: u8,
    command: &'static str,
    workspace: Option<String>,
    branch: Option<String>,
    upstream: Option<String>,
    dry_run: bool,
    no_push: bool,
    commit_sha: Option<String>,
    message: Option<String>,
    changes: Vec<Change>,
    pushed: bool,
    up_to_date: bool,
    exit_code: u8,
    error: Option<String>,
}

enum PushOutcome {
    UpToDate,
    PushOnly { ahead: usize },
    Commit { ahead_after: Option<usize> },
}

impl PushReport {
    fn new(args: &PushArgs) -> Self {
        Self {
            schema_version: 1,
            command: "repo_push",
            workspace: None,
            branch: None,
            upstream: None,
            dry_run: args.dry_run,
            no_push: args.no_push,
            commit_sha: None,
            message: None,
            changes: Vec::new(),
            pushed: false,
            up_to_date: false,
            exit_code: 0,
            error: None,
        }
    }

    fn write_json(&self) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        serde_json::to_writer(&mut stdout, self)?;
        writeln!(stdout)
    }
}

pub(super) fn report_context_error(args: &RepoArgs, error: &config::Error) -> io::Result<bool> {
    let Some(RepoCommand::Push(push)) = &args.command else {
        return Ok(false);
    };
    if !push.json {
        return Ok(false);
    }
    let mut report = PushReport::new(push);
    report.exit_code = error.exit_code();
    report.error = Some(error.to_string());
    report.message = push.message.clone();
    report.write_json()?;
    Ok(true)
}

fn run_push(args: &PushArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let mut report = PushReport::new(args);
    let outcome = execute_push(args, ctx, &mut report);
    if let Err(error) = &outcome {
        report.exit_code = error.code;
        if !args.json {
            output::write_error(&mut io::stderr().lock(), ctx.color, &error.message)?;
            return Ok(report.exit_code);
        }
        report.error = Some(error.message.clone());
    }
    if args.json {
        report.write_json()?;
    } else if let Ok(outcome) = outcome {
        write_report(
            &mut io::stdout().lock(),
            Output::new(ctx.color, false).with_icons(ctx.icons),
            &report,
            outcome,
        )?;
    }
    Ok(report.exit_code)
}

fn execute_push(
    args: &PushArgs,
    ctx: &RuntimeContext,
    report: &mut PushReport,
) -> Result<PushOutcome, RepoError> {
    let workspace = resolve_workspace(ctx)?.root;
    report.workspace = Some(workspace.to_string_lossy().into_owned());
    let git = GitRepo::new(workspace.clone());

    let toplevel = check_toplevel(&git)?;
    let canon_ws = fs::canonicalize(&workspace).unwrap_or_else(|_| workspace.clone());
    let canon_top = fs::canonicalize(&toplevel).unwrap_or_else(|_| toplevel.clone());
    if canon_top != canon_ws {
        return Err(RepoError::new(
            4,
            format!(
                "工作区 {} 不是 Git 仓库根目录（仓库根目录为 {}），拒绝自动提交以免波及仓库外目录",
                workspace.display(),
                toplevel.display()
            ),
        ));
    }
    if !args.dry_run
        && let Some(shared) = permissions::SharedWorkspace::new(&git)?
    {
        let _lock = sync::lock(&git.root, true, false)?;
        return shared.write_git(|| execute_push_in(args, &git, report));
    }
    execute_push_in(args, &git, report)
}

fn execute_push_in(
    args: &PushArgs,
    git: &GitRepo,
    report: &mut PushReport,
) -> Result<PushOutcome, RepoError> {
    check_no_in_progress_op(git)?;
    let branch = read_branch(git)?;
    report.branch = Some(branch.clone());
    let has_head = check_has_head(git)?;
    check_current_not_tracked(git)?;

    let upstream = if args.no_push {
        None
    } else {
        Some(read_upstream(git, &branch, has_head)?)
    };
    report.upstream = upstream.as_ref().map(|upstream| upstream.label.clone());

    let changes = read_changes(git)?;
    let secret_paths = scan_plaintext_age_secrets(&git.root, &changes)?;
    report.changes = report_changes(changes);
    if !secret_paths.is_empty() {
        return Err(RepoError::new(
            4,
            format!(
                "检测到疑似明文 age 私钥文件：{}，已拒绝自动提交。请将私钥移出工作区。如需备份，可用 dotm secret key export 在工作区外生成加密副本",
                secret_paths.join("、")
            ),
        ));
    }

    if report.changes.is_empty() {
        return handle_clean_workspace(git, report, upstream.as_ref());
    }

    let ahead_after = upstream.as_ref().map(|upstream| upstream.ahead + 1);
    if args.dry_run {
        report.message = Some(push_message(args, &report.changes));
        return Ok(PushOutcome::Commit { ahead_after });
    }

    let add_out = git.output(&["add", "-A", "--", ".", EXCLUDE_CURRENT_PATHSPEC], true)?;
    if !add_out.status.success() {
        let stderr = stderr_text(&add_out);
        let code = if is_permission_denied(&stderr) { 3 } else { 1 };
        return Err(RepoError::new(
            code,
            format_git_failure("git add 失败", &add_out),
        ));
    }

    ensure_current_unstaged(git, has_head)?;
    report.changes = report_changes(read_staged_changes(git)?);
    if report.changes.is_empty() {
        return handle_clean_workspace(git, report, upstream.as_ref());
    }

    let commit_message = push_message(args, &report.changes);
    report.message = Some(commit_message.clone());
    let commit_out = git.output(&["commit", "-m", &commit_message], true)?;
    if !commit_out.status.success() {
        let stderr = stderr_text(&commit_out);
        let code = if is_permission_denied(&stderr) { 3 } else { 1 };
        return Err(RepoError::new(
            code,
            format_git_failure("git commit 失败", &commit_out),
        ));
    }

    let sha = read_head(git)?;
    report.commit_sha = Some(sha.clone());
    report.changes = report_changes(read_commit_changes(git, &sha)?);
    if let Some(upstream) = upstream.as_ref() {
        let context = format!("git push 失败（本地提交 {} 已保留）", short_sha(&sha));
        push(git, upstream, &context)?;
        report.pushed = true;
    }
    Ok(PushOutcome::Commit { ahead_after })
}

fn push_message(args: &PushArgs, changes: &[Change]) -> String {
    args.message.clone().unwrap_or_else(|| {
        let paths: Vec<_> = changes.iter().map(|change| change.path.clone()).collect();
        default_commit_message(&paths)
    })
}

fn handle_clean_workspace(
    git: &GitRepo,
    report: &mut PushReport,
    upstream: Option<&Upstream>,
) -> Result<PushOutcome, RepoError> {
    let Some(upstream) = upstream.filter(|upstream| upstream.ahead != 0) else {
        report.up_to_date = true;
        return Ok(PushOutcome::UpToDate);
    };
    if !report.dry_run {
        push(git, upstream, "git push 失败")?;
        report.pushed = true;
    }
    Ok(PushOutcome::PushOnly {
        ahead: upstream.ahead,
    })
}

fn push(git: &GitRepo, upstream: &Upstream, context: &str) -> Result<(), RepoError> {
    let out = git.push(&upstream.remote, &upstream.merge_ref)?;
    if !out.status.success() {
        let code = push_failure_code(&stderr_text(&out));
        return Err(RepoError::new(code, format_git_failure(context, &out)));
    }
    Ok(())
}

fn resolve_workspace(ctx: &RuntimeContext) -> Result<Workspace, RepoError> {
    let result = ctx
        .user_settings()
        .and_then(|user| ctx.workspace(&user)?.ok_or(config::Error::NoWorkspace));
    result.map_err(|error| RepoError::new(error.exit_code(), error.to_string()))
}

fn check_toplevel(git: &GitRepo) -> Result<PathBuf, RepoError> {
    let out = git.output(&["rev-parse", "--show-toplevel"], false)?;
    if !out.status.success() {
        let stderr = stderr_text(&out);
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("not a git repository") {
            return Err(RepoError::new(
                2,
                format!("工作区 {} 不是 Git 仓库", git.root.display()),
            ));
        }
        if lower.contains("dubious ownership") {
            return Err(RepoError::new(
                3,
                format!(
                    "无法访问 Git 仓库 {}（所有权校验失败）\n{stderr}",
                    git.root.display()
                ),
            ));
        }
        let code = if is_permission_denied(&stderr) { 3 } else { 1 };
        return Err(RepoError::new(
            code,
            format_git_failure("无法识别 Git 仓库", &out),
        ));
    }
    Ok(stdout_path(out))
}

fn check_no_in_progress_op(git: &GitRepo) -> Result<(), RepoError> {
    let markers = in_progress_markers(git)?;
    if markers.is_empty() {
        Ok(())
    } else {
        Err(RepoError::new(
            4,
            "仓库存在未完成的合并/变基/拣选操作，请先手动处理后再执行 dotm repo push",
        ))
    }
}

fn git_directory(git: &GitRepo) -> Result<PathBuf, RepoError> {
    let out = git.output(&["rev-parse", "--absolute-git-dir"], false)?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法定位 Git 目录", &out),
        ));
    }
    Ok(stdout_path(out))
}

fn in_progress_markers(git: &GitRepo) -> Result<Vec<&'static str>, RepoError> {
    let git_dir = git_directory(git)?;
    let mut markers = Vec::new();
    for &marker in IN_PROGRESS_MARKERS {
        let path = git_dir.join(marker);
        if path.try_exists().map_err(|error| {
            let code = if error.kind() == io::ErrorKind::PermissionDenied {
                3
            } else {
                1
            };
            RepoError::new(code, format!("无法检查 Git 操作 {marker}: {error}"))
        })? {
            markers.push(marker);
        }
    }
    Ok(markers)
}

fn read_branch(git: &GitRepo) -> Result<String, RepoError> {
    let out = git.output(&["symbolic-ref", "--quiet", "--short", "HEAD"], false)?;
    if !out.status.success() {
        return Err(RepoError::new(
            4,
            "当前工作区处于游离 HEAD 状态，请先切换到目标分支后再执行 dotm repo push",
        ));
    }
    Ok(stdout_trimmed(&out))
}

fn check_has_head(git: &GitRepo) -> Result<bool, RepoError> {
    let out = git.output(&["rev-parse", "--verify", "--quiet", "HEAD"], false)?;
    Ok(out.status.success())
}

pub(super) fn check_current_not_tracked(git: &GitRepo) -> Result<(), RepoError> {
    if current_is_tracked(git)? {
        return Err(RepoError::new(
            4,
            "仓库索引已跟踪保留目录 .current/，请先执行 git rm -r --cached .current 并将其加入 .gitignore",
        ));
    }
    Ok(())
}

fn current_is_tracked(git: &GitRepo) -> Result<bool, RepoError> {
    let out = git.output(&["ls-files", "-z", "--", ".current"], false)?;
    if !out.status.success() {
        let code = if is_permission_denied(&stderr_text(&out)) {
            3
        } else {
            1
        };
        return Err(RepoError::new(
            code,
            format_git_failure("无法检查 .current/ 跟踪状态", &out),
        ));
    }
    Ok(!out.stdout.is_empty())
}

fn read_upstream(git: &GitRepo, branch: &str, has_head: bool) -> Result<Upstream, RepoError> {
    let upstream_out = git.output(
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
        false,
    )?;
    if !upstream_out.status.success() {
        return Err(RepoError::new(
            4,
            format!(
                "当前分支 {branch} 未配置上游跟踪分支，请先运行 git push -u <remote> {branch}，或使用 --no-push 仅本地提交"
            ),
        ));
    }
    let label = stdout_trimmed(&upstream_out);
    let remote = git_config_get(git, &format!("branch.{branch}.remote")).ok_or_else(|| {
        RepoError::new(
            4,
            format!(
                "当前分支 {branch} 未配置远端（branch.{branch}.remote），请先运行 git push -u <remote> {branch}，或使用 --no-push 仅本地提交"
            ),
        )
    })?;
    let merge_ref = git_config_get(git, &format!("branch.{branch}.merge")).ok_or_else(|| {
        RepoError::new(
            4,
            format!(
                "当前分支 {branch} 未配置目标分支（branch.{branch}.merge），请先运行 git push -u <remote> {branch}，或使用 --no-push 仅本地提交"
            ),
        )
    })?;
    let ahead = if has_head {
        let count_out = git.output(
            &["rev-list", "--left-right", "--count", "@{upstream}...HEAD"],
            false,
        )?;
        if !count_out.status.success() {
            return Err(RepoError::new(
                1,
                format_git_failure("无法比较本地与上游提交差异", &count_out),
            ));
        }
        let text = stdout_trimmed(&count_out);
        let (behind, ahead) = parse_ahead_behind(&text)?;
        if behind > 0 {
            return Err(RepoError::new(
                4,
                format!(
                    "当前分支 {branch} 落后于上游 {label}（落后 {behind} 个提交），请先手动同步后再推送"
                ),
            ));
        }
        ahead
    } else {
        0
    };
    Ok(Upstream {
        label,
        remote,
        merge_ref,
        ahead,
    })
}

fn git_config_get(git: &GitRepo, key: &str) -> Option<String> {
    let out = git.output(&["config", "--get", key], false).ok()?;
    if !out.status.success() {
        return None;
    }
    let value = stdout_trimmed(&out);
    (!value.is_empty()).then_some(value)
}

fn parse_ahead_behind(text: &str) -> Result<(usize, usize), RepoError> {
    let mut parts = text.split_whitespace();
    let (Some(behind), Some(ahead), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(RepoError::new(
            1,
            format!("无法解析 git rev-list 输出: {text:?}"),
        ));
    };
    let behind = behind
        .parse::<usize>()
        .map_err(|_| RepoError::new(1, format!("无法解析落后提交数: {behind:?}")))?;
    let ahead = ahead
        .parse::<usize>()
        .map_err(|_| RepoError::new(1, format!("无法解析领先提交数: {ahead:?}")))?;
    Ok((behind, ahead))
}

fn read_changes(git: &GitRepo) -> Result<BTreeMap<String, ChangeKind>, RepoError> {
    read_git_changes(git, false)
}

fn read_git_changes(
    git: &GitRepo,
    report_all: bool,
) -> Result<BTreeMap<String, ChangeKind>, RepoError> {
    let mut args = Vec::new();
    if report_all {
        args.extend(["-c", "core.fsmonitor=false"]);
    }
    args.extend(["status", "--porcelain=v1", "-z", "-uall"]);
    if report_all {
        args.push("--ignore-submodules=none");
    }
    args.extend(["--", ".", EXCLUDE_CURRENT_PATHSPEC]);
    let out = git.output(&args, false)?;
    if !out.status.success() {
        let stderr = stderr_text(&out);
        let code = if is_permission_denied(&stderr) { 3 } else { 1 };
        return Err(RepoError::new(
            code,
            format_git_failure("git status 执行失败", &out),
        ));
    }
    parse_porcelain_z(&out.stdout, report_all)
}

fn parse_porcelain_z(
    bytes: &[u8],
    report_all: bool,
) -> Result<BTreeMap<String, ChangeKind>, RepoError> {
    let mut changes = BTreeMap::new();
    let mut parts = bytes.split(|&b| b == 0).filter(|slice| !slice.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            return Err(RepoError::new(1, "无法解析 git status 输出"));
        }
        let x = entry[0] as char;
        let y = entry[1] as char;
        let path = std::str::from_utf8(&entry[3..])
            .map_err(|_| RepoError::new(1, "仓库包含非 UTF-8 路径，无法安全处理"))?
            .to_owned();
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            let _orig = parts.next();
        }
        if is_current_path(&path) {
            if report_all || (x == '?' && y == '?') {
                continue;
            }
            return Err(RepoError::new(
                4,
                "仓库索引已跟踪保留目录 .current/，请先执行 git rm -r --cached .current 并将其加入 .gitignore",
            ));
        }
        if x == 'U' || y == 'U' || (x == 'D' && y == 'D') || (x == 'A' && y == 'A') {
            if report_all {
                changes.insert(path, ChangeKind::Conflict);
                continue;
            }
            return Err(RepoError::new(
                4,
                format!("仓库存在未解决的合并冲突（{path}），请先手动解决"),
            ));
        }
        if !report_all && x == 'A' && y == 'D' {
            continue;
        }
        let kind = if x == 'R' || y == 'R' {
            ChangeKind::Renamed
        } else if (x == '?' && y == '?') || x == 'A' || y == 'A' || x == 'C' || y == 'C' {
            ChangeKind::Added
        } else if x == 'D' || y == 'D' {
            ChangeKind::Deleted
        } else {
            ChangeKind::Modified
        };
        changes
            .entry(path)
            .and_modify(|existing| {
                if (*existing == ChangeKind::Deleted && kind == ChangeKind::Added)
                    || (*existing == ChangeKind::Added && kind == ChangeKind::Deleted)
                {
                    *existing = ChangeKind::Modified;
                }
            })
            .or_insert(kind);
    }
    Ok(changes)
}

fn ensure_current_unstaged(git: &GitRepo, has_head: bool) -> Result<(), RepoError> {
    let out = git.output(
        &["diff", "--cached", "--name-only", "-z", "--", ".current"],
        false,
    )?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法检查暂存区 .current/ 状态", &out),
        ));
    }
    if !out.stdout.is_empty() {
        if has_head {
            let _ = git.output(&["reset", "-q", "HEAD", "--", ".current"], true);
        } else {
            let _ = git.output(&["rm", "-r", "--cached", "-q", "--", ".current"], true);
        }
        return Err(RepoError::new(
            4,
            "检测到保留目录 .current/ 被纳入暂存区，已取消并停止提交",
        ));
    }
    Ok(())
}

fn read_staged_paths(git: &GitRepo) -> Result<Vec<String>, RepoError> {
    Ok(read_staged_changes(git)?.into_keys().collect())
}

fn read_staged_changes(git: &GitRepo) -> Result<BTreeMap<String, ChangeKind>, RepoError> {
    let out = git.output(&["diff", "--cached", "--name-status", "-z"], false)?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法读取暂存区变更", &out),
        ));
    }
    parse_name_status_changes(&out.stdout)
}

fn read_commit_changes(
    git: &GitRepo,
    sha: &str,
) -> Result<BTreeMap<String, ChangeKind>, RepoError> {
    let out = git.output(
        &[
            "diff-tree",
            "--root",
            "--no-commit-id",
            "-r",
            "-M",
            "--name-status",
            "-z",
            sha,
        ],
        false,
    )?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法读取新提交的变更", &out),
        ));
    }
    parse_name_status_changes(&out.stdout)
}

fn parse_name_status_z(bytes: &[u8]) -> Result<Vec<String>, RepoError> {
    Ok(parse_name_status_changes(bytes)?.into_keys().collect())
}

fn parse_name_status_changes(bytes: &[u8]) -> Result<BTreeMap<String, ChangeKind>, RepoError> {
    let invalid_diff = || RepoError::new(1, "无法解析 git 文件差异");
    let mut changes = BTreeMap::new();
    let mut parts = bytes.split(|&b| b == 0).filter(|slice| !slice.is_empty());
    while let Some(status) = parts.next() {
        let first = parts.next().ok_or_else(invalid_diff)?;
        let path = if matches!(status[0], b'R' | b'C') {
            parts.next().ok_or_else(invalid_diff)?
        } else {
            first
        };
        let path = std::str::from_utf8(path)
            .map_err(|_| RepoError::new(1, "仓库包含非 UTF-8 路径，无法安全处理"))?;
        let kind = match status[0] {
            b'A' | b'C' => ChangeKind::Added,
            b'D' => ChangeKind::Deleted,
            b'R' => ChangeKind::Renamed,
            b'U' => ChangeKind::Conflict,
            _ => ChangeKind::Modified,
        };
        changes.insert(path.to_owned(), kind);
    }
    Ok(changes)
}

fn read_head(git: &GitRepo) -> Result<String, RepoError> {
    let out = git.output(&["rev-parse", "--verify", "HEAD"], false)?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法读取新提交的哈希", &out),
        ));
    }
    Ok(stdout_trimmed(&out))
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn is_current_path(path: &str) -> bool {
    path == ".current" || path.starts_with(".current/")
}

fn scan_plaintext_age_secrets(
    workspace: &Path,
    changes: &BTreeMap<String, ChangeKind>,
) -> Result<Vec<String>, RepoError> {
    let mut hits = Vec::new();
    for (rel, kind) in changes {
        if *kind == ChangeKind::Deleted {
            continue;
        }
        let full = workspace.join(rel);
        let metadata = match fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Err(RepoError::new(3, format!("无法检查文件 {rel}（权限不足）")));
            }
            Err(error) => {
                return Err(RepoError::new(1, format!("无法读取文件 {rel}: {error}")));
            }
        };
        if !metadata.is_file() {
            continue;
        }
        let file = match File::open(&full) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Err(RepoError::new(
                    3,
                    format!("无法读取文件 {rel} 进行私钥检查（权限不足）"),
                ));
            }
            Err(error) => {
                return Err(RepoError::new(1, format!("无法读取文件 {rel}: {error}")));
            }
        };
        if read_plaintext_age_secret(BufReader::new(file))
            .map_err(|error| RepoError::new(1, format!("无法读取文件 {rel}: {error}")))?
        {
            hits.push(rel.clone());
        }
    }
    Ok(hits)
}

fn read_plaintext_age_secret(mut reader: impl BufRead) -> io::Result<bool> {
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        if contains_plaintext_age_secret(&line) {
            return Ok(true);
        }
        line.clear();
    }
    Ok(false)
}

pub(super) fn contains_plaintext_age_secret(line: &[u8]) -> bool {
    let mut rest = line;
    while let Some(pos) = rest
        .windows(AGE_SECRET_PREFIX.len())
        .position(|window| window == AGE_SECRET_PREFIX)
    {
        let mut after = &rest[pos + AGE_SECRET_PREFIX.len()..];
        if let Some(stripped) = after.strip_prefix(b"PQ-") {
            after = stripped;
        }
        if let Some(body) = after.strip_prefix(b"1") {
            let count = body.iter().take_while(|&&b| is_upper_bech32(b)).count();
            if count >= MIN_AGE_SECRET_BODY_LEN {
                return true;
            }
        }
        rest = &rest[pos + AGE_SECRET_PREFIX.len()..];
    }
    false
}

fn is_upper_bech32(b: u8) -> bool {
    matches!(b, b'0' | b'2'..=b'9' | b'A' | b'C'..=b'H' | b'J'..=b'N' | b'P'..=b'Z')
}

fn default_commit_message(paths: &[String]) -> String {
    match paths {
        [] => "dotm: update configuration".to_owned(),
        [only] => format!("dotm: update {}", clean(only)),
        [first, rest @ ..] if rest.len() == 1 => format!("dotm: update {} (+1 file)", clean(first)),
        [first, rest @ ..] => format!("dotm: update {} (+{} files)", clean(first), rest.len()),
    }
}

fn nonempty_message(value: &str) -> Result<String, &'static str> {
    if value.trim().is_empty() {
        Err("提交消息不能为空")
    } else {
        Ok(value.to_owned())
    }
}

fn stdout_trimmed(out: &ProcessOutput) -> String {
    String::from_utf8_lossy(&out.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

fn stdout_path(mut out: ProcessOutput) -> PathBuf {
    if out.stdout.last() == Some(&b'\n') {
        out.stdout.pop();
    }
    PathBuf::from(OsString::from_vec(out.stdout))
}

fn stderr_text(out: &ProcessOutput) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_owned()
}

fn format_git_failure(context: &str, out: &ProcessOutput) -> String {
    let stderr = stderr_text(out);
    if stderr.is_empty() {
        match out.status.code() {
            Some(code) => format!("{context}（退出码 {code}）"),
            None => format!("{context}（被信号中断）"),
        }
    } else {
        format!("{context}\n{stderr}")
    }
}

fn is_permission_denied(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("permission denied")
        || lower.contains("insufficient permission")
        || lower.contains("dubious ownership")
        || (lower.contains("unable to create") && lower.contains("permission"))
}

fn io_error(context: &str, error: io::Error) -> RepoError {
    let code = if error.kind() == io::ErrorKind::PermissionDenied {
        3
    } else {
        1
    };
    RepoError::new(code, format!("{context}: {error}"))
}

fn push_failure_code(stderr: &str) -> u8 {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("non-fast-forward")
        || lower.contains("fetch first")
        || lower.contains("[rejected]")
        || lower.contains("cannot lock ref")
        || (lower.contains("failed to push some refs")
            && (lower.contains("rejected") || lower.contains("stale")))
    {
        4
    } else {
        1
    }
}

fn write_row(stdout: &mut impl Write, ui: Output, label: &str, value: &str) -> io::Result<()> {
    writeln!(
        stdout,
        "  {}  {}",
        ui.paint(Tone::Muted, pad_right(label, 8)),
        clean(value)
    )
}

fn write_report(
    stdout: &mut impl Write,
    ui: Output,
    report: &PushReport,
    outcome: PushOutcome,
) -> io::Result<()> {
    let title = match outcome {
        PushOutcome::UpToDate if report.no_push => "无需提交",
        PushOutcome::UpToDate => "无需提交或推送",
        PushOutcome::PushOnly { .. } if report.dry_run => "预演推送",
        PushOutcome::PushOnly { .. } => "已推送",
        PushOutcome::Commit { .. } if report.dry_run => "预演提交",
        PushOutcome::Commit { .. } if report.pushed => "已提交并推送",
        PushOutcome::Commit { .. } => "已提交",
    };
    let mark = if report.dry_run && !report.up_to_date {
        ui.paint(Tone::Info, "·")
    } else {
        ui.paint(Tone::Good, "✓")
    };
    let workspace = report.workspace.as_deref().expect("successful workspace");
    writeln!(
        stdout,
        "{mark} {} {}",
        ui.heading(HeadingIcon::Summary, title),
        ui.paint(Tone::Muted, format!("· {}", clean(workspace))),
    )?;
    write_row(
        stdout,
        ui,
        "分支",
        report.branch.as_deref().expect("successful branch"),
    )?;
    if let Some(upstream) = &report.upstream {
        write_row(stdout, ui, "上游", upstream)?;
    }

    match outcome {
        PushOutcome::UpToDate => {}
        PushOutcome::PushOnly { ahead } if report.dry_run => {
            write_row(
                stdout,
                ui,
                "计划",
                &format!("将推送 {ahead} 个已有未推送提交"),
            )?;
        }
        PushOutcome::PushOnly { ahead } => {
            write_row(stdout, ui, "推送", &format!("{ahead} 个提交"))?;
        }
        PushOutcome::Commit { ahead_after } => {
            let message = report.message.as_deref().expect("commit message");
            if let Some(sha) = &report.commit_sha {
                write_row(stdout, ui, "提交", &format!("{} {message}", short_sha(sha)))?;
            } else {
                if report.no_push {
                    write_row(stdout, ui, "推送", "已跳过（--no-push）")?;
                }
                write_row(stdout, ui, "消息", message)?;
            }
            write_row(
                stdout,
                ui,
                "变更",
                &format!("{} 个文件", report.changes.len()),
            )?;
            if report.dry_run {
                for Change { path, kind } in report.changes.iter().take(MAX_DISPLAY_CHANGES) {
                    writeln!(
                        stdout,
                        "    {} {}",
                        ui.paint(kind.tone(), kind.symbol()),
                        clean(path)
                    )?;
                }
                if report.changes.len() > MAX_DISPLAY_CHANGES {
                    writeln!(
                        stdout,
                        "    {}",
                        ui.paint(
                            Tone::Muted,
                            format!(
                                "… 另有 {} 个文件",
                                report.changes.len() - MAX_DISPLAY_CHANGES
                            )
                        )
                    )?;
                }
            }
            if let Some(ahead) = ahead_after {
                if report.dry_run {
                    write_row(stdout, ui, "计划", &format!("提交后将推送 {ahead} 个提交"))?;
                } else {
                    write_row(stdout, ui, "推送", &format!("{ahead} 个提交"))?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use age::secrecy::ExposeSecret;

    #[test]
    fn default_commit_message_formats_counts() {
        assert_eq!(
            default_commit_message(&["hosts/lab.rb".to_owned()]),
            "dotm: update hosts/lab.rb"
        );
        assert_eq!(
            default_commit_message(&["a.rb".to_owned(), "b.rb".to_owned()]),
            "dotm: update a.rb (+1 file)"
        );
        assert_eq!(
            default_commit_message(&["a.rb".to_owned(), "b.rb".to_owned(), "c.rb".to_owned()]),
            "dotm: update a.rb (+2 files)"
        );
        assert_eq!(
            default_commit_message(&["dir/a\nb.rb".to_owned()]),
            "dotm: update dir/a\\nb.rb"
        );
    }

    #[test]
    fn detects_x25519_and_pq_age_secret_keys_only() {
        #[allow(deprecated)]
        let x25519 = age::x25519::Identity::generate();
        let x_line = format!("secret = \"{}\"\n", x25519.to_string().expose_secret());
        assert!(contains_plaintext_age_secret(x_line.as_bytes()));

        let pq = age::pq::Identity::generate();
        let pq_line = pq.to_string().expose_secret().to_owned();
        assert!(contains_plaintext_age_secret(pq_line.as_bytes()));

        let mixed = format!(
            "comment AGE-SECRET-KEY- example {}",
            x25519.to_string().expose_secret()
        );
        assert!(contains_plaintext_age_secret(mixed.as_bytes()));

        assert!(!contains_plaintext_age_secret(
            b"# AGE-SECRET-KEY- prefix docs\n"
        ));
        assert!(!contains_plaintext_age_secret(b"AGE-SECRET-KEY-1SHORT\n"));
        assert!(!contains_plaintext_age_secret(b"age-encryption.org/v1\n"));
        assert!(!contains_plaintext_age_secret(
            b"-----BEGIN AGE ENCRYPTED FILE-----\n"
        ));
    }

    #[test]
    fn parses_porcelain_z_entries_and_guards() {
        let input = b" M hosts/lab.rb\0?? features/new.rb\0R  new.rb\0old.rb\0AD gone.rb\0?? .current/age.txt\0";
        let changes = parse_porcelain_z(input, false).unwrap();
        assert_eq!(changes.len(), 3);
        assert_eq!(changes["hosts/lab.rb"], ChangeKind::Modified);
        assert_eq!(changes["features/new.rb"], ChangeKind::Added);
        assert_eq!(changes["new.rb"], ChangeKind::Renamed);

        let recreated = b"D  hosts/lab.rb\0?? hosts/lab.rb\0";
        let changes = parse_porcelain_z(recreated, false).unwrap();
        assert_eq!(changes["hosts/lab.rb"], ChangeKind::Modified);

        for conflict in [
            b"UU hosts/lab.rb\0".as_slice(),
            b"AA hosts/lab.rb\0".as_slice(),
            b"DD hosts/lab.rb\0".as_slice(),
        ] {
            let err = parse_porcelain_z(conflict, false).unwrap_err();
            assert_eq!(err.code, 4);
        }

        let tracked_current = b" M .current/config.toml\0";
        let err = parse_porcelain_z(tracked_current, false).unwrap_err();
        assert_eq!(err.code, 4);
    }

    #[test]
    fn parses_name_status_z_with_renames() {
        let input = b"M\0hosts/lab.rb\0R100\0old.rb\0new.rb\0A\0added.rb\0";
        let paths = parse_name_status_z(input).unwrap();
        assert_eq!(paths, vec!["added.rb", "hosts/lab.rb", "new.rb"]);
    }
}
