use std::env;
use std::io::{self, Seek, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::Args;
use dotm::config::{self, ConfigPaths, SYSTEM_WORKSPACE};
use dotm::daemon::{self, SOCKET_ACCESS_HINT};
use dotm::secrets::{management, workspace};
use dotm::state::StatePaths;
use nix::unistd::{geteuid, gethostname};
use serde::Serialize;

use crate::cli::{nonempty_without_dash, path_without_dash};
use crate::output::{self, Color, Output, Tone, clean, pad_right};
use crate::runtime::RuntimeContext;

mod scaffold;

#[derive(Args)]
pub(super) struct InitArgs {
    /// Git 仓库地址，或 --new 模式的本地目录
    #[arg(value_name = "URL-OR-PATH", value_parser = path_without_dash())]
    location: Option<PathBuf>,
    /// 克隆目标目录（默认为 /etc/dotm）
    #[arg(value_name = "PATH", value_parser = path_without_dash())]
    path: Option<PathBuf>,
    /// 在本地创建空工作区（默认当前目录）
    #[arg(long, conflicts_with_all = ["path", "aur_user", "identity"])]
    new: bool,
    /// 指定逻辑主机名（脚手架默认使用系统主机名）
    #[arg(long, value_name = "NAME", value_parser = nonempty_without_dash)]
    host: Option<String>,
    /// 预设本机 AUR 构建账号（写入 /etc/dotm/.current/config.toml）
    #[arg(long, value_name = "USER", value_parser = nonempty_without_dash)]
    aur_user: Option<String>,
    /// 导入工作区 age 私钥到 /etc/dotm/.current/age.txt
    #[arg(short, long, value_name = "PATH", value_parser = path_without_dash())]
    identity: Option<PathBuf>,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
}

#[derive(Default, Serialize)]
struct InitReport {
    schema_version: u8,
    command: &'static str,
    mode: Option<&'static str>,
    workspace: Option<String>,
    host: Option<String>,
    aur_user: Option<String>,
    recipient: Option<String>,
    repo_updated: bool,
    written_files: Vec<String>,
    exit_code: u8,
    errors: Vec<String>,
}

#[derive(Debug)]
struct Error(u8, String);

impl Error {
    fn usage(message: impl Into<String>) -> Self {
        Self(2, message.into())
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::AlreadyExists => 4,
            io::ErrorKind::PermissionDenied => 3,
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => 2,
            _ => 1,
        };
        Self(code, error.to_string())
    }
}

impl From<config::Error> for Error {
    fn from(error: config::Error) -> Self {
        Self(error.exit_code(), error.to_string())
    }
}

pub(super) fn run(args: &InitArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let mut report = InitReport {
        schema_version: 1,
        command: "init",
        ..InitReport::default()
    };
    if let Err(Error(code, error)) = initialize(args, &mut report) {
        report.exit_code = code;
        output::write_error(
            &mut io::stderr().lock(),
            if args.json { Color::Never } else { ctx.color },
            &error,
        )?;
        report.errors.push(error);
    }
    let mut stdout = io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut stdout, &report)?;
        writeln!(stdout)?;
    } else if report.exit_code == 0 {
        write_report(&mut stdout, args, &report, ctx)?;
    }
    Ok(report.exit_code)
}

