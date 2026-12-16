use std::io;
use std::path::PathBuf;

use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Subcommand};

use crate::cli::path_without_dash;

mod generate;

#[derive(Subcommand)]
pub(super) enum InstallerCommand {
    /// Build an installer from a host's disk and configuration declarations
    #[command(alias = "generate")]
    Build(InstallArgs),
}

#[derive(Args)]
pub(super) struct InstallArgs {
    /// Select the logical host to build an installer for
    #[arg(long, value_name = "NAME", allow_hyphen_values = true, value_parser = NonEmptyStringValueParser::new())]
    host: String,
    /// Set the output path (defaults to install-<name>.sh)
    #[arg(long, value_name = "FILE", value_parser = path_without_dash())]
    output: Option<PathBuf>,
    /// Include installation resources for offline use
    #[arg(long)]
    offline: bool,
    /// Skip embedding workspace identities in the installer
    #[arg(long)]
    no_identities: bool,
}

pub(super) fn run(command: InstallerCommand) -> io::Result<u8> {
    match command {
        InstallerCommand::Build(options) => generate::run(options),
    }
}

pub(super) fn valid_host_name(host: &str) -> bool {
    let mut bytes = host.bytes();
    host.len() <= 63
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}
