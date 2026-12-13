use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::Path;

use dotm::secrets::workspace::{self, SecretItem, SecretWrite};

pub const USAGE: &str = "Usage: dotm secret set <name> [--from-file <path>]\n       dotm secret <edit|remove> <name>\n       dotm secret list";

enum Operation<'a> {
    List,
    Remove(SecretItem),
    Write(SecretItem, SecretWrite<'a>),
}

pub fn run(arguments: &[OsString]) -> io::Result<u8> {
    if matches!(arguments, [flag] if flag == "--help" || flag == "-h") {
        writeln!(io::stdout().lock(), "{USAGE}")?;
        return Ok(0);
    }
    let Some(operation) = parse(arguments) else {
        eprintln!("{USAGE}");
        return Ok(2);
    };
    let (workspace_path, _) = match crate::prepare_build(false) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error)),
    };
    match operation {
        Operation::List => {
            let mut output = io::stdout().lock();
            for name in workspace::list(&workspace_path)? {
                writeln!(output, "{name}")?;
            }
        }
        Operation::Remove(item) => workspace::remove(&workspace_path, &item)?,
        Operation::Write(item, method) => workspace::write_secret(&workspace_path, &item, method)?,
    }
    Ok(0)
}

fn parse(arguments: &[OsString]) -> Option<Operation<'_>> {
    let (action, rest) = arguments.split_first()?;
    if action == "list" {
        return rest.is_empty().then_some(Operation::List);
    }
    let mut name = None;
    let mut from_file = None;
    let mut positional = false;
    let mut rest = rest.iter();
    while let Some(argument) = rest.next() {
        if !positional && argument == "--" {
            positional = true;
            continue;
        }
        match argument.to_str() {
            Some("--from-file") if !positional && from_file.is_none() && action == "set" => {
                from_file = Some(Path::new(value(rest.next()?)?));
            }
            Some(value_name) if name.is_none() && (positional || value(argument).is_some()) => {
                name = Some(value_name.to_owned());
            }
            _ => return None,
        }
    }
    let item = SecretItem { name: name? };
    if !item.valid() {
        return None;
    }
    match action.to_str()? {
        "set" => Some(Operation::Write(item, SecretWrite::Set(from_file))),
        "edit" => Some(Operation::Write(item, SecretWrite::Edit)),
        "remove" => Some(Operation::Remove(item)),
        _ => None,
    }
}

fn value(argument: &OsStr) -> Option<&OsStr> {
    (!argument.is_empty() && !argument.as_encoded_bytes().starts_with(b"-")).then_some(argument)
}
