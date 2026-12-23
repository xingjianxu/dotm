use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use clap::Args;
use dotm::config::WorkspaceSource;
use serde::{Serialize, Serializer};

use super::{
    Change, EXCLUDE_CURRENT_PATHSPEC, GitRepo, MAX_DISPLAY_CHANGES, ProcessOutput, RepoError,
    check_current_not_tracked, check_toplevel, current_is_tracked, format_git_failure,
    in_progress_markers, io_error, is_current_path, is_permission_denied, parse_ahead_behind,
    parse_name_status_z, permissions, read_git_changes, read_plaintext_age_secret,
    read_staged_paths, report_changes, resolve_workspace, scan_plaintext_age_secrets, short_sha,
    stderr_text, stdout_trimmed, write_row,
};
use crate::output::{self, HeadingIcon, Output, Tone, clean};
use crate::runtime::RuntimeContext;

#[derive(Args)]
pub(crate) struct StatusArgs {
    /// 获取当前分支的上游更新后再报告状态
    #[arg(long)]
    fetch: bool,
    #[command(flatten)]
    output: ReportArgs,
}

#[derive(Args)]
pub(crate) struct PullArgs {
    /// 本地与上游分叉时变基本地提交
    #[arg(long)]
    rebase: bool,
    /// 获取上游更新并预览，保留工作树、索引及 HEAD
    #[arg(long)]
    dry_run: bool,
    #[command(flatten)]
    output: ReportArgs,
}

#[derive(Args)]
struct ReportArgs {
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct StatusReport {
    #[serde(serialize_with = "serialize_path")]
    workspace: PathBuf,
    workspace_source: &'static str,
    branch: Option<String>,
    detached: bool,
    head: Option<String>,
    upstream: Option<String>,
    ahead: Option<usize>,
    behind: Option<usize>,
    changes: Vec<Change>,
    in_progress: Vec<&'static str>,
    current_tracked: bool,
    plaintext_age_secret_paths: Vec<String>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
struct PullReport {
    #[serde(serialize_with = "serialize_path")]
    workspace: PathBuf,
    branch: String,
    upstream: String,
    old_sha: String,
    new_sha: Option<String>,
    ahead: usize,
    behind: usize,
    can_fast_forward: bool,
    commits: usize,
    changes: Vec<String>,
    affected_hosts: Vec<String>,
    dry_run: bool,
    rebase: bool,
    updated: bool,
}

struct UpstreamRef {
    label: String,
    remote: String,
    branch_ref: String,
}

fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.to_string_lossy())
}

pub(super) fn run_status(args: &StatusArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    report(
        &args.output,
        ctx,
        "repo_status",
        execute_status(args, ctx),
        write_status,
    )
}

pub(super) fn run_pull(args: &PullArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    report(
        &args.output,
        ctx,
        "repo_pull",
        execute_pull(args, ctx),
        write_pull,
    )
}

fn report<T: Serialize>(
    args: &ReportArgs,
    ctx: &RuntimeContext,
    command: &str,
    result: Result<T, RepoError>,
    write: impl FnOnce(&mut io::StdoutLock<'_>, Output, &T) -> io::Result<()>,
) -> io::Result<u8> {
    match result {
        Ok(report) => {
            let mut stdout = io::stdout().lock();
            if args.json {
                #[derive(Serialize)]
                struct Report<'a, T> {
                    schema_version: u8,
                    command: &'a str,
                    exit_code: u8,
                    #[serde(flatten)]
                    report: T,
                }
                serde_json::to_writer(
                    &mut stdout,
                    &Report {
                        schema_version: 1,
                        command,
                        exit_code: 0,
                        report,
                    },
                )?;
                writeln!(stdout)?;
            } else {
                write(
                    &mut stdout,
                    Output::new(ctx.color, false).with_icons(ctx.icons),
                    &report,
                )?;
            }
            Ok(0)
        }
        Err(error) => {
            if args.json {
                let mut stdout = io::stdout().lock();
                serde_json::to_writer(
                    &mut stdout,
                    &serde_json::json!({
                        "schema_version": 1,
                        "command": command,
                        "exit_code": error.code,
                        "error": error.message,
                    }),
                )?;
                writeln!(stdout)?;
            } else {
                output::write_error(&mut io::stderr().lock(), ctx.color, &error.message)?;
            }
            Ok(error.code)
        }
    }
}

