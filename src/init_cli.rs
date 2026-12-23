use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Args;
use dotm::config::{ConfigPaths, SYSTEM_WORKSPACE};
use dotm::daemon::{self, SOCKET_ACCESS_HINT};
use dotm::secrets::{management, workspace};
use dotm::state::StatePaths;
use nix::unistd::geteuid;

use crate::cli::{nonempty_without_dash, path_without_dash};
use crate::output::{self, Color, Output, Tone, clean, pad_right};

#[derive(Args)]
pub(super) struct InitArgs {
    /// 远程 Git 仓库地址
    #[arg(value_parser = nonempty_without_dash)]
    pub url: String,
    /// 本地目标目录（默认为 /etc/dotm）
    #[arg(value_parser = path_without_dash())]
    pub path: Option<PathBuf>,
    /// 预设本机逻辑主机名（写入 /etc/dotm/.current/config.toml）
    #[arg(long, value_name = "NAME", value_parser = nonempty_without_dash)]
    pub host: Option<String>,
    /// 预设本机 AUR 构建账号（写入 /etc/dotm/.current/config.toml）
    #[arg(long = "aur-user", value_name = "USER", value_parser = nonempty_without_dash)]
    pub aur_user: Option<String>,
    /// 导入工作区 age 私钥到 /etc/dotm/.current/age.txt
    #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
    pub identity: Option<PathBuf>,
    /// 设置终端输出颜色
    #[arg(long, value_enum, default_value = "auto")]
    pub color: Color,
}

pub(super) fn run(args: &InitArgs) -> io::Result<u8> {
    let mut stderr = io::stderr().lock();
    let target = match &args.path {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => env::current_dir()?.join(path),
        None => PathBuf::from(SYSTEM_WORKSPACE),
    };
    let is_system = target == Path::new(SYSTEM_WORKSPACE);

    if is_system {
        if let Err(error) = daemon::init::check_system_workspace_empty(&target) {
            output::write_error(&mut stderr, args.color, &error)?;
            return Ok(conflict_or_io_code(&error));
        }
    } else if let Err(error) = daemon::init::check_custom_target_empty(&target) {
        output::write_error(&mut stderr, args.color, &error)?;
        return Ok(conflict_or_io_code(&error));
    }

    let identity_material = if let Some(identity_path) = &args.identity {
        match management::read_explicit_raw(identity_path) {
            Ok(material) => Some(material),
            Err(error) => {
                output::write_error(&mut stderr, args.color, &error)?;
                return Ok(1);
            }
        }
    } else {
        None
    };

    let installed_path = if is_system {
        let staging = tempfile::Builder::new()
            .prefix("dotm-init-clone-")
            .tempdir()?;
        let clone_dir = staging.path().join("repo");
        if let Err(code) = run_git_clone(&args.url, &clone_dir, args.color, &mut stderr)? {
            return Ok(code);
        }
        if let Some((recipient, _)) = &identity_material
            && let Err(code) =
                verify_cloned_recipient(&clone_dir, recipient, args.color, &mut stderr)?
        {
            return Ok(code);
        }
        if geteuid().is_root() {
            let mut tar_file = tempfile::tempfile()?;
            daemon::init::write_workspace_tar(&clone_dir, &mut tar_file)?;
            use std::io::Seek;
            tar_file.seek(io::SeekFrom::Start(0))?;
            if let Err(error) = daemon::init::install_system_workspace_from_tar(tar_file) {
                output::write_error(&mut stderr, args.color, &error)?;
                return Ok(conflict_or_io_code(&error));
            }
        } else {
            match daemon::client::try_init_workspace(&clone_dir) {
                Ok(true) => {}
                Ok(false) => {
                    output::write_error(
                        &mut stderr,
                        args.color,
                        format!("写入 {SYSTEM_WORKSPACE} 需要 root 权限；{SOCKET_ACCESS_HINT}"),
                    )?;
                    return Ok(3);
                }
                Err(error) => {
                    output::write_error(&mut stderr, args.color, &error)?;
                    return Ok(conflict_or_io_code(&error));
                }
            }
        }
        target.clone()
    } else {
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        if let Err(code) = run_git_clone(&args.url, &target, args.color, &mut stderr)? {
            return Ok(code);
        }
        if let Some((recipient, _)) = &identity_material
            && let Err(code) = verify_cloned_recipient(&target, recipient, args.color, &mut stderr)?
        {
            return Ok(code);
        }
        target.clone()
    };

    let paths =
        ConfigPaths::from_environment().map_err(|error| io::Error::other(error.to_string()))?;
    let state = StatePaths::default();

    let mut updated_repo = false;
    if !is_system {
        let canonical = std::fs::canonicalize(&installed_path).unwrap_or(installed_path.clone());
        let repo_str = canonical.to_string_lossy().into_owned();
        if let Err(error) = paths.update(&state, "repo", Some(&repo_str)) {
            output::write_error(&mut stderr, args.color, &error)?;
            return Ok(error.exit_code());
        }
        updated_repo = true;
    }

    if let Some(host) = &args.host
        && let Err(code) =
            apply_machine_setting(&paths, &state, "host", host, args.color, &mut stderr)?
    {
        return Ok(code);
    }

    if let Some(aur_user) = &args.aur_user
        && let Err(code) = apply_machine_setting(
            &paths,
            &state,
            "aur_user",
            aur_user,
            args.color,
            &mut stderr,
        )?
    {
        return Ok(code);
    }

    let mut installed_recipient = None;
    if let Some((recipient, raw_key)) = &identity_material {
        if geteuid().is_root() {
            match daemon::init::install_system_identity(raw_key, Some(recipient)) {
                Ok(got) => installed_recipient = Some(got),
                Err(error) => {
                    output::write_error(&mut stderr, args.color, &error)?;
                    return Ok(conflict_or_io_code(&error));
                }
            }
        } else {
            match daemon::client::try_install_identity(raw_key, Some(recipient)) {
                Ok(Some(got)) => installed_recipient = Some(got),
                Ok(None) => {
                    output::write_error(
                        &mut stderr,
                        args.color,
                        format!(
                            "写入 /etc/dotm/.current/age.txt 需要 root 权限；{SOCKET_ACCESS_HINT}"
                        ),
                    )?;
                    return Ok(3);
                }
                Err(error) => {
                    output::write_error(&mut stderr, args.color, &error)?;
                    return Ok(conflict_or_io_code(&error));
                }
            }
        }
    }

    let ui = Output::new(args.color, false);
    let mut stdout = io::stdout().lock();
    writeln!(
        stdout,
        "{} {} {}",
        ui.paint(Tone::Good, "✓"),
        ui.paint(Tone::Title, "初始化完成"),
        ui.paint(
            Tone::Muted,
            format!("· {}", clean(&installed_path.to_string_lossy()))
        ),
    )?;
    let write_row = |stdout: &mut io::StdoutLock<'_>, label: &str, value: &str| -> io::Result<()> {
        writeln!(
            stdout,
            "  {}  {}",
            ui.paint(Tone::Muted, pad_right(label, 8)),
            clean(value)
        )
    };
    write_row(&mut stdout, "仓库地址", &args.url)?;
    if updated_repo {
        write_row(&mut stdout, "repo", &installed_path.to_string_lossy())?;
    }
    if let Some(host) = &args.host {
        write_row(&mut stdout, "host", host)?;
    }
    if let Some(aur_user) = &args.aur_user {
        write_row(&mut stdout, "aur_user", aur_user)?;
    }
    if let Some(recipient) = &installed_recipient {
        write_row(&mut stdout, "公钥", recipient)?;
    }
    if is_system && !geteuid().is_root() {
        writeln!(
            stdout,
            "\n{}",
            ui.paint(
                Tone::Muted,
                "提示：如需在 /etc/dotm 内直接运行 git 命令，可执行 git config --global --add safe.directory /etc/dotm"
            )
        )?;
    }
    Ok(0)
}

