use std::fs::File;
use std::io;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use dotm::secrets::workspace::{self, SecretItem, SecretWrite};
use dotm::secrets::{self, management};

use crate::cli::path_without_dash;
use crate::runtime::RuntimeContext;

#[derive(Subcommand)]
pub(super) enum AgeCommand {
    /// 加密文件或标准输入
    Encrypt {
        /// 工作区相对的 .age 密文路径
        #[arg(value_name = "PATH", value_parser = secret_item)]
        path: SecretItem,
        /// 从指定文件读取敏感内容
        #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
        from_file: Option<PathBuf>,
    },
    /// 解密单个 age 文件
    Decrypt(DecryptArgs),
    /// 交互式创建或编辑敏感配置项
    Edit {
        /// 工作区相对的 .age 密文路径
        #[arg(value_name = "PATH", value_parser = secret_item)]
        path: SecretItem,
        /// 指定 age 私钥文件（默认 /etc/dotm/.current/age.txt）
        #[arg(short, long, value_name = "PATH", value_parser = path_without_dash())]
        identity: Option<PathBuf>,
    },
}

pub(super) fn run(command: AgeCommand, ctx: &RuntimeContext) -> io::Result<u8> {
    let (path, method) = match &command {
        AgeCommand::Decrypt(options) => return decrypt(options),
        AgeCommand::Encrypt { path, from_file } => (path, SecretWrite::Set(from_file.as_deref())),
        AgeCommand::Edit { path, identity } => (path, SecretWrite::Edit(identity.as_deref())),
    };
    let (workspace_path, _) = match crate::prepare_build(false, ctx) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error), ctx.color),
    };
    workspace::write_secret(&workspace_path, path, method)?;
    Ok(0)
}

#[derive(Args)]
pub(super) struct DecryptArgs {
    input: PathBuf,
    /// 指定 age 私钥文件
    #[arg(short, long, value_parser = path_without_dash())]
    identity: Option<PathBuf>,
    /// 写入指定文件，而不是标准输出
    #[arg(short, long, value_parser = path_without_dash())]
    output: Option<PathBuf>,
}

fn decrypt(options: &DecryptArgs) -> io::Result<u8> {
    let input = &options.input;
    let identity = options.identity.as_deref();
    let output = options.output.as_deref();
    let ciphertext = File::open(input).map_err(|error| secrets::path_error(input, error))?;
    if identity.is_none()
        && let Some(client) = dotm::daemon::Client::connect()?
    {
        match output {
            Some(output) => {
                secrets::create_private_file(output, |file| client.decrypt(ciphertext, None, file))?
            }
            None => client.decrypt(ciphertext, None, io::stdout().lock())?,
        }
        return Ok(0);
    }
    let identity = match identity {
        Some(path) => management::read_explicit(path)?,
        None => secrets::load_target_identity()?,
    };
    match output {
        Some(output) => secrets::decrypt_to_file(ciphertext, &identity, output)?,
        None => secrets::decrypt(ciphertext, &identity, io::stdout().lock())?,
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
