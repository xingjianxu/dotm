use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use dotm::bundle::{BundleError, BundleInfo, Cache};
use dotm::config::{self, ConfigPaths, HostSource, WorkspaceSource};
use dotm::state::StatePaths;

mod cli;
mod completion_cli;
mod disk_cli;
mod import_cli;
mod install_cli;
mod key_cli;
mod output;
mod plan_cli;
mod ports_cli;
mod secret_cli;
mod sync_cli;

use cli::{Cli, Command, ConfigCommand, EnvCommand, HostListArgs};
use output::{Output, Tone, clean};

fn run() -> io::Result<u8> {
    let arguments: Vec<_> = env::args_os().collect();
    let cli = match Cli::parse_arguments(&arguments) {
        Ok(cli) => cli,
        Err(error) => return cli::report_error(&arguments, error),
    };
    match cli.command {
        Command::Build(options) => run_build(options),
        Command::Ports(options) => ports_cli::run(options),
        Command::Disk(command) => disk_cli::run(command),
        Command::Installer(command) => install_cli::run(command),
        Command::Config { command } => handle_config(run_config(command)),
        Command::Plan(options) => plan_cli::run(&options, false),
        Command::Apply(options) => plan_cli::run(&options, true),
        Command::Diff(options) => sync_cli::run(&options, None),
        Command::Pull(options) => sync_cli::run(&options.target, Some(&options)),
        Command::SyncRead { host_probe } => sync_cli::serve(host_probe),
        Command::Import(options) => import_cli::run(&options),
        Command::Key(command) => key_cli::key(command),
        Command::Decrypt(options) => key_cli::decrypt(&options),
        Command::Env(EnvCommand::Exec(options)) => options.run(false),
        Command::Secret(command) => secret_cli::run(command),
        Command::Complete { kind } => completion_cli::run(kind),
        Command::ImportRead => import_cli::serve(),
        Command::InitializeState => initialize_state(),
        Command::InstallApply { .. } => plan_cli::install(),
        Command::ActionEnvExec(options) => options.run(true),
    }
}

fn initialize_state() -> io::Result<u8> {
    if !nix::unistd::geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state installation requires root",
        ));
    }
    let state = StatePaths::default();
    let lock = state.lock_apply()?;
    state.initialize_database(&lock).map_err(io::Error::other)?;
    Ok(0)
}

fn run_build(
    HostListArgs {
        mut hosts,
        json,
        color,
    }: HostListArgs,
) -> io::Result<u8> {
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

fn run_config(command: Option<ConfigCommand>) -> Result<(), config::Error> {
    let paths = ConfigPaths::from_environment()?;
    let state = StatePaths::default();
    match command {
        None => show_config(&paths, &state),
        Some(ConfigCommand::Set { setting }) => {
            let [key, value] = setting.as_slice() else {
                unreachable!("clap requires a key and value");
            };
            paths.update(&state, key, Some(value))
        }
        Some(ConfigCommand::Unset { key }) => paths.update(&state, &key, None),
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