fn run_git_clone(
    url: &str,
    destination: &Path,
    color: Color,
    stderr: &mut impl Write,
) -> io::Result<Result<(), u8>> {
    let status = Command::new("git")
        .arg("clone")
        .arg("--")
        .arg(url)
        .arg(destination)
        .status()
        .map_err(|error| io::Error::new(error.kind(), format!("无法执行 git clone: {error}")))?;
    if !status.success() {
        let message = match status.code() {
            Some(code) => format!("git clone 失败（退出码 {code}）"),
            None => "git clone 被信号中断".to_owned(),
        };
        output::write_error(stderr, color, message)?;
        return Ok(Err(1));
    }
    Ok(Ok(()))
}

fn verify_cloned_recipient(
    workspace_dir: &Path,
    key_recipient: &str,
    color: Color,
    stderr: &mut impl Write,
) -> io::Result<Result<(), u8>> {
    let public_key = match workspace::optional_public(workspace_dir) {
        Ok(Some(key)) => key,
        Ok(None) => {
            output::write_error(
                stderr,
                color,
                "仓库尚未包含 keys/dotm.pub；请先完成克隆后在仓库内运行 dotm key init 或 dotm key import",
            )?;
            return Ok(Err(2));
        }
        Err(error) => {
            output::write_error(stderr, color, &error)?;
            return Ok(Err(1));
        }
    };
    if key_recipient != public_key {
        output::write_error(
            stderr,
            color,
            format!("所选私钥公钥（{key_recipient}）与仓库公钥（{public_key}）不匹配"),
        )?;
        return Ok(Err(4));
    }
    Ok(Ok(()))
}

fn apply_machine_setting(
    paths: &ConfigPaths,
    state: &StatePaths,
    key: &str,
    value: &str,
    color: Color,
    stderr: &mut impl Write,
) -> io::Result<Result<(), u8>> {
    let result = match daemon::client::try_config_update(key, Some(value)) {
        Ok(true) => Ok(()),
        Ok(false) => paths.update(state, key, Some(value)),
        Err(error) => Err(error),
    };
    match result {
        Ok(()) => Ok(Ok(())),
        Err(error) => {
            output::write_error(stderr, color, &error)?;
            Ok(Err(error.exit_code()))
        }
    }
}

fn conflict_or_io_code(error: &io::Error) -> u8 {
    match error.kind() {
        io::ErrorKind::AlreadyExists => 4,
        io::ErrorKind::PermissionDenied => 3,
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => 2,
        _ => 1,
    }
}
