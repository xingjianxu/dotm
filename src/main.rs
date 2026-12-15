use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use dotm::bundle::{BundleError, BundleInfo, Cache};
use dotm::config::{self, ConfigPaths, HostSource, WorkspaceSource};
use dotm::state::StatePaths;

mod completion_cli;
mod disk_cli;
mod import_cli;
mod install_cli;
mod key_cli;
mod output;
mod plan_cli;
mod ports_cli;
mod secret_cli;

use output::{Color, Output, Tone, clean};

const USAGE: &str = "Usage: dotm build [--host <name> ...] [--json] [--color auto|always|never]\n       dotm ports [--host <name> ...] [--json] [--color auto|always|never]\n       dotm ports get <name> [--host <name>] [--json]\n       dotm disk <generate|prepare-packages> [options]\n       dotm install generate --host <name> [--output <file>] [--offline] [--no-identities]\n       dotm config [set <key> <value> | unset <key>]\n       dotm plan [--host <name> ...] [--json] [--color auto|always|never] [--verbose] [--sudo] [--bundle <sha256-or-path|->] [--strict-bundle]\n       dotm apply [--host <name> ...] [--json] [--color auto|always|never] [--verbose] [--sudo] [--bundle <sha256-or-path|->] [--strict-bundle]\n       dotm import <local-path> <destination.rb> [--user <account>] [--as <relative-name> | --secret <name>] [--exclude <pattern> ...] [--sudo]\n       dotm key <init|public|rotate>\n       dotm key <import|export> <path>\n       dotm decrypt <input> [-i <identity>] [-o <output>]\n       dotm env exec -- <program> [arguments...]\n       dotm secret set <name> [--from-file <path>]\n       dotm secret <edit|remove> <name>\n       dotm secret list";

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
    if command == "__complete" {
        return completion_cli::run(options);
    }
    if command == "import" {
        return import_cli::run(options);
    }
    if command == "__import-read" {
        return import_cli::serve(options);
    }
    if command == "key" {
        return key_cli::key(options);
    }
    if command == "secret" {
        return secret_cli::run(options);
    }
    if command == "decrypt" {
        return key_cli::decrypt(options);
    }
    if command == "env" || command == "__action-env-exec" {
        let action = command == "__action-env-exec";
        let mut rest = options;
        if !action {
            match rest.split_first() {
                Some((subcommand, options)) if subcommand == "exec" => rest = options,
                _ => rest = &[],
            }
        }
        match rest {
            [separator, program, arguments @ ..] if separator == "--" && !program.is_empty() => {
                return Err(dotm::target::environment::exec(program, arguments, action));
            }
            _ => {
                eprintln!("Usage: dotm env exec -- <program> [arguments...]");
                return Ok(2);
            }
        }
    }
    if command == "config" {
        return handle_config(run_config(options));
    }
    if command == "__initialize-state" && options.is_empty() {
        if !nix::unistd::geteuid().is_root() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state installation requires root",
            ));
        }
        let state = StatePaths::default();
        let lock = state.lock_apply()?;
        state.initialize_database(&lock).map_err(io::Error::other)?;
        return Ok(0);
    }
    if command == "__install-apply" {
        return plan_cli::install(options);
    }
    if command == "plan" || command == "apply" {
        return plan_cli::run(options, command == "apply");
    }
    if command == "disk" {
        return disk_cli::run(options);
    }
    if command == "install" {
        return install_cli::run(options);
    }
    if command == "ports" {
        return ports_cli::run(options);
    }
    if command == "build" {
        return run_build(options);
    }
    eprintln!("{USAGE}");
    Ok(2)
}

struct BuildOptions {
    hosts: Vec<String>,
    json: bool,
    color: Color,
}

fn parse_build_options(arguments: &[OsString]) -> Option<BuildOptions> {
    let mut hosts = Vec::new();
    let mut json = false;
    let mut color = None;
    let mut arguments = arguments.iter();
    while let Some(flag) = arguments.next() {
        match flag.to_str()? {
            "--host" => {
                let host = arguments.next()?.to_str().filter(|host| !host.is_empty())?;
                hosts.push(host.to_owned());
            }
            "--json" if !json => json = true,
            "--color" if color.is_none() => color = Some(Color::parse(arguments.next()?)?),
            _ => return None,
        }
    }
    Some(BuildOptions {
        hosts,
        json,
        color: color.unwrap_or_default(),
    })
}

