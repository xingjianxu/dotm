use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use dotm::build::BuildErrorKind;
use dotm::bundle::{BundleError, Cache};

const USAGE: &str = "Usage: dotm build --host <name> [--host <name> ...]";

fn run() -> io::Result<u8> {
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            writeln!(io::stdout().lock(), "{USAGE}")?;
            return Ok(0);
        }
        [flag] if flag == "--version" || flag == "-V" => {
            writeln!(io::stdout().lock(), "dotm {}", env!("CARGO_PKG_VERSION"))?;
            return Ok(0);
        }
        _ => {}
    }

    let Some((command, options)) = arguments.split_first() else {
        eprintln!("{USAGE}");
        return Ok(2);
    };
    let (host_options, remainder) = options.as_chunks::<2>();
    if command != "build" || host_options.is_empty() || !remainder.is_empty() {
        eprintln!("{USAGE}");
        return Ok(2);
    }
    let mut hosts = Vec::new();
    for [flag, host] in host_options {
        let Some(host) = host
            .to_str()
            .filter(|host| flag == "--host" && !host.is_empty())
        else {
            eprintln!("{USAGE}");
            return Ok(2);
        };
        hosts.push(host);
    }

    let workspace = env::current_dir()?;
    let cache = Cache::from_environment()?;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut exit_code = 0;
    for host in hosts {
        match cache.build(&workspace, host) {
            Ok(output) => {
                stderr.write_all(&output.logs)?;
                serde_json::to_writer(&mut stdout, &output.info)?;
                writeln!(stdout)?;
            }
            Err(error) => {
                let host_exit_code = match &error {
                    BundleError::Build(error) => {
                        stderr.write_all(&error.logs)?;
                        if error.kind == BuildErrorKind::Io {
                            1
                        } else {
                            2
                        }
                    }
                    BundleError::Invalid(_) => 4,
                    BundleError::Io(_) | BundleError::WorkspaceChanged(_) => 1,
                };
                writeln!(stderr, "{error}")?;
                exit_code = exit_code.max(host_exit_code);
            }
        }
    }
    Ok(exit_code)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("dotm: {error}");
            ExitCode::FAILURE
        }
    }
}