fn initialize(args: &InitArgs, report: &mut InitReport) -> Result<(), Error> {
    if args.new || args.location.is_none() {
        if args.aur_user.is_some() || args.identity.is_some() {
            return Err(Error::usage(
                "--aur-user 和 --identity 只可用于从 Git 仓库克隆",
            ));
        }
        report.mode = Some("new");
        let target = absolute(args.location.as_deref(), Path::new("."))?;
        let host = args.host.clone().map_or_else(
            || {
                gethostname()
                    .map_err(io::Error::from)?
                    .into_string()
                    .map_err(|_| Error::usage("系统主机名不是 UTF-8，请用 --host 指定逻辑主机名"))
            },
            Ok,
        )?;
        if host.is_empty()
            || matches!(&*host, "." | "..")
            || host.contains('/')
            || host.chars().any(char::is_control)
        {
            return Err(Error::usage(
                "逻辑主机名不能为空，且不能包含路径分隔符或控制字符",
            ));
        }
        report.workspace = Some(target.to_string_lossy().into_owned());
        report.host = Some(host.clone());
        report.written_files = scaffold::create(&target, &host)?;
        report.workspace = Some(
            target
                .canonicalize()
                .unwrap_or(target)
                .to_string_lossy()
                .into_owned(),
        );
        return Ok(());
    }

    let url = args
        .location
        .as_deref()
        .and_then(Path::to_str)
        .filter(|value| is_git_url(value))
        .ok_or_else(|| Error::usage(
            "如需新建本地空工作区，请使用 dotm init --new <PATH>；如需克隆本地 Git 仓库，请使用 file://<绝对路径>",
        ))?;
    report.mode = Some("clone");
    let target = absolute(args.path.as_deref(), Path::new(SYSTEM_WORKSPACE))?;
    report.workspace = Some(target.to_string_lossy().into_owned());
    clone_workspace(args, url, &target, report)
}

fn is_git_url(value: &str) -> bool {
    if value.ends_with(".git") {
        return true;
    }
    if let Some((scheme, destination)) = value.split_once("://") {
        return scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
            && !destination.is_empty();
    }
    value.split_once(':').is_some_and(|(host, path)| {
        !host.is_empty()
            && !host.contains(['/', '\\'])
            && !path.is_empty()
            && !path.starts_with(':')
    })
}

fn absolute(path: Option<&Path>, default: &Path) -> io::Result<PathBuf> {
    let path = path.unwrap_or(default);
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(env::current_dir()?.join(path))
    }
}

fn clone_workspace(
    args: &InitArgs,
    url: &str,
    target: &Path,
    report: &mut InitReport,
) -> Result<(), Error> {
    let is_system = target == Path::new(SYSTEM_WORKSPACE);
    if is_system {
        daemon::init::check_system_workspace_empty(target)?;
    } else {
        daemon::init::check_custom_target_empty(target)?;
    }

    let identity_material = args
        .identity
        .as_deref()
        .map(management::read_explicit_raw)
        .transpose()?;
    if is_system {
        let staging = tempfile::Builder::new()
            .prefix("dotm-init-clone-")
            .tempdir()?;
        let clone_dir = staging.path().join("repo");
        run_git_clone(url, &clone_dir)?;
        if let Some((recipient, _)) = &identity_material {
            verify_cloned_recipient(&clone_dir, recipient)?;
        }
        if geteuid().is_root() {
            let mut tar_file = tempfile::tempfile()?;
            daemon::init::write_workspace_tar(&clone_dir, &mut tar_file)?;
            tar_file.rewind()?;
            daemon::init::install_system_workspace_from_tar(tar_file)?;
        } else if !daemon::client::try_init_workspace(&clone_dir)? {
            return Err(Error(
                3,
                format!("写入 {SYSTEM_WORKSPACE} 需要 root 权限；{SOCKET_ACCESS_HINT}"),
            ));
        }
    } else {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        run_git_clone(url, target)?;
        if let Some((recipient, _)) = &identity_material {
            verify_cloned_recipient(target, recipient)?;
        }
    }

    let paths = ConfigPaths::from_environment()?;
    let state = StatePaths::default();
    if !is_system {
        let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_owned());
        let repo = canonical.to_string_lossy().into_owned();
        paths.update(&state, "repo", Some(&repo))?;
        report.workspace = Some(repo);
        report.repo_updated = true;
    }
    if let Some(host) = &args.host {
        apply_machine_setting(&paths, &state, "host", host)?;
        report.host = Some(host.clone());
    }
    if let Some(aur_user) = &args.aur_user {
        apply_machine_setting(&paths, &state, "aur_user", aur_user)?;
        report.aur_user = Some(aur_user.clone());
    }
    if let Some((recipient, raw_key)) = &identity_material {
        report.recipient =
            Some(if geteuid().is_root() {
                daemon::init::install_system_identity(raw_key, Some(recipient))?
            } else {
                daemon::client::try_install_identity(raw_key, Some(recipient))?.ok_or_else(|| Error(
                3,
                format!("写入 /etc/dotm/.current/age.txt 需要 root 权限；{SOCKET_ACCESS_HINT}"),
            ))?
            });
    }
    Ok(())
}

