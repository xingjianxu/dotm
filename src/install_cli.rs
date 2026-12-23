use std::io;
use std::path::PathBuf;

use clap::{Args, Subcommand};

use crate::cli::{nonempty_without_dash, path_without_dash, single_host};
use crate::runtime::RuntimeContext;

mod build_image;
mod generate;
mod repository;
mod write_image;

#[derive(Subcommand)]
pub(super) enum InstallerCommand {
    /// 根据主机的磁盘和配置声明构建安装器
    Script(InstallArgs),
    /// 构建裸盘镜像或通过 SSH 写入镜像
    #[command(subcommand)]
    Image(InstallerImageCommand),
}

#[derive(Subcommand)]
pub(super) enum InstallerImageCommand {
    /// 构建可直接 dd 写入新系统硬盘的裸盘镜像（首次启动通过 systemd-repart 扩容）
    Build(BuildImageArgs),
    /// 通过 SSH 将裸盘镜像写入救援环境中的整块磁盘
    Write(write_image::WriteImageArgs),
}

#[derive(Args)]
pub(super) struct InstallArgs {
    /// 选择要构建安装器的逻辑主机名
    #[arg(short = 'H', long, value_name = "NAME", allow_hyphen_values = true, value_parser = single_host)]
    host: String,
    /// 指定输出路径（默认为 install-<name>.sh）
    #[arg(short = 'o', long, value_name = "FILE", value_parser = path_without_dash())]
    output: Option<PathBuf>,
    /// 打包离线安装资源
    #[arg(long)]
    offline: bool,
    /// 指定 pacman 官方镜像源地址（默认 TUNA 镜像源）
    #[arg(long, value_name = "URL", value_parser = nonempty_without_dash)]
    mirror: Option<String>,
    /// 不将工作区私钥嵌入安装器
    #[arg(long)]
    no_identities: bool,
    /// 指定用于嵌入安装器的 age 私钥文件（默认 /etc/dotm/.current/age.txt）
    #[arg(short = 'i', long, value_name = "PATH", value_parser = path_without_dash(), conflicts_with = "no_identities")]
    identity: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct BuildImageArgs {
    /// 选择要构建裸盘镜像的逻辑主机名
    #[arg(short = 'H', long, value_name = "NAME", allow_hyphen_values = true, value_parser = single_host)]
    host: String,
    /// 指定输出镜像路径（默认为 install-<name>.raw）
    #[arg(short = 'o', long, value_name = "FILE", value_parser = path_without_dash())]
    output: Option<PathBuf>,
    /// 指定 pacman 官方镜像源地址（默认 TUNA 镜像源）
    #[arg(long, value_name = "URL", value_parser = nonempty_without_dash)]
    mirror: Option<String>,
    /// 不将工作区私钥写入镜像
    #[arg(long)]
    no_identities: bool,
    /// 指定用于写入镜像的 age 私钥文件（默认 /etc/dotm/.current/age.txt）
    #[arg(short = 'i', long, value_name = "PATH", value_parser = path_without_dash(), conflicts_with = "no_identities")]
    identity: Option<PathBuf>,
}

pub(super) fn run(command: InstallerCommand, ctx: &RuntimeContext) -> io::Result<u8> {
    match command {
        InstallerCommand::Script(options) => generate::run(options, ctx),
        InstallerCommand::Image(InstallerImageCommand::Build(options)) => {
            build_image::run(options, ctx)
        }
        InstallerCommand::Image(InstallerImageCommand::Write(options)) => write_image::run(options),
    }
}

pub(super) fn serve_build_image(output: PathBuf) -> io::Result<u8> {
    build_image::serve(&output)
}

pub(super) fn valid_host_name(host: &str) -> bool {
    let mut bytes = host.bytes();
    host.len() <= 63
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}