fn run_build(arguments: &[OsString]) -> io::Result<u8> {
    let Some(BuildOptions {
        mut hosts,
        json,
        color,
    }) = parse_build_options(arguments)
    else {
        eprintln!("{USAGE}");
        return Ok(2);
    };

    let ui = Output::new(color, false);
    // build originally emitted JSON Lines unconditionally. Keep that stream for scripts.
    let json = json || !ui.terminal;
    let (workspace, local_host) = match prepare_build(hosts.is_empty()) {
        Ok(result) => result,
        Err(error) => return handle_config(Err(error)),
    };
    if let Some(host) = local_host {
        hosts.push(host);
    }
    let cache = Cache::from_environment()?;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut exit_code = 0;
    let mut printed_host = false;
    for host in hosts {
        match cache.build(&workspace, &host) {
            Ok(output) => {
                stderr.write_all(&output.logs)?;
                if json {
                    serde_json::to_writer(&mut stdout, &output.info)?;
                    writeln!(stdout)?;
                } else {
                    if printed_host {
                        writeln!(stdout)?;
                    }
                    write_build_result(&mut stdout, ui, &output.info)?;
                    printed_host = true;
                }
            }
            Err(error) => {
                if let BundleError::Build(error) = &error {
                    stderr.write_all(&error.logs)?;
                }
                writeln!(stderr, "{error}")?;
                exit_code = exit_code.max(error.exit_code());
            }
        }
    }
    Ok(exit_code)
}

fn write_build_result(stdout: &mut impl Write, ui: Output, info: &BundleInfo) -> io::Result<()> {
    ui.header(stdout, &info.host, "Build")?;
    writeln!(stdout, "  {}", ui.paint(Tone::Good, "✓ Built"))?;
    for (label, value) in [
        ("Bundle", clean(&info.path.to_string_lossy())),
        ("SHA-256", info.sha256.clone()),
    ] {
        if 12 + console::measure_text_width(&value) <= ui.width {
            let label = format!("{label:<7}");
            writeln!(stdout, "   {}  {value}", ui.paint(Tone::Title, label))?;
        } else {
            writeln!(stdout, "   {}", ui.paint(Tone::Title, label))?;
            writeln!(stdout, "     {value}")?;
        }
    }
    Ok(())
}

fn handle_config(result: Result<(), config::Error>) -> io::Result<u8> {
    Ok(match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("dotm: {error}");
            error.exit_code()
        }
    })
}

fn prepare_build(local: bool) -> Result<(std::path::PathBuf, Option<String>), config::Error> {
    let paths = ConfigPaths::from_environment()?;
    let settings = paths.load()?;
    let cwd = env::current_dir().map_err(config::Error::Io)?;
    let workspace = settings
        .user
        .workspace(&cwd)?
        .ok_or(config::Error::NoWorkspace)?;
    let host = if local {
        Some(
            config::select_local_host(&workspace.root, &settings.machine, &StatePaths::default())?
                .host
                .name,
        )
    } else {
        None
    };
    Ok((workspace.root, host))
}

fn run_config(arguments: &[std::ffi::OsString]) -> Result<(), config::Error> {
    let paths = ConfigPaths::from_environment()?;
    let state = StatePaths::default();
    let invalid_arguments = || config::Error::Invalid(USAGE.to_owned());
    match arguments {
        [] => show_config(&paths, &state),
        [command, key, value] if command == "set" => paths.update(
            &state,
            key.to_str().ok_or_else(invalid_arguments)?,
            Some(value.to_str().ok_or_else(invalid_arguments)?),
        ),
        [command, key] if command == "unset" => {
            paths.update(&state, key.to_str().ok_or_else(invalid_arguments)?, None)
        }
        _ => Err(invalid_arguments()),
    }
}

fn show_config(paths: &ConfigPaths, state: &StatePaths) -> Result<(), config::Error> {
    let settings = paths.load()?;
    let host = config::effective_host(&settings.machine, state)?;
    let host_source = match host.source {
        HostSource::Preset => format!("preset in {}", paths.machine.display()),
        HostSource::Binding => format!("binding in {}", state.database.display()),
        HostSource::Hostname => "system hostname".to_owned(),
    };
    let cwd = env::current_dir().map_err(config::Error::Io)?;
    let workspace = settings.user.workspace(&cwd)?;
    let mut stdout = io::stdout().lock();
    let result = (|| -> io::Result<()> {
        writeln!(stdout, "Machine config: {}", paths.machine.display())?;
        writeln!(stdout, "User config: {}", paths.user.display())?;
        writeln!(stdout, "host = {:?} ({host_source})", host.name)?;
        match settings.machine.aur_user {
            Some(user) => writeln!(stdout, "aur_user = {user:?} ({})", paths.machine.display())?,
            None => writeln!(stdout, "aur_user = (unset)")?,
        }
        match workspace {
            Some(workspace) if workspace.source == WorkspaceSource::CurrentDirectory => {
                writeln!(stdout, "repo = {:?} (current workspace)", workspace.root)?;
            }
            Some(workspace) => {
                writeln!(
                    stdout,
                    "repo = {:?} ({})",
                    workspace.root,
                    paths.user.display()
                )?;
            }
            None if let Some(repo) = settings.user.repo.as_ref() => {
                writeln!(
                    stdout,
                    "repo = {repo:?} (no workspace at configured path in {})",
                    paths.user.display()
                )?;
            }
            None => writeln!(stdout, "repo = (unset)")?,
        }
        let jobs_source = if settings.user.jobs.is_some() {
            paths.user.display().to_string()
        } else {
            "default".to_owned()
        };
        writeln!(stdout, "jobs = {} ({jobs_source})", settings.user.jobs())
    })();
    result.map_err(config::Error::Io)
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