fn execute_status(args: &StatusArgs, ctx: &RuntimeContext) -> Result<StatusReport, RepoError> {
    let workspace = resolve_workspace(ctx)?;
    let git = GitRepo::new(workspace.root);
    let _lock = lock(&git.root, args.fetch, false)?;
    check_root(&git)?;
    let branch = branch(&git)?;
    let head = commit(&git, "HEAD^{commit}")?;
    let upstream = match &branch {
        Some(branch) => upstream(&git, branch)?,
        None => None,
    };
    let compared = if args.fetch {
        let upstream = upstream.as_ref().ok_or_else(|| no_upstream(&branch))?;
        let shared = permissions::SharedWorkspace::new(&git)?;
        Some(fetch(&git, upstream, shared.as_ref())?)
    } else if upstream.is_some() {
        commit(&git, "@{upstream}^{commit}")?
    } else {
        None
    };
    let (ahead, behind) = match (&head, &compared) {
        (Some(head), Some(compared)) => {
            let (ahead, behind) = divergence(&git, head, compared)?;
            (Some(ahead), Some(behind))
        }
        _ => (None, None),
    };
    let changes = read_git_changes(&git, true)?;
    let mut plaintext_age_secret_paths = scan_plaintext_age_secrets(&git.root, &changes)?;
    plaintext_age_secret_paths.extend(scan_staged_age_secrets(&git)?);
    plaintext_age_secret_paths.sort();
    plaintext_age_secret_paths.dedup();
    let current_tracked = current_is_tracked(&git)?
        || head
            .as_deref()
            .map(|head| tracks_current(&git, head))
            .transpose()?
            .unwrap_or(false);
    let in_progress = in_progress_markers(&git)?;
    let mut warnings = Vec::new();
    if current_tracked {
        warnings.push("仓库跟踪了保留目录 .current/".to_owned());
    }
    if !plaintext_age_secret_paths.is_empty() {
        warnings.push("检测到疑似明文 age 私钥".to_owned());
    }
    if upstream.is_some() && compared.is_none() {
        warnings.push("本地缺少上游跟踪引用，可使用 --fetch 刷新".to_owned());
    }

    Ok(StatusReport {
        workspace: git.root,
        workspace_source: match workspace.source {
            WorkspaceSource::CommandLine => "cli",
            WorkspaceSource::Environment => "environment",
            WorkspaceSource::CurrentDirectory => "cwd",
            WorkspaceSource::Config => "user_config",
            WorkspaceSource::Installed => "system",
        },
        detached: branch.is_none(),
        branch,
        head,
        upstream: upstream.map(|upstream| upstream.label),
        ahead,
        behind,
        changes: report_changes(changes),
        in_progress,
        current_tracked,
        plaintext_age_secret_paths,
        warnings,
    })
}