fn write_report(
    stdout: &mut impl Write,
    args: &InitArgs,
    report: &InitReport,
    ctx: &RuntimeContext,
) -> io::Result<()> {
    let ui = Output::new(ctx.color, false);
    let workspace = report.workspace.as_deref().expect("initialized workspace");
    writeln!(
        stdout,
        "{} {} {}",
        ui.paint(Tone::Good, "✓"),
        ui.paint(Tone::Title, "初始化完成"),
        ui.paint(Tone::Muted, format!("· {}", clean(workspace))),
    )?;
    let mut row = |label: &str, value: &str| -> io::Result<()> {
        writeln!(
            stdout,
            "  {}  {}",
            ui.paint(Tone::Muted, pad_right(label, 8)),
            clean(value)
        )
    };
    if report.mode == Some("clone") {
        row(
            "仓库地址",
            &args
                .location
                .as_deref()
                .expect("clone URL")
                .to_string_lossy(),
        )?;
    }
    if report.repo_updated {
        row("repo", workspace)?;
    }
    if let Some(host) = &report.host {
        row("host", host)?;
    }
    if let Some(aur_user) = &report.aur_user {
        row("aur_user", aur_user)?;
    }
    if let Some(recipient) = &report.recipient {
        row("公钥", recipient)?;
    }
    for file in &report.written_files {
        row("创建", file)?;
    }
    if report.mode == Some("clone") && workspace == SYSTEM_WORKSPACE && !geteuid().is_root() {
        writeln!(
            stdout,
            "\n{}",
            ui.paint(
                Tone::Muted,
                "提示：如需在 /etc/dotm 内直接运行 git 命令，可执行 git config --global --add safe.directory /etc/dotm"
            )
        )?;
    }
    Ok(())
}

fn run_git_clone(url: &str, destination: &Path) -> Result<(), Error> {
    let stderr = io::stderr().as_fd().try_clone_to_owned()?;
    let status = Command::new("git")
        .arg("clone")
        .arg("--")
        .arg(url)
        .arg(destination)
        .stdout(Stdio::from(stderr))
        .status()
        .map_err(|error| io::Error::new(error.kind(), format!("无法执行 git clone: {error}")))?;
    if status.success() {
        return Ok(());
    }
    let message = match status.code() {
        Some(code) => format!("git clone 失败（退出码 {code}）"),
        None => "git clone 被信号中断".to_owned(),
    };
    Err(Error(1, message))
}

fn verify_cloned_recipient(workspace_dir: &Path, key_recipient: &str) -> Result<(), Error> {
    let public_key = workspace::optional_public(workspace_dir)?.ok_or_else(|| {
        Error::usage("仓库尚未包含 keys/dotm.pub；请先完成克隆后在仓库内运行 dotm secret key init 或 dotm secret key import")
    })?;
    if key_recipient != public_key {
        return Err(Error(
            4,
            format!("所选私钥公钥（{key_recipient}）与仓库公钥（{public_key}）不匹配"),
        ));
    }
    Ok(())
}

fn apply_machine_setting(
    paths: &ConfigPaths,
    state: &StatePaths,
    key: &str,
    value: &str,
) -> Result<(), Error> {
    if !daemon::client::try_config_update(key, Some(value))? {
        paths.update(state, key, Some(value))?;
    }
    Ok(())
}
