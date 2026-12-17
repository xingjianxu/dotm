use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::builder::{NonEmptyStringValueParser, PathBufValueParser, TypedValueParser};
use clap::error::ErrorKind;
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::output::Color;
use crate::{
    completion_cli, disk_cli, import_cli, install_cli, key_cli, plan_cli, ports_cli, secret_cli,
    sync_cli,
};

#[derive(Parser)]
#[command(
    name = "dotm",
    bin_name = "dotm",
    version,
    about = "Build and deploy configuration bundles",
    disable_help_subcommand = true
)]
pub(super) struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub(super) enum Command {
    /// Build configuration bundles locally
    Build(HostListArgs),
    /// List or query ports in the current workspace
    Ports(ports_cli::PortsArgs),
    /// Generate disk scripts or prepare Arch packages
    #[command(subcommand)]
    Disk(disk_cli::DiskCommand),
    /// Work with Arch LiveCD installers
    #[command(subcommand)]
    Installer(install_cli::InstallerCommand),
    /// Show or update local dotm settings
    Config {
        #[command(subcommand)]
        command: Option<ConfigCommand>,
    },
    /// Preview changes on the target
    Plan(plan_cli::PlanArgs),
    /// Apply changes on the target
    Apply(plan_cli::PlanArgs),
    /// Compare managed files with the workspace and last successful deployment
    Diff(sync_cli::TargetArgs),
    /// Bring target file edits back into the workspace
    Pull(sync_cli::PullArgs),
    #[command(name = "__sync-read", hide = true, disable_help_flag = true)]
    SyncRead {
        #[arg(long)]
        host_probe: bool,
    },
    /// Import a local path into the workspace
    Import(import_cli::ImportArgs),
    /// Manage the workspace age key
    #[command(subcommand)]
    Key(key_cli::KeyCommand),
    /// Decrypt an age file
    Decrypt(key_cli::DecryptArgs),
    /// Run a command in the deployed environment
    #[command(subcommand)]
    Env(EnvCommand),
    /// Manage workspace secrets
    #[command(subcommand)]
    Secret(secret_cli::SecretCommand),
    #[command(name = "__complete", hide = true, disable_help_flag = true)]
    Complete {
        #[arg(value_enum)]
        kind: completion_cli::Kind,
    },
    #[command(name = "__import-read", hide = true, disable_help_flag = true)]
    ImportRead,
    #[command(name = "__initialize-state", hide = true, disable_help_flag = true)]
    InitializeState,
    #[command(name = "__install-apply", hide = true, disable_help_flag = true)]
    InstallApply {
        #[arg(long, value_parser = ["-"])]
        bundle: String,
        #[arg(long, required = true)]
        json: bool,
    },
    #[command(name = "__action-env-exec", hide = true, disable_help_flag = true)]
    ActionEnvExec(ExecArgs),
}

#[derive(Args)]
pub(super) struct HostListArgs {
    /// Select a logical host. Repeat to select several hosts.
    #[arg(long = "host", value_name = "NAME", allow_hyphen_values = true, value_parser = NonEmptyStringValueParser::new())]
    pub hosts: Vec<String>,
    /// Write machine-readable JSON
    #[arg(long)]
    pub json: bool,
    /// Set terminal report coloring
    #[arg(long, value_enum, default_value = "auto")]
    pub color: Color,
}

#[derive(Subcommand)]
pub(super) enum ConfigCommand {
    /// Set a local setting
    #[command(override_usage = "dotm config set <KEY> <VALUE>")]
    Set {
        #[arg(required = true, num_args = 2, allow_hyphen_values = true, value_names = ["KEY", "VALUE"])]
        setting: Vec<String>,
    },
    /// Unset a local setting
    Unset {
        #[arg(allow_hyphen_values = true)]
        key: String,
    },
}

#[derive(Subcommand)]
pub(super) enum EnvCommand {
    /// Execute a program with the deployed system and user environment
    #[command(override_usage = "dotm env exec -- <PROGRAM> [ARGS]...")]
    Exec(ExecArgs),
}

#[derive(Args)]
pub(super) struct ExecArgs {
    /// Program followed by any arguments
    #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND")]
    argv: Vec<OsString>,
}

impl ExecArgs {
    pub fn run(self, action: bool) -> io::Result<u8> {
        let [program, args @ ..] = self.argv.as_slice() else {
            unreachable!("clap requires a program");
        };
        if program.is_empty() {
            eprintln!("Usage: dotm env exec -- <program> [arguments...]");
            return Ok(2);
        }
        Err(dotm::target::environment::exec(program, args, action))
    }
}

impl Cli {
    pub fn parse_arguments(arguments: &[OsString]) -> Result<Self, clap::Error> {
        let mut command = Self::command();
        command.build();
        let tokens = arguments.get(1..).unwrap_or_default();
        check_spelling(&command, tokens)?;
        let mut matches = match command.try_get_matches_from_mut(arguments) {
            Ok(matches) => matches,
            // Clap can report help or version before checking later arguments.
            Err(error)
                if error.kind() == ErrorKind::DisplayHelp && !standalone_help(&command, tokens) =>
            {
                return Err(command.error(
                    ErrorKind::UnknownArgument,
                    "request help with only a command path followed by --help or -h",
                ));
            }
            Err(error)
                if error.kind() == ErrorKind::DisplayVersion
                    && !matches!(tokens, [flag] if flag == "--version" || flag == "-V") =>
            {
                return Err(command.error(
                    ErrorKind::UnknownArgument,
                    "request the version with only --version or -V",
                ));
            }
            Err(error) => return Err(error),
        };
        Self::from_arg_matches_mut(&mut matches)
    }
}