fn execute_pull(args: &PullArgs, ctx: &RuntimeContext) -> Result<PullReport, RepoError> {
    let git = GitRepo::new(resolve_workspace(ctx)?.root);
    let _lock = lock(&git.root, true, !args.dry_run)?;
    check_root(&git)?;
    if !in_progress_markers(&git)?.is_empty() {
        return Err(RepoError::new(
            4,
            "仓库存在未完成的合并、变基、拣选、撤销或二分查找，请先处理",
        ));
    }
    let branch = branch(&git)?;
    let upstream = branch
        .as_deref()
        .map(|branch| upstream(&git, branch))
        .transpose()?
        .flatten()
        .ok_or_else(|| no_upstream(&branch))?;
    let branch = branch.expect("upstream requires an attached branch");
    let old_sha = commit(&git, "HEAD^{commit}")?
        .ok_or_else(|| RepoError::new(4, "当前分支尚无提交，请先完成仓库初始化"))?;
    check_current_not_tracked(&git)?;
    verify_reserved_path(&git, &old_sha, "本地 HEAD")?;
    if !read_git_changes(&git, true)?.is_empty() {
        return Err(RepoError::new(
            4,
            "工作区有未提交改动，请先执行 dotm repo push 或手动处理",
        ));
    }

    let shared = permissions::SharedWorkspace::new(&git)?;
    let fetched = fetch(&git, &upstream, shared.as_ref())?;
    verify_reserved_path(&git, &fetched, "上游提交")?;
    let (ahead, behind) = divergence(&git, &old_sha, &fetched)?;
    let can_fast_forward = ahead == 0;
    let diverged = ahead != 0 && behind != 0;
    let mut changed_paths = if behind == 0 {
        Vec::new()
    } else {
        diff_paths(&git, &old_sha, &fetched)?
    };
    let mut checkout_paths: BTreeSet<_> = changed_paths.iter().cloned().collect();
    if diverged && args.rebase {
        checkout_paths.extend(verify_rebase_history(&git, &old_sha, &fetched)?);
    }
    if behind != 0 && (!diverged || args.rebase) {
        verify_ignored_paths(&git, &checkout_paths)?;
    }
    let mut new_sha = Some(old_sha.clone());

    if args.dry_run {
        if ahead == 0 && behind != 0 {
            new_sha = Some(fetched);
        } else if diverged {
            // Replaying local commits can conflict and can create new commit IDs.
            new_sha = None;
        }
    } else if behind != 0 {
        verify_before_update(&git, &branch, &old_sha)?;
        if diverged && !args.rebase {
            return Err(RepoError::new(
                4,
                "当前分支与上游分叉，请使用 dotm repo pull --rebase 或手动合并",
            ));
        }
        let checkout_snapshot = shared
            .as_ref()
            .map(permissions::SharedWorkspace::checkout_snapshot)
            .transpose()?;
        let updated = if diverged {
            run_write(
                &git,
                &[
                    "rebase",
                    "--no-autostash",
                    "--no-update-refs",
                    "--no-rebase-merges",
                    "--no-autosquash",
                    &fetched,
                ],
                shared.as_ref(),
                false,
            )?
        } else {
            let merge_options = format!("branch.{branch}.mergeOptions=");
            run_write(
                &git,
                &[
                    "-c",
                    &merge_options,
                    "merge",
                    "--ff-only",
                    "--no-squash",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                    &fetched,
                ],
                shared.as_ref(),
                false,
            )?
        };
        if !updated.status.success() {
            if let (Some(shared), Some(snapshot)) = (&shared, &checkout_snapshot) {
                let conflicts = read_git_changes(&git, true)?;
                checkout_paths.extend(conflicts.into_keys());
                shared.repair_checkout(snapshot, checkout_paths.iter().map(String::as_str))?;
            }
            let context = if diverged {
                "git rebase 失败；如有冲突，请解决后继续，或运行 git rebase --abort"
            } else {
                "git merge --ff-only 失败"
            };
            let code = if is_permission_denied(&stderr_text(&updated)) {
                3
            } else if (diverged && !in_progress_markers(&git)?.is_empty())
                || stderr_text(&updated).contains("would be overwritten")
            {
                4
            } else {
                1
            };
            return Err(RepoError::new(code, format_git_failure(context, &updated)));
        }
        let current = commit(&git, "HEAD^{commit}")?
            .ok_or_else(|| RepoError::new(1, "无法读取同步后的 HEAD"))?;
        changed_paths = diff_paths(&git, &old_sha, &current)?;
        if let (Some(shared), Some(snapshot)) = (&shared, &checkout_snapshot) {
            checkout_paths.extend(changed_paths.iter().cloned());
            shared.repair_checkout(snapshot, checkout_paths.iter().map(String::as_str))?;
        }
        if !diverged && current != fetched {
            return Err(RepoError::new(
                1,
                "快进完成后 HEAD 与已获取的上游提交不一致",
            ));
        }
        new_sha = Some(current);
    }

    Ok(PullReport {
        updated: !args.dry_run && new_sha.as_ref() != Some(&old_sha),
        workspace: git.root,
        branch,
        upstream: upstream.label,
        old_sha,
        new_sha,
        ahead,
        behind,
        can_fast_forward,
        commits: behind,
        affected_hosts: affected_hosts(&changed_paths),
        changes: changed_paths,
        dry_run: args.dry_run,
        rebase: args.rebase,
    })
}

