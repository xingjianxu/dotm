use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output as ProcessOutput, Stdio};

use clap::{Args, Subcommand};
use dotm::config::{self, ConfigPaths, SYSTEM_WORKSPACE, Workspace};
use serde::Serialize;

use crate::output::{self, Color, Output, Tone, clean, pad_right};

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

#[derive(Subcommand)]
pub(super) enum RepoCommand {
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
    /// 设置终端输出颜色
    #[arg(long, value_enum, default_value = "auto")]
    pub color: Color,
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

pub(super) fn run(command: RepoCommand) -> io::Result<u8> {
    match command {
        RepoCommand::Status(args) => sync::run_status(&args),
        RepoCommand::Pull(args) => sync::run_pull(&args),
        RepoCommand::Push(args) => run_push(&args),
    }
}

fn run_push(args: &PushArgs) -> io::Result<u8> {
    let mut stderr = io::stderr().lock();
    match execute_push(args) {
        Ok(report) => {
            write_report(&mut io::stdout().lock(), args.color, &report)?;
            Ok(0)
        }
        Err(error) => {
            output::write_error(&mut stderr, args.color, &error.message)?;
            Ok(error.code)
        }
    }
}

enum PushOutcome {
    NothingToCommit {
        workspace: PathBuf,
        branch: String,
        upstream: Option<String>,
        no_push: bool,
    },
    DryRunPushOnly {
        workspace: PathBuf,
        branch: String,
        upstream: String,
        ahead: usize,
    },
    PushedOnly {
        workspace: PathBuf,
        branch: String,
        upstream: String,
        ahead: usize,
    },
    DryRunCommit {
        workspace: PathBuf,
        branch: String,
        upstream: Option<String>,
        message: String,
        changes: BTreeMap<String, ChangeKind>,
        ahead_after: Option<usize>,
    },
    Committed {
        workspace: PathBuf,
        branch: String,
        upstream: Option<String>,
        short_sha: String,
        message: String,
        file_count: usize,
        pushed_commits: Option<usize>,
    },
}

fn execute_push(args: &PushArgs) -> Result<PushOutcome, RepoError> {
    let workspace = resolve_workspace()?.root;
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
        return shared.write_git(|| execute_push_in(args, &git));
    }
    execute_push_in(args, &git)
}

