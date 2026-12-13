use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use dotm::bundle::{BundleError, Cache};
use dotm::config::{self, ConfigPaths, HostSource, WorkspaceSource};
use dotm::state::StatePaths;

mod completion_cli;
mod disk_cli;
mod import_cli;
mod key_cli;
mod plan_cli;
mod ports_cli;
mod secret_cli;

const USAGE: &str = "Usage: dotm build [--host <name> ...]\n       dotm ports [--host <name> ...] [--json]\n       dotm ports get <name> [--host <name>] [--json]\n       dotm disk <generate|prepare-packages> [options]\n       dotm config [set <key> <value> | unset <key>]\n       dotm plan [--host <name> ...] [--json] [--sudo] [--bundle <sha256-or-path|->] [--strict-bundle]\n       dotm apply [--host <name> ...] [--json] [--sudo] [--bundle <sha256-or-path|->] [--strict-bundle]\n       dotm import <local-path> <destination.rb> [--user <account>] [--as <relative-name> | --secret <name>] [--exclude <pattern> ...] [--sudo]\n       dotm key <init|edit|public> [--system | -i <identity>]\n       dotm decrypt <input> [-i <identity>] [-o <output>]\n       dotm env exec -- <program> [arguments...]\n       dotm secret <set|edit|rekey> --host <name> (--system | --user <account>) <name>";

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
    if command == "plan" || command == "apply" {
        return plan_cli::run(options, command == "apply");
    }
    if command == "disk" {
        return disk_cli::run(options);
    }
    if command == "ports" {
        return ports_cli::run(options);
    }
    let (host_options, remainder) = options.as_chunks::<2>();
    if command != "build" || !remainder.is_empty() {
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
        hosts.push(host.to_owned());
    }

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
    for host in hosts {
        match cache.build(&workspace, &host) {
            Ok(output) => {
                stderr.write_all(&output.logs)?;
                serde_json::to_writer(&mut stdout, &output.info)?;
                writeln!(stdout)?;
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
        match &settings.user.age_identity {
            Some(path) => writeln!(stdout, "age_identity = {path:?} ({})", paths.user.display())?,
            None => writeln!(stdout, "age_identity = (unset)")?,
        }
        match &settings.machine.host_age_identity {
            Some(path) => writeln!(
                stdout,
                "host_age_identity = {path:?} ({})",
                paths.machine.display()
            )?,
            None => writeln!(
                stdout,
                "host_age_identity = {:?} (default)",
                dotm::secrets::SYSTEM_IDENTITY
            )?,
        }
        for (account, path) in &settings.machine.user_age_identities {
            writeln!(
                stdout,
                "user_age_identities.{account} = {path:?} ({})",
                paths.machine.display()
            )?;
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