fn scan_staged_age_secrets(git: &GitRepo) -> Result<Vec<String>, RepoError> {
    let staged = read_staged_paths(git)?;
    if staged.iter().all(|path| is_current_path(path)) {
        return Ok(Vec::new());
    }
    let entries = git.output(
        &[
            "ls-files",
            "--stage",
            "-z",
            "--",
            ".",
            EXCLUDE_CURRENT_PATHSPEC,
        ],
        false,
    )?;
    let entries = checked(entries, "无法读取 Git 索引")?;
    let mut hits = Vec::new();
    for entry in entries
        .stdout
        .split(|&byte| byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let tab = entry
            .iter()
            .position(|&byte| byte == b'\t')
            .ok_or_else(|| RepoError::new(1, "无法解析 Git 索引条目"))?;
        let Ok(path) = std::str::from_utf8(&entry[tab + 1..]) else {
            // read_staged_paths reports a non-UTF-8 changed path before we get here.
            continue;
        };
        if staged
            .binary_search_by(|staged| staged.as_str().cmp(path))
            .is_err()
        {
            continue;
        }
        let mut fields = entry[..tab].split(|&byte| byte == b' ');
        let (Some(b"100644" | b"100755"), Some(id), Some(b"0"), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let id = std::str::from_utf8(id).map_err(|_| RepoError::new(1, "无法解析 Git blob ID"))?;
        if staged_blob_contains_age_secret(git, id, path)? {
            hits.push(path.to_owned());
        }
    }
    Ok(hits)
}

fn staged_blob_contains_age_secret(git: &GitRepo, id: &str, path: &str) -> Result<bool, RepoError> {
    let mut child = git
        .command(false)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["cat-file", "blob", id])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| io_error("无法读取 Git 暂存文件", error))?;
    // Consume the pipe even after a hit so Git can finish. Keep the contents
    // out of process arguments, error messages, and either output stream.
    let mut stream = BufReader::new(child.stdout.take().expect("piped stdout"));
    let found = read_plaintext_age_secret(&mut stream);
    let drained = io::copy(&mut stream, &mut io::sink());
    let status = child
        .wait()
        .map_err(|error| io_error("无法读取 Git 暂存文件", error))?;
    if !status.success() {
        return Err(RepoError::new(1, format!("无法读取 Git 暂存文件 {path}")));
    }
    drained.map_err(|error| io_error("无法读取 Git 暂存文件", error))?;
    found.map_err(|error| io_error("无法读取 Git 暂存文件", error))
}

fn check_root(git: &GitRepo) -> Result<(), RepoError> {
    let top = check_toplevel(git).map_err(|error| {
        if error.code == 2 {
            RepoError::new(4, error.message)
        } else {
            error
        }
    })?;
    if fs::canonicalize(&git.root).map_err(|error| io_error("无法解析工作区路径", error))?
        != fs::canonicalize(top).map_err(|error| io_error("无法解析 Git 仓库路径", error))?
    {
        return Err(RepoError::new(
            4,
            format!("工作区 {} 不是 Git 仓库根目录", git.root.display()),
        ));
    }
    Ok(())
}