fn execute_push_in(args: &PushArgs, git: &GitRepo) -> Result<PushOutcome, RepoError> {
    let workspace = git.root.clone();
    check_no_in_progress_op(git)?;
    let branch = read_branch(git)?;
    let has_head = check_has_head(git)?;
    check_current_not_tracked(git)?;

    let upstream = if args.no_push {
        None
    } else {
        Some(read_upstream(git, &branch, has_head)?)
    };

    let changes = read_changes(git)?;
    let secret_paths = scan_plaintext_age_secrets(&workspace, &changes)?;
    if !secret_paths.is_empty() {
        return Err(RepoError::new(
            4,
            format!(
                "检测到疑似明文 age 私钥文件：{}，已拒绝自动提交。请将私钥移出工作区。如需备份，可用 dotm key export 在工作区外生成加密副本",
                secret_paths.join("、")
            ),
        ));
    }

    if changes.is_empty() {
        return handle_clean_workspace(git, args, workspace, branch, upstream);
    }

    let change_paths: Vec<String> = changes.keys().cloned().collect();
    let preview_message = args
        .message
        .clone()
        .unwrap_or_else(|| default_commit_message(&change_paths));

    if args.dry_run {
        return Ok(PushOutcome::DryRunCommit {
            workspace,
            branch,
            upstream: upstream.as_ref().map(|u| u.label.clone()),
            message: preview_message,
            changes,
            ahead_after: upstream.as_ref().map(|u| u.ahead + 1),
        });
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

    let staged_paths = read_staged_paths(git)?;
    if staged_paths.is_empty() {
        return handle_clean_workspace(git, args, workspace, branch, upstream);
    }

    let commit_message = args
        .message
        .clone()
        .unwrap_or_else(|| default_commit_message(&staged_paths));

    let commit_out = git.output(&["commit", "-m", &commit_message], true)?;
    if !commit_out.status.success() {
        let stderr = stderr_text(&commit_out);
        let code = if is_permission_denied(&stderr) { 3 } else { 1 };
        return Err(RepoError::new(
            code,
            format_git_failure("git commit 失败", &commit_out),
        ));
    }

    let short_sha = read_short_head(git)?;
    let pushed_commits = if let Some(ref upstream) = upstream {
        let push_out = git.push(&upstream.remote, &upstream.merge_ref)?;
        if !push_out.status.success() {
            let stderr = stderr_text(&push_out);
            let code = push_failure_code(&stderr);
            return Err(RepoError::new(
                code,
                format_git_failure(
                    &format!("git push 失败（本地提交 {short_sha} 已保留）"),
                    &push_out,
                ),
            ));
        }
        Some(upstream.ahead + 1)
    } else {
        None
    };

    Ok(PushOutcome::Committed {
        workspace,
        branch,
        upstream: upstream.map(|u| u.label),
        short_sha,
        message: commit_message,
        file_count: staged_paths.len(),
        pushed_commits,
    })
}

fn handle_clean_workspace(
    git: &GitRepo,
    args: &PushArgs,
    workspace: PathBuf,
    branch: String,
    upstream: Option<Upstream>,
) -> Result<PushOutcome, RepoError> {
    let Some(upstream) = upstream else {
        return Ok(PushOutcome::NothingToCommit {
            workspace,
            branch,
            upstream: None,
            no_push: args.no_push,
        });
    };
    if upstream.ahead == 0 {
        return Ok(PushOutcome::NothingToCommit {
            workspace,
            branch,
            upstream: Some(upstream.label),
            no_push: false,
        });
    }
    if args.dry_run {
        return Ok(PushOutcome::DryRunPushOnly {
            workspace,
            branch,
            upstream: upstream.label,
            ahead: upstream.ahead,
        });
    }
    let push_out = git.push(&upstream.remote, &upstream.merge_ref)?;
    if !push_out.status.success() {
        let stderr = stderr_text(&push_out);
        let code = push_failure_code(&stderr);
        return Err(RepoError::new(
            code,
            format_git_failure("git push 失败", &push_out),
        ));
    }
    Ok(PushOutcome::PushedOnly {
        workspace,
        branch,
        upstream: upstream.label,
        ahead: upstream.ahead,
    })
}

fn resolve_workspace() -> Result<Workspace, RepoError> {
    let paths = ConfigPaths::from_environment()
        .map_err(|error| RepoError::new(error.exit_code(), error.to_string()))?;
    let user = paths
        .load_user()
        .map_err(|error| RepoError::new(error.exit_code(), error.to_string()))?;
    let cwd = env::current_dir().map_err(|error| RepoError::new(1, error.to_string()))?;
    let workspace = user
        .workspace(&cwd)
        .map_err(|error| RepoError::new(error.exit_code(), error.to_string()))?
        .ok_or_else(|| {
            RepoError::new(
                config::Error::NoWorkspace.exit_code(),
                config::Error::NoWorkspace.to_string(),
            )
        })?;
    Ok(workspace)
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
    let out = git.output(&["diff", "--cached", "--name-status", "-z"], false)?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法读取暂存区变更", &out),
        ));
    }
    parse_name_status_z(&out.stdout)
}

