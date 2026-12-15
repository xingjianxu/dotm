use std::io::{self, Write};
use std::path::PathBuf;

use clap::Subcommand;
use dotm::secrets::workspace::{self, SecretItem, SecretWrite};

use crate::cli::path_without_dash;

#[derive(Subcommand)]
pub(super) enum SecretCommand {
    /// Create or replace a secret
    Set {
        #[arg(value_parser = secret_item)]
        name: SecretItem,
        /// Read the secret from this file
        #[arg(long, value_name = "PATH", value_parser = path_without_dash())]
        from_file: Option<PathBuf>,
    },
    /// Edit a secret
    Edit {
        #[arg(value_parser = secret_item)]
        name: SecretItem,
    },
    /// Remove a secret
    Remove {
        #[arg(value_parser = secret_item)]
        name: SecretItem,
    },
    /// List secrets in the current workspace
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
            for name in workspace::list(&workspace_path)? {
                writeln!(output, "{name}")?;
            }
        }
        SecretCommand::Remove { name } => workspace::remove(&workspace_path, &name)?,
        SecretCommand::Edit { name } => {
            workspace::write_secret(&workspace_path, &name, SecretWrite::Edit)?
        }
        SecretCommand::Set { name, from_file } => {
            workspace::write_secret(
                &workspace_path,
                &name,
                SecretWrite::Set(from_file.as_deref()),
            )?;
        }
    }
    Ok(0)
}

fn secret_item(name: &str) -> Result<SecretItem, &'static str> {
    let item = SecretItem {
        name: name.to_owned(),
    };
    if item.valid() {
        Ok(item)
    } else {
        Err("invalid secret item name")
    }
}