pub(super) fn lock(workspace: &Path, exclusive: bool, recover: bool) -> Result<File, RepoError> {
    let result = if recover {
        dotm::secrets::workspace::lock(workspace)
    } else if exclusive {
        // Fetch changes Git metadata only. A preview must not recover a
        // previous writer's pending worktree transaction.
        (|| {
            let directory = File::open(workspace)?;
            directory.lock()?;
            if dotm::secrets::workspace::recovery_pending(workspace)? {
                return Err(io::Error::other("工作区有待恢复事务，请先运行 dotm build"));
            }
            Ok(directory)
        })()
    } else {
        dotm::bundle::lock_workspace_preview(workspace)
    };
    result.map_err(|error| io_error("无法锁定工作区", error))
}

fn branch(git: &GitRepo) -> Result<Option<String>, RepoError> {
    let out = git.output(&["symbolic-ref", "--quiet", "HEAD"], false)?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    let branch = stdout_trimmed(&checked(out, "无法读取当前 Git 分支")?);
    Ok(Some(
        branch
            .strip_prefix("refs/heads/")
            .ok_or_else(|| RepoError::new(4, "HEAD 没有指向普通 Git 分支"))?
            .to_owned(),
    ))
}

fn commit(git: &GitRepo, reference: &str) -> Result<Option<String>, RepoError> {
    let out = git.output(&["rev-parse", "--verify", "--quiet", reference], false)?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    Ok(Some(stdout_trimmed(&checked(out, "无法解析 Git 提交")?)))
}

fn upstream(git: &GitRepo, branch: &str) -> Result<Option<UpstreamRef>, RepoError> {
    let Some(remote) = branch_setting(git, branch, "remote")? else {
        return Ok(None);
    };
    let Some(branch_ref) = branch_setting(git, branch, "merge")? else {
        return Ok(None);
    };
    if !branch_ref.starts_with("refs/heads/")
        || !git
            .output(&["check-ref-format", &branch_ref], false)?
            .status
            .success()
    {
        return Err(RepoError::new(4, "上游配置必须指向有效的 Git 分支"));
    }

    // Git knows the remote's configured refspec, which need not map the
    // branch to refs/remotes/<remote>/<branch>.
    let local_branch = format!("refs/heads/{branch}");
    let out = git.output(
        &["for-each-ref", "--format=%(upstream:short)", &local_branch],
        false,
    )?;
    let label = stdout_trimmed(&checked(out, "无法读取上游跟踪分支")?);
    let label = if label.is_empty() {
        let short = branch_ref.trim_start_matches("refs/heads/");
        if remote == "." {
            short.to_owned()
        } else {
            format!("{remote}/{short}")
        }
    } else {
        label
    };
    Ok(Some(UpstreamRef {
        label,
        remote,
        branch_ref,
    }))
}

fn branch_setting(git: &GitRepo, branch: &str, name: &str) -> Result<Option<String>, RepoError> {
    let key = format!("branch.{branch}.{name}");
    let out = git.output(&["config", "--null", "--get-all", &key], false)?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    let out = checked(out, "无法读取 Git 上游配置")?;
    let value = out.stdout.strip_suffix(&[0]).unwrap_or(&out.stdout);
    let value =
        std::str::from_utf8(value).map_err(|_| RepoError::new(4, "上游设置必须是 UTF-8"))?;
    if value.is_empty() || value.contains(['\0', '\n', '\r']) {
        return Err(RepoError::new(
            4,
            format!("Git 上游配置 {key} 必须有一个值"),
        ));
    }
    Ok(Some(value.to_owned()))
}

