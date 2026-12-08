use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::Path;

use dotm::build;
use dotm::secrets::workspace::{SecretItem, SecretWrite, write_secret};

const USAGE: &str = "Usage: dotm secret set --host <name> (--system | --user <account>) <name> [--from-file <path>]\n       dotm secret <edit|rekey> --host <name> (--system | --user <account>) <name> [-i <identity>]";

pub fn run(arguments: &[OsString]) -> io::Result<u8> {
    if matches!(arguments, [flag] if flag == "--help" || flag == "-h") {
        writeln!(io::stdout().lock(), "{USAGE}")?;
        return Ok(0);
    }
    let Some((host, item, method)) = parse(arguments) else {
        eprintln!("{USAGE}");
        return Ok(2);
    };
    let (workspace, _) = match crate::prepare_build(false) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let evaluated = build::evaluate(&workspace, host);
    let mut stderr = io::stderr().lock();
    match evaluated {
        Ok(mut evaluation) => {
            stderr.write_all(&evaluation.logs)?;
            write_secret(&workspace, &mut evaluation, &item, method)?;
        }
        Err(error) => {
            stderr.write_all(&error.logs)?;
            writeln!(stderr, "{error}")?;
            return Ok(error.exit_code());
        }
    }
    Ok(0)
}

fn parse(arguments: &[OsString]) -> Option<(&str, SecretItem, SecretWrite<'_>)> {
    let (action, rest) = arguments.split_first()?;
    let mut host = None;
    let mut scope = None;
    let mut name = None;
    let mut from_file = None;
    let mut identity = None;

    let mut positional = false;
    let mut rest = rest.iter();
    while let Some(argument) = rest.next() {
        if !positional && argument == "--" {
            positional = true;
            continue;
        }
        match argument.to_str() {
            Some("--system") if !positional && scope.is_none() => scope = Some(None),
            Some("--user") if !positional && scope.is_none() => {
                scope = Some(Some(rest.next()?.to_str()?.to_owned()));
            }
            Some("--host") if !positional && host.is_none() => {
                host = Some(rest.next()?.to_str().filter(|name| !name.is_empty())?);
            }
            Some("--from-file") if !positional && from_file.is_none() && action == "set" => {
                from_file = Some(Path::new(value(rest.next()?)?));
            }
            Some("-i" | "--identity")
                if !positional && identity.is_none() && (action == "edit" || action == "rekey") =>
            {
                identity = Some(Path::new(value(rest.next()?)?));
            }
            Some(name_value) if name.is_none() && (positional || value(argument).is_some()) => {
                name = Some(name_value.to_owned());
            }
            _ => return None,
        }
    }
    let item = SecretItem {
        user: scope?,
        name: name?,
    };
    if !item.valid() {
        return None;
    }
    let method = match action.to_str()? {
        "set" => SecretWrite::Set(from_file),
        "edit" => SecretWrite::Edit(identity),
        "rekey" => SecretWrite::Rekey(identity),
        _ => return None,
    };
    Some((host?, item, method))
}

fn value(argument: &OsStr) -> Option<&OsStr> {
    (!argument.is_empty() && !argument.as_encoded_bytes().starts_with(b"-")).then_some(argument)
}
