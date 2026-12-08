use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use dotm::secrets;

const KEY_USAGE: &str = "Usage: dotm key <init|edit|public> [--system | -i <identity>]";
const DECRYPT_USAGE: &str = "Usage: dotm decrypt <input> [-i <identity>] [-o <output>]";

pub fn key(arguments: &[OsString]) -> io::Result<u8> {
    let Some((action, options)) = arguments.split_first() else {
        return usage_error(KEY_USAGE);
    };
    if options.is_empty() && help(action) {
        writeln!(io::stdout().lock(), "{KEY_USAGE}")?;
        return Ok(0);
    }
    if !matches!(action.to_str(), Some("init" | "edit" | "public")) {
        return usage_error(KEY_USAGE);
    }
    let path = match options {
        [] => secrets::local_user_identity_path()?,
        [flag] if flag == "--system" => PathBuf::from(secrets::SYSTEM_IDENTITY),
        [flag, path] if (flag == "-i" || flag == "--identity") && option_path(path) => {
            PathBuf::from(path)
        }
        _ => return usage_error(KEY_USAGE),
    };

    match action.to_str() {
        Some("init") => {
            let public = secrets::init(&path)?;
            writeln!(io::stdout().lock(), "{public}")?;
        }
        Some("edit") => secrets::edit(&path)?,
        Some("public") => secrets::write_recipients(&path, io::stdout().lock())?,
        _ => unreachable!(),
    }
    Ok(0)
}

pub fn decrypt(arguments: &[OsString]) -> io::Result<u8> {
    if matches!(arguments, [flag] if help(flag)) {
        writeln!(io::stdout().lock(), "{DECRYPT_USAGE}")?;
        return Ok(0);
    }
    let Some((input, identity, output)) = decrypt_arguments(arguments) else {
        return usage_error(DECRYPT_USAGE);
    };
    let ciphertext = File::open(input).map_err(|error| secrets::path_error(input, error))?;
    let identities = match identity {
        Some(path) => secrets::load_identities(path)?,
        None => secrets::local_decryption_identities()?,
    };
    match output {
        Some(output) => secrets::decrypt_to_file(ciphertext, &identities, output)?,
        None => secrets::decrypt(ciphertext, &identities, io::stdout().lock())?,
    }
    Ok(0)
}

fn decrypt_arguments(arguments: &[OsString]) -> Option<(&Path, Option<&Path>, Option<&Path>)> {
    let (mut input, mut identity, mut output) = (None, None, None);
    let mut arguments = arguments.iter();
    let mut positional = false;
    while let Some(argument) = arguments.next() {
        if !positional && argument == "--" {
            positional = true;
            continue;
        }
        let (slot, value) = match argument.to_str() {
            Some("-i" | "--identity") if !positional => (
                &mut identity,
                arguments.next().filter(|path| option_path(path))?,
            ),
            Some("-o" | "--output") if !positional => (
                &mut output,
                arguments.next().filter(|path| option_path(path))?,
            ),
            _ if positional || !argument.as_encoded_bytes().starts_with(b"-") => {
                (&mut input, argument)
            }
            _ => return None,
        };
        if slot.is_some() || value.is_empty() {
            return None;
        }
        *slot = Some(Path::new(value));
    }
    Some((input?, identity, output))
}

fn option_path(path: &OsStr) -> bool {
    !path.is_empty() && !path.as_encoded_bytes().starts_with(b"-")
}

fn help(argument: &OsStr) -> bool {
    argument == "--help" || argument == "-h"
}

fn usage_error(usage: &str) -> io::Result<u8> {
    writeln!(io::stderr().lock(), "{usage}")?;
    Ok(2)
}