fn no_upstream(branch: &Option<String>) -> RepoError {
    match branch {
        Some(branch) => RepoError::new(
            4,
            format!(
                "当前分支 {branch} 未配置上游，请先运行 git branch --set-upstream-to <上游分支>"
            ),
        ),
        None => RepoError::new(4, "当前工作区处于游离 HEAD 状态，请先切换到目标分支"),
    }
}

fn fetch(
    git: &GitRepo,
    upstream: &UpstreamRef,
    shared: Option<&permissions::SharedWorkspace>,
) -> Result<String, RepoError> {
    let result = run_write(
        git,
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--",
            &upstream.remote,
            &upstream.branch_ref,
        ],
        shared,
        true,
    )?;
    if !result.status.success() {
        // SSH and HTTP authentication errors belong to transport failures.
        let stderr = stderr_text(&result);
        let code = if is_permission_denied(&stderr)
            && !(stderr.contains("Permission denied (") || stderr.contains("publickey"))
        {
            3
        } else {
            1
        };
        return Err(RepoError::new(
            code,
            format_git_failure("git fetch 失败", &result),
        ));
    }
    commit(git, "FETCH_HEAD^{commit}")?
        .ok_or_else(|| RepoError::new(1, "git fetch 未返回当前上游分支的提交"))
}

fn run_write(
    git: &GitRepo,
    args: &[&str],
    shared: Option<&permissions::SharedWorkspace>,
    inherit_stdin: bool,
) -> Result<ProcessOutput, RepoError> {
    let mut command = git.command(true);
    command
        .env("LC_ALL", "C")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
        ])
        .args(args);
    if inherit_stdin {
        command.stdin(Stdio::inherit());
    }
    let mut run = || {
        command
            .output()
            .map_err(|error| io_error("无法执行 Git", error))
    };
    match shared {
        Some(shared) => shared.write_git(run),
        None => run(),
    }
}

fn checked(out: ProcessOutput, context: &str) -> Result<ProcessOutput, RepoError> {
    if out.status.success() {
        return Ok(out);
    }
    let code = if is_permission_denied(&stderr_text(&out)) {
        3
    } else {
        1
    };
    Err(RepoError::new(code, format_git_failure(context, &out)))
}

fn tracks_current(git: &GitRepo, commit: &str) -> Result<bool, RepoError> {
    let out = git.output(&["ls-tree", "-z", commit, "--", ".current"], false)?;
    Ok(!checked(out, "无法检查提交的 .current/ 状态")?
        .stdout
        .is_empty())
}

fn verify_reserved_path(git: &GitRepo, commit: &str, description: &str) -> Result<(), RepoError> {
    if tracks_current(git, commit)? {
        Err(RepoError::new(
            4,
            format!("{description}跟踪了保留目录 .current/，无法拉取"),
        ))
    } else {
        Ok(())
    }
}

fn verify_before_update(
    git: &GitRepo,
    expected_branch: &str,
    old_sha: &str,
) -> Result<(), RepoError> {
    if branch(git)?.as_deref() != Some(expected_branch)
        || commit(git, "HEAD^{commit}")?.as_deref() != Some(old_sha)
        || !in_progress_markers(git)?.is_empty()
        || !read_git_changes(git, true)?.is_empty()
    {
        return Err(RepoError::new(
            4,
            "获取上游期间本地仓库状态发生变化，请确认后重试",
        ));
    }
    check_current_not_tracked(git)
}

