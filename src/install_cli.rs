use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

mod generate;

const USAGE: &str = "Usage: dotm install generate --host <name> [--output <file>] [--offline] [--no-identities]\n\nThe default output is install-<name>.sh in the current directory.";

pub(super) fn run(arguments: &[OsString]) -> io::Result<u8> {
    if matches!(arguments, [flag] if flag == "--help" || flag == "-h")
        || matches!(arguments, [command, flag] if command == "generate" && (flag == "--help" || flag == "-h"))
    {
        writeln!(io::stdout().lock(), "{USAGE}")?;
        return Ok(0);
    }
    let Some(options) = parse(arguments) else {
        eprintln!("{USAGE}");
        return Ok(2);
    };
    generate::run(options)
}

struct Options<'a> {
    host: &'a str,
    output: Option<&'a Path>,
    offline: bool,
    no_identities: bool,
}

pub(super) fn valid_host_name(host: &str) -> bool {
    let mut bytes = host.bytes();
    host.len() <= 63
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn parse(arguments: &[OsString]) -> Option<Options<'_>> {
    let (command, mut rest) = arguments.split_first()?;
    if command != "generate" {
        return None;
    }
    let mut host = None;
    let mut output = None;
    let mut offline = false;
    let mut no_identities = false;
    while let Some((flag, tail)) = rest.split_first() {
        rest = tail;
        match flag.to_str()? {
            "--host" if host.is_none() => {
                let (value, tail) = rest.split_first()?;
                host = Some(value.to_str().filter(|name| !name.is_empty())?);
                rest = tail;
            }
            "--output" if output.is_none() => {
                let (value, tail) = rest.split_first()?;
                if value.is_empty() || value.as_encoded_bytes().starts_with(b"-") {
                    return None;
                }
                output = Some(Path::new(value));
                rest = tail;
            }
            "--offline" if !offline => offline = true,
            "--no-identities" if !no_identities => no_identities = true,
            _ => return None,
        }
    }
    Some(Options {
        host: host?,
        output,
        offline,
        no_identities,
    })
}
