use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::{Args, Subcommand};
use dotm::secrets::{self, management, workspace};

use crate::cli::path_without_dash;

#[derive(Subcommand)]
pub(super) enum KeyCommand {
    /// Initialize the workspace age key
    Init,
    /// Print the verified public recipient
    Public,
    /// Import an encrypted workspace age key
    Import {
        #[arg(value_parser = path_without_dash())]
        path: PathBuf,
    },
    /// Export the current workspace age key under encryption
    Export {
        #[arg(value_parser = path_without_dash())]
        path: PathBuf,
    },
    /// Rotate the current workspace age key
    Rotate,
}

pub(super) fn key(command: KeyCommand) -> io::Result<u8> {
    let (workspace, _) = match crate::prepare_build(false) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let mut stdout = io::stdout().lock();
    match command {
        KeyCommand::Init => writeln!(stdout, "{}", management::init(&workspace)?)?,
        KeyCommand::Public => {
            let _lock = workspace::lock(&workspace)?;
            writeln!(stdout, "{}", management::verified_recipient(&workspace)?)?;
        }
        KeyCommand::Import { path } => {
            writeln!(stdout, "{}", management::import(&workspace, &path)?)?
        }
        KeyCommand::Export { path } => management::export(&workspace, &path)?,
        KeyCommand::Rotate => {
            writeln!(stdout, "{}", management::rotate(&workspace)?)?;
            eprintln!(
                "Redeploy the workspace private key, regenerate installation scripts, and withdraw old copies. Keep an encrypted export of the old key offline to restore historical backups."
            );
        }
    }
    Ok(0)
}

#[derive(Args)]
pub(super) struct DecryptArgs {
    input: PathBuf,
    /// Use this age identity file
    #[arg(short, long, value_parser = path_without_dash())]
    identity: Option<PathBuf>,
    /// Write to a file instead of standard output
    #[arg(short, long, value_parser = path_without_dash())]
    output: Option<PathBuf>,
}

pub(super) fn decrypt(options: &DecryptArgs) -> io::Result<u8> {
    let input = &options.input;
    let identity = options.identity.as_deref();
    let output = options.output.as_deref();
    let ciphertext = File::open(input).map_err(|error| secrets::path_error(input, error))?;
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