fn standalone_help(root: &clap::Command, tokens: &[OsString]) -> bool {
    let Some((flag, path)) = tokens.split_last() else {
        return false;
    };
    (flag == "--help" || flag == "-h")
        && path
            .iter()
            .try_fold(root, |command, name| {
                command
                    .find_subcommand(name.to_str()?)
                    .filter(|command| !command.is_hide_set())
            })
            .is_some()
}

pub(super) fn report_error(arguments: &[OsString], error: clap::Error) -> io::Result<u8> {
    let code = error.exit_code() as u8;
    if code == 2 {
        let command = arguments.get(1).and_then(|arg| arg.to_str());
        match command {
            Some(name @ ("build" | "secret")) => {
                let mut root = Cli::command();
                root.build();
                let command = root.find_subcommand_mut(name).expect("public subcommand");
                // Secret arguments can contain plaintext accidentally supplied by a caller.
                let usage = match arguments
                    .get(2)
                    .and_then(|arg| arg.to_str())
                    .and_then(|arg| command.find_subcommand_mut(arg))
                {
                    Some(subcommand) => subcommand.render_usage(),
                    None => command.render_usage(),
                };
                writeln!(io::stderr().lock(), "{usage}")?;
                return Ok(2);
            }
            Some("ports") => return ports_cli::usage_error(),
            Some("plan" | "apply") => {
                let json = arguments[2..].iter().any(|arg| arg == "--json");
                return plan_cli::usage_error(command == Some("apply"), json);
            }
            Some("__install-apply") => return plan_cli::install_usage_error(),
            Some("__import-read" | "__sync-read" | "__complete") => return Ok(2),
            _ => {}
        }
    }
    error.print()?;
    Ok(code)
}

pub(super) fn path_without_dash() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.as_os_str().as_encoded_bytes().starts_with(b"-") {
            Err("path must not start with '-'; use './' before a relative path")
        } else {
            Ok(path)
        }
    })
}

pub(super) fn nonempty_without_dash(value: &str) -> Result<String, &'static str> {
    if value.is_empty() || value.starts_with('-') {
        Err("expected a non-empty value that does not start with '-'")
    } else {
        Ok(value.to_owned())
    }
}

// Clap accepts attached option values and ignores a trailing `--`. Retain dotm's
// spelling rules using the same command metadata that parses the arguments.
fn check_spelling(root: &clap::Command, arguments: &[OsString]) -> Result<(), clap::Error> {
    if let [name, options @ ..] = arguments
        && name == "__install-apply"
        && !matches!(options, [bundle, stdin, json] if bundle == "--bundle" && stdin == "-" && json == "--json")
    {
        return Err(clap::Error::raw(
            ErrorKind::InvalidValue,
            "invalid installation arguments",
        ));
    }

    let mut command = root;
    let mut rest = arguments.iter();
    while let Some(token) = rest.next() {
        let bin = command.get_bin_name();
        let takes_path_operands = matches!(
            bin,
            Some(
                "dotm import"
                    | "dotm decrypt"
                    | "dotm secret set"
                    | "dotm secret edit"
                    | "dotm secret remove"
            )
        );
        if token == "--" {
            if takes_path_operands || command.get_positionals().any(|arg| arg.is_last_set()) {
                break;
            }
            return Err(command
                .clone()
                .error(ErrorKind::UnknownArgument, "unexpected argument '--'"));
        }

        if token == "-" && takes_path_operands || token.is_empty() && bin == Some("dotm import") {
            return Err(command.clone().error(
                ErrorKind::InvalidValue,
                format!("unexpected path or name {token:?}"),
            ));
        }

        let bytes = token.as_encoded_bytes();
        let option = if let Some(long) = bytes.strip_prefix(b"--") {
            let equals = long.iter().position(|&byte| byte == b'=');
            let name = &long[..equals.unwrap_or(long.len())];
            command
                .get_arguments()
                .find(|arg| arg.get_long().is_some_and(|long| long.as_bytes() == name))
                .map(|arg| (arg, equals.is_some()))
        } else if let [b'-', flag, attached @ ..] = bytes {
            command
                .get_arguments()
                .find(|arg| arg.get_short() == Some(char::from(*flag)))
                .map(|arg| (arg, !attached.is_empty()))
        } else {
            None
        };
        if let Some((arg, attached)) = option {
            if attached {
                return Err(command.clone().error(
                    ErrorKind::UnknownArgument,
                    format!("use a separate argument for the value in {token:?}"),
                ));
            }
            if arg.get_action().takes_values()
                && rest.as_slice().first().is_some_and(|value| {
                    arg.is_allow_hyphen_values_set()
                        || value == "-"
                        || !value.as_encoded_bytes().starts_with(b"-")
                })
            {
                rest.next();
            }
        } else if let Some(subcommand) = token
            .to_str()
            .and_then(|name| command.find_subcommand(name))
        {
            command = subcommand;
        } else if bin == Some("dotm config set") {
            // Once the key is present, the next token is its literal value.
            break;
        }
    }
    Ok(())
}