fn verify_rebase_history(
    git: &GitRepo,
    head: &str,
    fetched: &str,
) -> Result<Vec<String>, RepoError> {
    let base = git.output(&["merge-base", head, fetched], false)?;
    if base.status.code() == Some(1) {
        return Err(RepoError::new(4, "本地与上游没有共同祖先，无法自动变基"));
    }
    checked(base, "无法确定本地与上游的共同祖先")?;
    let range = format!("{fetched}..{head}");
    let out = git.output(
        &[
            "rev-list",
            "--full-history",
            "--max-count=1",
            &range,
            "--",
            ".current",
        ],
        false,
    )?;
    if !checked(out, "无法检查待变基的 Git 历史")?.stdout.is_empty() {
        return Err(RepoError::new(
            4,
            "待变基的提交改动过保留目录 .current/，请手动处理",
        ));
    }
    let out = git.output(
        &[
            "log",
            "--format=",
            "--name-only",
            "--full-history",
            "--no-renames",
            "-z",
            &range,
            "--",
        ],
        false,
    )?;
    split_paths(&checked(out, "无法列出待变基的文件")?.stdout)
}

fn verify_ignored_paths(git: &GitRepo, checkout: &BTreeSet<String>) -> Result<(), RepoError> {
    if checkout.is_empty() {
        return Ok(());
    }
    let out = git.output(
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
            ".",
            EXCLUDE_CURRENT_PATHSPEC,
        ],
        false,
    )?;
    for ignored in split_paths(&checked(out, "无法检查被 Git 忽略的文件")?.stdout)? {
        let prefix = format!("{ignored}/");
        if Path::new(&ignored)
            .ancestors()
            .any(|ancestor| checkout.contains(ancestor.to_str().expect("validated UTF-8 path")))
            || checkout
                .range(prefix.clone()..)
                .next()
                .is_some_and(|path| path.starts_with(&prefix))
        {
            return Err(RepoError::new(
                4,
                format!("拉取可能覆盖被 Git 忽略的文件 {ignored}，请先移开该文件"),
            ));
        }
    }
    Ok(())
}

fn split_paths(bytes: &[u8]) -> Result<Vec<String>, RepoError> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| {
            std::str::from_utf8(bytes)
                .map(str::to_owned)
                .map_err(|_| RepoError::new(1, "仓库包含非 UTF-8 路径，无法安全处理"))
        })
        .collect()
}

fn divergence(git: &GitRepo, head: &str, compared: &str) -> Result<(usize, usize), RepoError> {
    let range = format!("{compared}...{head}");
    let out = git.output(&["rev-list", "--left-right", "--count", &range], false)?;
    let (behind, ahead) = parse_ahead_behind(&stdout_trimmed(&checked(
        out,
        "无法比较本地与上游提交差异",
    )?))?;
    Ok((ahead, behind))
}

fn diff_paths(git: &GitRepo, from: &str, to: &str) -> Result<Vec<String>, RepoError> {
    let out = git.output(
        &[
            "diff",
            "--name-status",
            "--no-renames",
            "-z",
            from,
            to,
            "--",
        ],
        false,
    )?;
    parse_name_status_z(&checked(out, "无法读取拉取文件差异")?.stdout)
}

fn affected_hosts(paths: &[String]) -> Vec<String> {
    let mut hosts = Vec::new();
    for path in paths {
        let Some(entry) = path.strip_prefix("hosts/") else {
            continue;
        };
        if let Some((host, _)) = entry.split_once('/') {
            hosts.push(host.to_owned());
        } else if let Some(host) = entry.strip_suffix(".rb") {
            hosts.push(host.to_owned());
        }
    }
    hosts.sort();
    hosts.dedup();
    hosts
}

