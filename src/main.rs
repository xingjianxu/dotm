use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

use dotm::bundle::{BundleError, BundleInfo, Cache};
use dotm::config::{self, ConfigPaths, HostSource, WorkspaceSource};
use dotm::state::StatePaths;

mod builtin_cli;
mod check_cli;
mod cli;
mod completion_cli;
mod disk_cli;
mod doctor_cli;
mod import_cli;
mod init_cli;
mod inspect_cli;
mod install_cli;
mod key_cli;
mod output;
mod plan_cli;
mod ports_cli;
mod repo_cli;
mod secret_cli;
mod status_cli;
mod sync_cli;

use cli::{Cli, Command, ConfigCommand, EnvCommand, HostListArgs, HostReportArgs};
use output::{Color, HeadingIcon, Output, Tone, clean, eprint_error, pad_right};

fn run() -> io::Result<u8> {
    let arguments: Vec<_> = env::args_os().collect();
    let cli = match Cli::parse_arguments(&arguments) {
        Ok(cli) => cli,
        Err(error) => return cli::report_error(&arguments, error),
    };
    match cli.command {
        Command::Build(options) => run_build(options),
        Command::Builtin(command) => builtin_cli::run(command),
        Command::Check(options) => check_cli::run(options),
        Command::Ports(options) => ports_cli::run(options),
        Command::Disk(command) => disk_cli::run(command),
        Command::Installer(command) => install_cli::run(command),
        Command::Config { command } => handle_config(run_config(command)),
        Command::Plan(options) => plan_cli::run(&options, false),
        Command::Apply(options) => plan_cli::run(&options, true),
        Command::Status(options) => status_cli::run(options),
        Command::Doctor(options) => doctor_cli::run(options),
        Command::Inspect { mode } => dotm::target::inspect::serve(mode),
        Command::Diff(options) => sync_cli::run(&options, None),
        Command::Pull(options) => sync_cli::run(&options.target, Some(&options)),
        Command::Repo(command) => repo_cli::run(command),
        Command::SyncRead { host_probe } => sync_cli::serve(host_probe),
        Command::Init(options) => init_cli::run(&options),
        Command::Import(options) => import_cli::run(&options),
        Command::Key(command) => key_cli::key(command),
        Command::Decrypt(options) => key_cli::decrypt(&options),
        Command::Env(EnvCommand::Exec(options)) => options.run(false),
        Command::Secret(command) => secret_cli::run(command),
        Command::Complete { kind } => completion_cli::run(kind),
        Command::InitializeState => initialize_state(),
        Command::Daemon => dotm::daemon::server::serve_production().map(|()| 0),
        Command::BuildImage { output } => install_cli::serve_build_image(output),
        Command::DiskProvision => disk_cli::serve_provision(),
        Command::ReloadDaemon => reload_daemon(),
        Command::InstallApply { .. } => plan_cli::install(),
        Command::ActionEnvExec(options) => options.run(true),
    }
}

fn initialize_state() -> io::Result<u8> {
    StatePaths::initialize_system_database()?;
    Ok(0)
}

fn reload_daemon() -> io::Result<u8> {
    if !nix::unistd::geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "重载守护进程需要 root 权限",
        ));
    }
    if !std::path::Path::new("/run/systemd/system").is_dir() {
        return Ok(0);
    }
    let systemctl = "/usr/bin/systemctl";
    let status = std::process::Command::new(systemctl)
        .arg("daemon-reload")
        .status()?;
    if !status.success() {
        return Err(io::Error::other("systemctl daemon-reload 执行失败"));
    }
    if std::process::Command::new(systemctl)
        .args(["is-enabled", "-q", "dotm.socket"])
        .status()?
        .success()
    {
        let start = std::process::Command::new(systemctl)
            .args(["start", "dotm.socket"])
            .status()?;
        if !start.success() {
            return Err(io::Error::other("systemctl start dotm.socket 执行失败"));
        }
    }
    if std::process::Command::new(systemctl)
        .args(["is-active", "-q", "dotm.service"])
        .status()?
        .success()
    {
        // Ask the running daemon's main PID to drain gracefully without blocking
        // or signaling in-flight children (for example pacman running via apply).
        let signaled = std::process::Command::new(systemctl)
            .args([
                "kill",
                "--kill-whom=main",
                "--signal=SIGTERM",
                "dotm.service",
            ])
            .status()?
            .success();
        if !signaled
            && std::process::Command::new(systemctl)
                .args(["is-active", "-q", "dotm.service"])
                .status()?
                .success()
        {
            return Err(io::Error::other(
                "systemctl kill dotm.service failed while service remained active",
            ));
        }
    }
    Ok(0)
}

fn run_build(
    HostReportArgs {
        list: HostListArgs {
            mut hosts,
            json,
            color,
        },
        icons,
    }: HostReportArgs,
) -> io::Result<u8> {
    let ui = Output::new(color, false).with_icons(icons);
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
                output::write_error(&mut stderr, color, &error)?;
                exit_code = exit_code.max(error.exit_code());
            }
        }
    }
    Ok(exit_code)
}