fn parse_name_status_z(bytes: &[u8]) -> Result<Vec<String>, RepoError> {
    let mut paths = Vec::new();
    let mut parts = bytes.split(|&b| b == 0).filter(|slice| !slice.is_empty());
    while let Some(status_bytes) = parts.next() {
        let status = std::str::from_utf8(status_bytes)
            .map_err(|_| RepoError::new(1, "无法解析 git diff --cached 输出"))?;
        let Some(first) = parts.next() else {
            return Err(RepoError::new(1, "无法解析 git diff --cached 输出"));
        };
        let path_bytes = if status.starts_with('R') || status.starts_with('C') {
            parts
                .next()
                .ok_or_else(|| RepoError::new(1, "无法解析 git diff --cached 重命名条目"))?
        } else {
            first
        };
        let path = std::str::from_utf8(path_bytes)
            .map_err(|_| RepoError::new(1, "仓库包含非 UTF-8 路径，无法安全处理"))?
            .to_owned();
        paths.push(path);
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn read_short_head(git: &GitRepo) -> Result<String, RepoError> {
    let out = git.output(&["rev-parse", "--short", "HEAD"], false)?;
    if !out.status.success() {
        return Err(RepoError::new(
            1,
            format_git_failure("无法读取新提交的哈希", &out),
        ));
    }
    Ok(stdout_trimmed(&out))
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

fn write_report(stdout: &mut impl Write, color: Color, outcome: &PushOutcome) -> io::Result<()> {
    let ui = Output::new(color, false);
    match outcome {
        PushOutcome::NothingToCommit {
            workspace,
            branch,
            upstream,
            no_push,
        } => {
            let title = if *no_push {
                "无需提交"
            } else {
                "无需提交或推送"
            };
            writeln!(
                stdout,
                "{} {} {}",
                ui.paint(Tone::Good, "✓"),
                ui.paint(Tone::Title, title),
                ui.paint(
                    Tone::Muted,
                    format!("· {}", clean(&workspace.to_string_lossy()))
                ),
            )?;
            write_row(stdout, ui, "分支", branch)?;
            if let Some(upstream) = upstream {
                write_row(stdout, ui, "上游", upstream)?;
            }
        }
        PushOutcome::DryRunPushOnly {
            workspace,
            branch,
            upstream,
            ahead,
        } => {
            writeln!(
                stdout,
                "{} {} {}",
                ui.paint(Tone::Info, "·"),
                ui.paint(Tone::Title, "预演推送"),
                ui.paint(
                    Tone::Muted,
                    format!("· {}", clean(&workspace.to_string_lossy()))
                ),
            )?;
            write_row(stdout, ui, "分支", branch)?;
            write_row(stdout, ui, "上游", upstream)?;
            write_row(
                stdout,
                ui,
                "计划",
                &format!("将推送 {ahead} 个已有未推送提交"),
            )?;
        }
        PushOutcome::PushedOnly {
            workspace,
            branch,
            upstream,
            ahead,
        } => {
            writeln!(
                stdout,
                "{} {} {}",
                ui.paint(Tone::Good, "✓"),
                ui.paint(Tone::Title, "已推送"),
                ui.paint(
                    Tone::Muted,
                    format!("· {}", clean(&workspace.to_string_lossy()))
                ),
            )?;
            write_row(stdout, ui, "分支", branch)?;
            write_row(stdout, ui, "上游", upstream)?;
            write_row(stdout, ui, "推送", &format!("{ahead} 个提交"))?;
        }
        PushOutcome::DryRunCommit {
            workspace,
            branch,
            upstream,
            message,
            changes,
            ahead_after,
        } => {
            writeln!(
                stdout,
                "{} {} {}",
                ui.paint(Tone::Info, "·"),
                ui.paint(Tone::Title, "预演提交"),
                ui.paint(
                    Tone::Muted,
                    format!("· {}", clean(&workspace.to_string_lossy()))
                ),
            )?;
            write_row(stdout, ui, "分支", branch)?;
            match upstream {
                Some(upstream) => write_row(stdout, ui, "上游", upstream)?,
                None => write_row(stdout, ui, "推送", "已跳过（--no-push）")?,
            }
            write_row(stdout, ui, "消息", message)?;
            write_row(stdout, ui, "变更", &format!("{} 个文件", changes.len()))?;
            for (path, kind) in changes.iter().take(MAX_DISPLAY_CHANGES) {
                writeln!(
                    stdout,
                    "    {} {}",
                    ui.paint(kind.tone(), kind.symbol()),
                    clean(path)
                )?;
            }
            if changes.len() > MAX_DISPLAY_CHANGES {
                writeln!(
                    stdout,
                    "    {}",
                    ui.paint(
                        Tone::Muted,
                        format!("… 另有 {} 个文件", changes.len() - MAX_DISPLAY_CHANGES)
                    )
                )?;
            }
            if let Some(ahead) = ahead_after {
                write_row(stdout, ui, "计划", &format!("提交后将推送 {ahead} 个提交"))?;
            }
        }
        PushOutcome::Committed {
            workspace,
            branch,
            upstream,
            short_sha,
            message,
            file_count,
            pushed_commits,
        } => {
            let title = if pushed_commits.is_some() {
                "已提交并推送"
            } else {
                "已提交"
            };
            writeln!(
                stdout,
                "{} {} {}",
                ui.paint(Tone::Good, "✓"),
                ui.paint(Tone::Title, title),
                ui.paint(
                    Tone::Muted,
                    format!("· {}", clean(&workspace.to_string_lossy()))
                ),
            )?;
            write_row(stdout, ui, "分支", branch)?;
            if let Some(upstream) = upstream {
                write_row(stdout, ui, "上游", upstream)?;
            }
            write_row(stdout, ui, "提交", &format!("{short_sha} {message}"))?;
            write_row(stdout, ui, "变更", &format!("{file_count} 个文件"))?;
            if let Some(pushed) = pushed_commits {
                write_row(stdout, ui, "推送", &format!("{pushed} 个提交"))?;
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