fn write_status(
    stdout: &mut io::StdoutLock<'_>,
    ui: Output,
    report: &StatusReport,
) -> io::Result<()> {
    write_title(stdout, ui, "配置仓库状态", &report.workspace)?;
    let branch = match (&report.branch, &report.head) {
        (Some(branch), _) => branch.clone(),
        (None, Some(sha)) => format!("游离 HEAD ({})", short_sha(sha)),
        (None, None) => "无 HEAD".to_owned(),
    };
    write_row(stdout, ui, "分支", &branch)?;
    let source = match report.workspace_source {
        "cli" => "命令行 --workspace",
        "environment" => "环境变量 DOTM_WORKSPACE",
        "cwd" => "当前工作区",
        "user_config" => "用户配置 repo",
        _ => "系统工作区",
    };
    write_row(stdout, ui, "来源", source)?;
    let upstream = match (&report.upstream, report.ahead, report.behind) {
        (Some(upstream), Some(ahead), Some(behind)) => {
            format!("{upstream}（领先 {ahead}，落后 {behind}）")
        }
        (Some(upstream), _, _) => upstream.clone(),
        (None, _, _) => "未设置".to_owned(),
    };
    write_row(stdout, ui, "上游", &upstream)?;
    if !report.in_progress.is_empty() {
        write_row(stdout, ui, "进行中", &report.in_progress.join("、"))?;
    }
    write_row(
        stdout,
        ui,
        "变更",
        &format!("{} 个文件", report.changes.len()),
    )?;
    for file in report.changes.iter().take(MAX_DISPLAY_CHANGES) {
        writeln!(
            stdout,
            "    {} {}",
            ui.paint(file.kind.tone(), file.kind.symbol()),
            clean(&file.path)
        )?;
    }
    write_omitted(stdout, ui, report.changes.len())?;
    for warning in &report.warnings {
        writeln!(stdout, "  {} {}", ui.paint(Tone::Warn, "!"), clean(warning))?;
    }
    if !report.plaintext_age_secret_paths.is_empty() {
        write_row(
            stdout,
            ui,
            "疑似路径",
            &report.plaintext_age_secret_paths.join("、"),
        )?;
    }
    Ok(())
}

fn write_pull(stdout: &mut io::StdoutLock<'_>, ui: Output, report: &PullReport) -> io::Result<()> {
    let title = if report.dry_run {
        "预演拉取"
    } else if report.updated {
        "已更新配置仓库"
    } else {
        "无需拉取"
    };
    write_title(stdout, ui, title, &report.workspace)?;
    write_row(stdout, ui, "分支", &report.branch)?;
    write_row(stdout, ui, "上游", &report.upstream)?;
    let new_sha = report.new_sha.as_deref().map(short_sha).unwrap_or("待变基");
    write_row(
        stdout,
        ui,
        "提交",
        &format!(
            "{} → {new_sha}（上游 {} 个新提交）",
            short_sha(&report.old_sha),
            report.commits
        ),
    )?;
    if report.ahead != 0 && report.behind != 0 {
        write_row(
            stdout,
            ui,
            "变基",
            "本地与上游分叉，需要 --rebase 或手动合并",
        )?;
    }
    write_row(
        stdout,
        ui,
        "变更",
        &format!("{} 个文件", report.changes.len()),
    )?;
    for path in report.changes.iter().take(MAX_DISPLAY_CHANGES) {
        writeln!(stdout, "    {}", clean(path))?;
    }
    write_omitted(stdout, ui, report.changes.len())?;
    if !report.affected_hosts.is_empty() {
        write_row(stdout, ui, "受影响主机", &report.affected_hosts.join("、"))?;
    }
    if report.updated {
        writeln!(stdout, "  可执行 dotm plan 预览本机或远程变更")?;
    }
    Ok(())
}

fn write_title(stdout: &mut impl Write, ui: Output, title: &str, path: &Path) -> io::Result<()> {
    writeln!(
        stdout,
        "{} {}",
        ui.heading(HeadingIcon::Summary, title),
        ui.paint(Tone::Muted, format!("· {}", clean(&path.to_string_lossy()))),
    )
}

fn write_omitted(stdout: &mut impl Write, ui: Output, count: usize) -> io::Result<()> {
    if count > MAX_DISPLAY_CHANGES {
        writeln!(
            stdout,
            "    {}",
            ui.paint(
                Tone::Muted,
                format!("… 另有 {} 个文件", count - MAX_DISPLAY_CHANGES)
            ),
        )?;
    }
    Ok(())
}