fn write_build_result(stdout: &mut impl Write, ui: Output, info: &BundleInfo) -> io::Result<()> {
    writeln!(
        stdout,
        "{} {} {}",
        ui.paint_bold(Tone::Good, "✓"),
        ui.heading(HeadingIcon::Build, format!("主机 {}", clean(&info.host))),
        ui.paint(Tone::Muted, "· 构建完成"),
    )?;
    for (label, value) in [
        ("配置包", clean(&info.path.to_string_lossy())),
        ("SHA-256", info.sha256.clone()),
    ] {
        if 12 + console::measure_text_width(&value) <= ui.width {
            writeln!(
                stdout,
                "  {}  {value}",
                ui.paint(Tone::Muted, pad_right(label, 7))
            )?;
        } else {
            writeln!(stdout, "  {}", ui.paint(Tone::Muted, label))?;
            writeln!(stdout, "    {value}")?;
        }
    }
    Ok(())
}

fn handle_config(result: Result<(), config::Error>) -> io::Result<u8> {
    Ok(match result {
        Ok(()) => 0,
        Err(error) => {
            eprint_error(Color::Auto, &error);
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
            if dotm::daemon::client::try_config_update(key, Some(value))? {
                return Ok(());
            }
            paths.update(&state, key, Some(value))
        }
        Some(ConfigCommand::Unset { key }) => {
            if dotm::daemon::client::try_config_update(&key, None)? {
                return Ok(());
            }
            paths.update(&state, &key, None)
        }
    }
}

fn show_config(paths: &ConfigPaths, state: &StatePaths) -> Result<(), config::Error> {
    let settings = paths.load()?;
    let host = config::effective_host(&settings.machine, state)?;
    let host_source = match host.source {
        HostSource::Preset => format!("预设 ({})", paths.machine.display()),
        HostSource::Binding => format!("绑定 ({})", state.database.display()),
        HostSource::Hostname => "系统主机名".to_owned(),
    };
    let cwd = env::current_dir().map_err(config::Error::Io)?;
    let workspace = settings.user.workspace(&cwd)?;
    let ui = Output::new(Color::Auto, false);
    let mut stdout = io::stdout().lock();
    let result = (|| -> io::Result<()> {
        writeln!(stdout, "{}", ui.paint(Tone::Title, "当前设置"))?;
        let mut write_row = |key: &str, value: String, source: Option<&str>| -> io::Result<()> {
            let key_col = ui.paint(Tone::Muted, pad_right(key, 8));
            match source {
                Some(source)
                    if 16
                        + console::measure_text_width(&value)
                        + console::measure_text_width(source)
                        <= ui.width =>
                {
                    writeln!(
                        stdout,
                        "  {key_col}  {}  {}",
                        pad_right(&value, 18),
                        ui.paint(Tone::Muted, source)
                    )
                }
                Some(source) => {
                    writeln!(stdout, "  {key_col}  {value}")?;
                    writeln!(stdout, "              {}", ui.paint(Tone::Muted, source))
                }
                None => writeln!(stdout, "  {key_col}  {}", ui.paint(Tone::Muted, value)),
            }
        };
        write_row("host", clean(&host.name), Some(&host_source))?;
        match settings.machine.aur_user {
            Some(user) => write_row(
                "aur_user",
                clean(&user),
                Some(&paths.machine.display().to_string()),
            )?,
            None => write_row("aur_user", "(未设置)".to_owned(), None)?,
        }
        match workspace {
            Some(workspace) => {
                let source = match workspace.source {
                    WorkspaceSource::CurrentDirectory => "当前工作区".into(),
                    WorkspaceSource::Config => paths.user.display().to_string(),
                    WorkspaceSource::Installed => "系统工作区".into(),
                };
                write_row(
                    "repo",
                    clean(&workspace.root.to_string_lossy()),
                    Some(&source),
                )?;
            }
            None if let Some(repo) = settings.user.repo.as_ref() => {
                write_row(
                    "repo",
                    clean(&repo.to_string_lossy()),
                    Some(&format!("配置路径无有效工作区 ({})", paths.user.display())),
                )?;
            }
            None => write_row("repo", "(未设置)".to_owned(), None)?,
        }
        let jobs_source = if settings.user.jobs.is_some() {
            paths.user.display().to_string()
        } else {
            "默认".to_owned()
        };
        write_row("jobs", settings.user.jobs().to_string(), Some(&jobs_source))?;

        writeln!(stdout, "\n{}", ui.paint(Tone::Title, "配置文件"))?;
        writeln!(
            stdout,
            "  {}  {}",
            ui.paint(Tone::Muted, pad_right("机器级", 8)),
            paths.machine.display()
        )?;
        writeln!(
            stdout,
            "  {}  {}",
            ui.paint(Tone::Muted, pad_right("用户级", 8)),
            paths.user.display()
        )
    })();
    result.map_err(config::Error::Io)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprint_error(Color::Auto, error);
            ExitCode::FAILURE
        }
    }
}
