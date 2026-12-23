use std::io::{self, Write};

use crate::runtime::RuntimeContext;
use clap::ValueEnum;
use dotm::build::discover_hosts;
use dotm::transport::ssh;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum Kind {
    Hosts,
    SshHosts,
    InstallHosts,
    Secrets,
    Builtins,
    Syntax,
}

pub(super) fn run(kind: Kind, ctx: &RuntimeContext) -> io::Result<u8> {
    if kind == Kind::Builtins {
        return crate::builtin_cli::complete();
    }
    if kind == Kind::Syntax {
        write_syntax(
            &crate::cli::localized_command(),
            "dotm",
            &mut io::stdout().lock(),
        )?;
        return Ok(0);
    }
    if kind == Kind::Secrets {
        let Ok((workspace, _)) = crate::prepare_build(false, ctx) else {
            return Ok(0);
        };
        let Ok(names) = dotm::secrets::workspace::list(&workspace) else {
            return Ok(0);
        };
        let mut output = io::stdout().lock();
        for name in names {
            if !name.chars().any(char::is_control) {
                writeln!(output, "{name}")?;
            }
        }
        return Ok(0);
    }
    let Ok((workspace, _)) = crate::prepare_build(false, ctx) else {
        return Ok(0);
    };
    let Ok(discovered) = discover_hosts(&workspace) else {
        return Ok(0);
    };
    let mut output = io::stdout().lock();
    for name in discovered.hosts {
        // Fish uses newlines and tabs to separate candidates and descriptions.
        if !name.chars().any(char::is_control)
            && (kind != Kind::SshHosts || ssh::valid_alias(&name))
            && (kind != Kind::InstallHosts || crate::install_cli::valid_host_name(&name))
        {
            writeln!(output, "{name}")?;
        }
    }
    Ok(0)
}

fn write_syntax(command: &clap::Command, path: &str, output: &mut impl Write) -> io::Result<()> {
    for arg in command.get_arguments() {
        let kind = if arg.get_action().takes_values() {
            "value"
        } else {
            "flag"
        };
        if let Some(long) = arg.get_long() {
            writeln!(output, "{path}\t--{long}\t{kind}")?;
        }
        if let Some(short) = arg.get_short() {
            writeln!(output, "{path}\t-{short}\t{kind}")?;
        }
    }
    for subcommand in command
        .get_subcommands()
        .filter(|command| !command.is_hide_set())
    {
        let name = subcommand.get_name();
        writeln!(output, "{path}\t{name}\tcommand")?;
        write_syntax(subcommand, &format!("{path} {name}"), output)?;
    }
    Ok(())
}
