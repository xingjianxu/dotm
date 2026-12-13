use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use dotm::secrets::{self, management, workspace};

pub const KEY_USAGE: &str =
    "Usage: dotm key <init|public|rotate>\n       dotm key <import|export> <path>";
pub const DECRYPT_USAGE: &str = "Usage: dotm decrypt <input> [-i <identity>] [-o <output>]";

pub fn key(arguments: &[OsString]) -> io::Result<u8> {
    let Some((action, options)) = arguments.split_first() else {
        return usage_error(KEY_USAGE);
    };
    if options.is_empty() && help(action) {
        writeln!(io::stdout().lock(), "{KEY_USAGE}")?;
        return Ok(0);
    }
    let path = match (action.to_str(), options) {
        (Some("init" | "public" | "rotate"), []) => None,
        (Some("import" | "export"), [path]) if option_path(path) => Some(Path::new(path)),
        _ => return usage_error(KEY_USAGE),
    };
    let (workspace, _) = match crate::prepare_build(false) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let mut stdout = io::stdout().lock();
    match (action.to_str(), path) {
        (Some("init"), None) => writeln!(stdout, "{}", management::init(&workspace)?)?,
        (Some("public"), None) => {
            let _lock = workspace::lock(&workspace)?;
            writeln!(stdout, "{}", management::verified_recipient(&workspace)?)?;
        }
        (Some("import"), Some(path)) => {
            writeln!(stdout, "{}", management::import(&workspace, path)?)?
        }
        (Some("export"), Some(path)) => management::export(&workspace, path)?,
        (Some("rotate"), None) => {
            writeln!(stdout, "{}", management::rotate(&workspace)?)?;
            eprintln!(
                "Redeploy the workspace private key, regenerate installation scripts, and withdraw old copies. Keep an encrypted export of the old key offline to restore historical backups."
            );
        }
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
