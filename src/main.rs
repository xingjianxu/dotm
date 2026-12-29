use std::env;
use std::io::{self, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::ExitCode;

use dotm::bundle::{BundleError, BundleInfo, Cache};
use dotm::config;
use dotm::state::StatePaths;
use serde_json::json;

mod builtin_cli;
mod check_cli;
mod cli;
mod completion_cli;
mod config_cli;
mod disk_cli;
mod doctor_cli;
mod env_cli;
mod import_cli;
mod init_cli;
mod inspect_cli;
mod install_cli;
mod networks_cli;
mod output;
mod plan_cli;
mod ports_cli;
mod query_cli;
mod repo_cli;
mod runtime;
mod secret_cli;
mod status_cli;
mod sync_cli;

use cli::{Cli, Command, HostReportArgs};
use output::{Color, HeadingIcon, Output, Tone, clean, eprint_error, pad_right};
use runtime::RuntimeContext;

fn run() -> io::Result<u8> {
    let arguments: Vec<_> = env::args_os().collect();
    let cli = match Cli::parse_arguments(&arguments) {
        Ok(cli) => cli,
        Err(error) => return cli::report_error(&arguments, error),
    };
    if matches!(cli.command, Command::Update) {
        return run_update();
    }
    let internal = matches!(
        &cli.command,
        Command::Target(_)
            | Command::Inspect { .. }
            | Command::SyncRead { .. }
            | Command::InitializeState
            | Command::Daemon
            | Command::BuildImage { .. }
            | Command::DiskProvision
            | Command::InitializeDiskDirectories
            | Command::ReloadDaemon
            | Command::InstallApply { .. }
            | Command::Complete {
                kind: completion_cli::Kind::Syntax,
            }
            | Command::ActionEnvExec(_)
    );
    let color = cli.global.color.unwrap_or_default();
    let ctx = match RuntimeContext::resolve(cli.global, internal) {
        Ok(ctx) => ctx,
        Err(_) if matches!(cli.command, Command::Complete { .. }) => return Ok(2),
        Err(error) => {
            if let Command::Repo(args) = &cli.command
                && repo_cli::report_context_error(args, &error)?
            {
                return Ok(error.exit_code());
            }
            if let Command::Import(args) = &cli.command
                && import_cli::report_context_error(args, &error)?
            {
                return Ok(error.exit_code());
            }
            if let Command::Init(args) = &cli.command
                && init_cli::report_context_error(args, &error)?
            {
                return Ok(error.exit_code());
            }
            return report_command_error(
                error.exit_code(),
                &error,
                cli.json_command.as_deref(),
                color,
            );
        }
    };
    match cli.command {
        Command::Build(options) => run_build(options, &ctx),
        Command::Builtin(options) => builtin_cli::run(options, &ctx),
        Command::Check(options) => check_cli::run(options, &ctx),
        Command::Networks(options) => networks_cli::run(options, &ctx),
        Command::Ports(options) => ports_cli::run(options, &ctx),
        Command::Disk(command) => disk_cli::run(command, &ctx),
        Command::Installer(command) => install_cli::run(command, &ctx),
        Command::Update => unreachable!("update runs without a workspace context"),
        Command::Config(options) => config_cli::run(options, &ctx),
        Command::Plan(options) => plan_cli::run_plan(&options, &ctx),
        Command::Apply(options) => plan_cli::run_apply(&options, &ctx),
        Command::Target(options) => plan_cli::run_target(&options, &ctx),
        Command::Status(options) => status_cli::run(options, &ctx),
        Command::Doctor(options) => doctor_cli::run(options, &ctx),
        Command::Inspect { mode } => dotm::target::inspect::serve(mode),
        Command::Sync(options) => sync_cli::run(options, &ctx),
        Command::Repo(command) => repo_cli::run(command, &ctx),
        Command::SyncRead { host_probe } => sync_cli::serve(host_probe),
        Command::Init(options) => init_cli::run(&options, &ctx),
        Command::Import(options) => import_cli::run(&options, &ctx),
        Command::Secret(command) => secret_cli::run(command, &ctx),
        Command::Env(options) => env_cli::run(options, &ctx),
        Command::Complete { kind } => completion_cli::run(kind, &ctx),
        Command::InitializeState => initialize_state(),
        Command::Daemon => dotm::daemon::server::serve_production().map(|()| 0),
        Command::BuildImage { output } => install_cli::serve_build_image(output),
        Command::DiskProvision => disk_cli::serve_provision(),
        Command::InitializeDiskDirectories => dotm::target::run_disk_directory_initialization(),
        Command::ReloadDaemon => reload_daemon(),
        Command::InstallApply { .. } => plan_cli::install(),
        Command::ActionEnvExec(options) => options.run(true),
    }
}

fn run_update() -> io::Result<u8> {
    let script = dotm::resources::root().join("scripts/release/channel.sh");
    let status = std::process::Command::new("bash")
        .arg(script)
        .arg("install-latest")
        .status()?;
    Ok(status.code().unwrap_or(128 + status.signal().unwrap_or(0)) as u8)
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

fn run_build(options: HostReportArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let json = options.json.then_some("build");
    let selection = prepare_build(
        !options.selector.all && options.selector.hosts.is_empty(),
        ctx,
    )
    .and_then(|(workspace, local_host)| {
        let hosts = match local_host {
            Some(host) => vec![host],
            None => options.selector.selected(&workspace)?,
        };
        Ok((workspace, hosts))
    });
    let (workspace, hosts) = match selection {
        Ok(selection) => selection,
        Err(error) => return report_command_error(error.exit_code(), &error, json, ctx.color),
    };
    let cache = match Cache::from_environment() {
        Ok(cache) => cache.for_batch(),
        Err(error) => return report_command_error(1, &error, json, ctx.color),
    };
    let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut exit_code = 0;
    let mut printed_host = false;
    let mut reports = Vec::new();
    for host in hosts {
        match cache.build(&workspace, &host) {
            Ok(output) => {
                stderr.write_all(&output.logs)?;
                if json.is_some() {
                    let mut report = json!({
                        "host": host,
                        "status": "ok",
                        "exit_code": 0,
                        "path": output.info.path.to_string_lossy(),
                        "sha256": output.info.sha256,
                        "workspace_fingerprint": output.info.workspace_fingerprint,
                        "errors": [],
                    });
                    if let Some(resolution) = output.info.resolution {
                        report["resolution"] = serde_json::to_value(resolution)?;
                    }
                    reports.push(report);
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
                let code = error.exit_code();
                if json.is_some() {
                    output::write_error(&mut stderr, Color::Never, &error)?;
                    reports.push(json!({
                        "host": host,
                        "status": "error",
                        "exit_code": code,
                        "errors": [error.to_string()],
                    }));
                } else {
                    output::write_error(&mut stderr, ctx.color, &error)?;
                }
                exit_code = exit_code.max(code);
            }
        }
    }
    if json.is_some() {
        write_json(
            &mut stdout,
            &json!({"schema_version": 1, "command": "build", "exit_code": exit_code, "hosts": reports}),
        )?;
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

fn handle_config(result: Result<(), config::Error>, color: Color) -> io::Result<u8> {
    match result {
        Ok(()) => Ok(0),
        Err(error) => report_command_error(error.exit_code(), &error, None, color),
    }
}

fn write_json(writer: &mut impl Write, report: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, report)?;
    writeln!(writer)
}

fn report_command_error(
    code: u8,
    error: &impl std::fmt::Display,
    command: Option<&str>,
    color: Color,
) -> io::Result<u8> {
    if let Some(command) = command {
        output::write_error(&mut io::stderr().lock(), Color::Never, error)?;
        let mut report = json!({
            "schema_version": 1,
            "command": command,
            "exit_code": code,
            "errors": [error.to_string()],
        });
        if matches!(
            command,
            "build" | "plan" | "apply" | "status" | "doctor" | "check"
        ) {
            report["hosts"] = json!([]);
        }
        write_json(&mut io::stdout().lock(), &report)?;
    } else {
        output::write_error(&mut io::stderr().lock(), color, error)?;
    }
    Ok(code)
}

fn prepare_build(
    local: bool,
    ctx: &RuntimeContext,
) -> Result<(PathBuf, Option<String>), config::Error> {
    let settings = ctx.settings()?;
    let workspace = ctx
        .workspace(&settings.user)?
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

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprint_error(Color::Auto, error);
            ExitCode::FAILURE
        }
    }
}
