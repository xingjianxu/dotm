use std::io::{self, Write};
use std::path::PathBuf;

use clap::Subcommand;
use dotm::secrets::workspace::{self, SecretItem, SecretWrite};

use crate::cli::path_without_dash;

#[derive(Subcommand)]
pub(super) enum SecretCommand {
    /// 创建或替换敏感配置项
    Set {
        /// 工作区相对的 .age 密文路径
        #[arg(value_name = "PATH", value_parser = secret_item)]
        path: SecretItem,
        /// 从指定文件读取敏感内容
        #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
        from_file: Option<PathBuf>,
    },
    /// 编辑敏感配置项
    Edit {
        /// 工作区相对的 .age 密文路径
        #[arg(value_name = "PATH", value_parser = secret_item)]
        path: SecretItem,
        /// 指定 age 私钥文件（默认 /etc/dotm/.current/age.txt）
        #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
        identity: Option<PathBuf>,
    },
    /// 移除敏感配置项
    Remove {
        /// 工作区相对的 .age 密文路径
        #[arg(value_name = "PATH", value_parser = secret_item)]
        path: SecretItem,
    },
    /// 列出当前工作区的敏感配置项
    List,
}

pub(super) fn run(command: SecretCommand) -> io::Result<u8> {
    let (workspace_path, _) = match crate::prepare_build(false) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error)),
    };
    match command {
        SecretCommand::List => {
            let mut output = io::stdout().lock();
            for path in workspace::list(&workspace_path)? {
                writeln!(output, "{path}")?;
            }
        }
        SecretCommand::Remove { path } => workspace::remove(&workspace_path, &path)?,
        SecretCommand::Edit { path, identity } => workspace::write_secret(
            &workspace_path,
            &path,
            SecretWrite::Edit(identity.as_deref()),
        )?,
        SecretCommand::Set { path, from_file } => {
            workspace::write_secret(
                &workspace_path,
                &path,
                SecretWrite::Set(from_file.as_deref()),
            )?;
        }
    }
    Ok(0)
}

fn secret_item(path: &str) -> Result<SecretItem, &'static str> {
    let item = SecretItem {
        name: path.strip_prefix("./").unwrap_or(path).to_owned(),
    };
    if item.valid() {
        Ok(item)
    } else {
        Err("敏感配置项须为工作区相对的 .age 路径")
    }
}
