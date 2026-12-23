use std::io::{self, Write};
use std::path::PathBuf;

use clap::{Args, Subcommand};
use dotm::secrets::{management, workspace};

use crate::cli::path_without_dash;
use crate::runtime::RuntimeContext;

#[derive(Subcommand)]
pub(super) enum KeyCommand {
    /// 初始化工作区 age 密钥
    Init(KeyIdentity),
    /// 打印已验证的工作区公钥
    Public,
    /// 导入工作区 age 私钥
    Import {
        #[arg(value_parser = path_without_dash())]
        path: PathBuf,
        #[command(flatten)]
        destination: KeyIdentity,
    },
    /// 加密导出当前工作区 age 私钥
    Export {
        #[arg(value_parser = path_without_dash())]
        path: PathBuf,
        #[command(flatten)]
        source: KeyIdentity,
    },
    /// 轮换当前工作区 age 密钥
    Rotate(KeyIdentity),
}

#[derive(Args)]
pub(super) struct KeyIdentity {
    /// 指定 age 私钥文件（默认 /etc/dotm/.current/age.txt）
    #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
    identity: Option<PathBuf>,
}

pub(super) fn key(command: KeyCommand, ctx: &RuntimeContext) -> io::Result<u8> {
    let (workspace, _) = match crate::prepare_build(false, ctx) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error), ctx.color),
    };
    let mut stdout = io::stdout().lock();
    match command {
        KeyCommand::Init(options) => writeln!(
            stdout,
            "{}",
            management::init(&workspace, options.identity.as_deref())?
        )?,
        KeyCommand::Public => {
            let _lock = workspace::lock(&workspace)?;
            writeln!(stdout, "{}", management::verified_recipient(&workspace)?)?;
        }
        KeyCommand::Import { path, destination } => writeln!(
            stdout,
            "{}",
            management::import(&workspace, &path, destination.identity.as_deref())?
        )?,
        KeyCommand::Export { path, source } => {
            management::export(&workspace, &path, source.identity.as_deref())?;
        }
        KeyCommand::Rotate(options) => {
            writeln!(
                stdout,
                "{}",
                management::rotate(&workspace, options.identity.as_deref())?
            )?;
            crate::output::eprint_warning(
                ctx.color,
                "请重新部署工作区私钥、重新生成安装脚本，并收回旧密钥副本；建议离线保留一份加密导出的旧密钥以恢复历史备份",
            );
        }
    }
    Ok(0)
}
