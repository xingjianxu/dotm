use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::builder::{PathBufValueParser, TypedValueParser};
use clap::{Args, Subcommand};
use dotm::secrets::workspace::{self, SecretWrite};
use dotm::secrets::{self, management};
use serde_json::json;

use crate::cli::path_without_dash;
use crate::output::{Output, Tone, clean};
use crate::runtime::RuntimeContext;

#[derive(Subcommand)]
pub(super) enum SecretCommand {
    /// 管理工作区密钥
    #[command(subcommand)]
    Key(KeyCommand),
    /// 加密文件或标准输入
    Encrypt {
        /// 本机 .age 密文路径（相对路径以当前目录为基准）
        #[arg(value_name = "PATH", value_parser = ciphertext_path())]
        path: PathBuf,
        /// 从指定文件读取敏感内容
        #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
        from_file: Option<PathBuf>,
    },
    /// 解密单个 age 文件
    Decrypt(DecryptArgs),
    /// 交互式创建或编辑敏感配置项
    Edit {
        /// 本机 .age 密文路径（相对路径以当前目录为基准）
        #[arg(value_name = "PATH", value_parser = ciphertext_path())]
        path: PathBuf,
        /// 指定 age 私钥文件（默认 /etc/dotm/.current/age.txt）
        #[arg(short, long, value_name = "PATH", value_parser = path_without_dash())]
        identity: Option<PathBuf>,
    },
}

pub(super) fn run(command: SecretCommand, ctx: &RuntimeContext) -> io::Result<u8> {
    let (path, method) = match command {
        SecretCommand::Key(command) => return run_key(command, ctx),
        SecretCommand::Decrypt(options) => return decrypt(&options),
        SecretCommand::Encrypt {
            ref path,
            ref from_file,
        } => (path, SecretWrite::Set(from_file.as_deref())),
        SecretCommand::Edit {
            ref path,
            ref identity,
        } => (path, SecretWrite::Edit(identity.as_deref())),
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

fn ciphertext_path() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if workspace::valid_ciphertext_operand(&path) {
            Ok(path)
        } else {
            Err("需要以 .age 结尾的本机密文文件路径")
        }
    })
}

#[derive(Subcommand)]
pub(super) enum KeyCommand {
    /// 初始化工作区 age 密钥
    Init(KeyIdentity),
    /// 打印已验证的工作区公钥
    Public {
        /// 输出机器可读的 JSON
        #[arg(long)]
        json: bool,
    },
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
    Rotate {
        #[command(flatten)]
        source: KeyIdentity,
        /// 检查私钥与本轮密文，预览将重新加密的路径
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args)]
pub(super) struct KeyIdentity {
    /// 指定 age 私钥文件（默认 /etc/dotm/.current/age.txt）
    #[arg(short, long, value_name = "PATH", value_parser = path_without_dash())]
    identity: Option<PathBuf>,
}

fn run_key(command: KeyCommand, ctx: &RuntimeContext) -> io::Result<u8> {
    if let KeyCommand::Public { json } = command {
        return public(json, ctx);
    }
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
        KeyCommand::Public { .. } => unreachable!("handled above"),
        KeyCommand::Import { path, destination } => writeln!(
            stdout,
            "{}",
            management::import(&workspace, &path, destination.identity.as_deref())?
        )?,
        KeyCommand::Export { path, source } => {
            management::export(&workspace, &path, source.identity.as_deref())?;
        }
        KeyCommand::Rotate {
            source,
            dry_run: true,
        } => {
            let paths = match management::preview_rotation(&workspace, source.identity.as_deref()) {
                Ok(paths) => paths,
                Err(error) => return crate::report_command_error(3, &error, None, ctx.color),
            };
            let ui = Output::new(ctx.color, false);
            if paths.is_empty() {
                writeln!(
                    stdout,
                    "{}",
                    ui.paint(Tone::Muted, "没有需要重新加密的密文")
                )?;
            } else {
                writeln!(stdout, "{}", ui.paint(Tone::Title, "将重新加密以下密文"))?;
                for path in paths {
                    writeln!(stdout, "  {}", clean(&path))?;
                }
            }
        }
        KeyCommand::Rotate {
            source,
            dry_run: false,
        } => {
            writeln!(
                stdout,
                "{}",
                management::rotate(&workspace, source.identity.as_deref())?
            )?;
            crate::output::eprint_warning(
                ctx.color,
                "请重新部署工作区私钥、重新生成安装脚本，并收回旧密钥副本；建议离线保留一份加密导出的旧密钥以恢复历史备份",
            );
        }
    }
    Ok(0)
}

fn public(json: bool, ctx: &RuntimeContext) -> io::Result<u8> {
    const COMMAND: &str = "secret_key_public";
    let (workspace, _) = match crate::prepare_build(false, ctx) {
        Ok(workspace) => workspace,
        Err(error) => {
            return crate::report_command_error(
                error.exit_code(),
                &error,
                json.then_some(COMMAND),
                ctx.color,
            );
        }
    };
    let read = || -> io::Result<String> {
        let _lock = workspace::lock(&workspace)?;
        management::verified_recipient(&workspace)
    };
    let recipient = match read() {
        Ok(recipient) => recipient,
        Err(error) => {
            let code = if error.kind() == io::ErrorKind::PermissionDenied {
                3
            } else {
                1
            };
            return crate::report_command_error(code, &error, json.then_some(COMMAND), ctx.color);
        }
    };
    let mut stdout = io::stdout().lock();
    if json {
        crate::write_json(
            &mut stdout,
            &json!({
                "schema_version": 1, "command": COMMAND, "exit_code": 0, "recipient": recipient,
            }),
        )?;
    } else {
        writeln!(stdout, "{recipient}")?;
    }
    Ok(0)
}
