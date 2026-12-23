use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};

use clap::ValueEnum;
use dotm::build::find_host_entry;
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

pub(super) fn run(kind: Kind) -> io::Result<u8> {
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
        let Ok((workspace, _)) = crate::prepare_build(false) else {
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
    let Ok((workspace, _)) = crate::prepare_build(false) else {
        return Ok(0);
    };
    let Ok(entries) = fs::read_dir(workspace.join("hosts")) else {
        return Ok(0);
    };
    let mut names = BTreeSet::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let name = if entry.path().is_dir() {
            file_name
        } else if let Some(stem) = file_name.strip_suffix(".rb") {
            stem
        } else {
            continue;
        };
        // Fish treats newlines as candidate separators and tabs as description separators.
        if !name.chars().any(char::is_control)
            && (kind != Kind::SshHosts || ssh::valid_alias(name))
            && (kind != Kind::InstallHosts || crate::install_cli::valid_host_name(name))
            && let Ok(entry) = find_host_entry(&workspace, name)
            && workspace.join(entry.path).is_file()
        {
            names.insert(name.to_owned());
        }
    }
    let mut output = io::stdout().lock();
    for name in names {
        writeln!(output, "{name}")?;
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
    for subcommand in command.get_subcommands() {
        let name = subcommand.get_name();
        writeln!(output, "{path}\t{name}\tcommand")?;
        write_syntax(subcommand, &format!("{path} {name}"), output)?;
    }
    Ok(())
}
