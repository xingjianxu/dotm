use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::Path;

use clap::{Args, Subcommand, ValueEnum};
use dotm::target::environment::{self, CurrentEnvironment, EffectiveEnvironment, Layer, PathRule};
use serde_json::json;

use crate::cli::ExecArgs;
use crate::output::{HeadingIcon, Output, Tone, clean};
use crate::runtime::RuntimeContext;

#[derive(Args)]
pub(super) struct EnvArgs {
    #[command(subcommand)]
    command: Option<EnvCommand>,
    /// 输出机器可读的 JSON
    #[arg(long, conflicts_with = "argv")]
    json: bool,
    /// 在已部署环境中执行程序及其参数
    #[arg(last = true, num_args = 1.., value_name = "PROGRAM")]
    argv: Vec<OsString>,
}

#[derive(Subcommand)]
enum EnvCommand {
    /// 在已部署环境中执行程序
    #[command(override_usage = "dotm env exec -- <PROGRAM> [ARGS]...")]
    Exec(ExecArgs),
    /// 输出适合当前 shell 的环境赋值语句
    Export {
        /// 输出语法，默认根据 SHELL 选择
        #[arg(long, value_enum)]
        shell: Option<Shell>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Shell {
    Sh,
    Fish,
}

pub(super) fn run(args: EnvArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match args.command {
        Some(EnvCommand::Exec(exec)) => exec.run(false),
        None if !args.argv.is_empty() => ExecArgs { argv: args.argv }.run(false),
        command => {
            let snapshot = match environment::inspect_current() {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let code = match error.kind() {
                        io::ErrorKind::PermissionDenied => 3,
                        io::ErrorKind::InvalidData => 4,
                        _ => 1,
                    };
                    return crate::report_command_error(
                        code,
                        &error,
                        args.json.then_some("env"),
                        ctx.color,
                    );
                }
            };
            let mut out = io::stdout().lock();
            match command {
                Some(EnvCommand::Export { shell }) => write_export(
                    &mut out,
                    shell.unwrap_or_else(default_shell),
                    snapshot.effective,
                )?,
                None if args.json => {
                    let paths = snapshot.effective.path.as_ref().map(|paths| {
                        paths
                            .iter()
                            .map(|path| path.to_string_lossy())
                            .collect::<Vec<_>>()
                    });
                    crate::write_json(
                        &mut out,
                        &json!({
                            "schema_version": 1,
                            "command": "env",
                            "exit_code": 0,
                            "system": snapshot.system,
                            "user": snapshot.user,
                            "effective": {"vars": snapshot.effective.vars, "path": paths},
                        }),
                    )?;
                }
                None => write_environment(&mut out, ctx, &snapshot)?,
                Some(EnvCommand::Exec(_)) => unreachable!("exec handled above"),
            }
            Ok(0)
        }
    }
}

fn write_environment(
    out: &mut impl Write,
    ctx: &RuntimeContext,
    snapshot: &CurrentEnvironment,
) -> io::Result<()> {
    let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
    if snapshot.system.is_none() && snapshot.user.is_none() {
        return writeln!(out, "没有已部署的环境变量");
    }
    write_layer(out, ui, "系统层", snapshot.system.as_ref())?;
    write_layer(out, ui, "当前用户层", snapshot.user.as_ref())?;
    writeln!(
        out,
        "{}",
        ui.heading(HeadingIcon::Environment, "合并后的已部署环境")
    )?;
    for (name, value) in &snapshot.effective.vars {
        writeln!(out, "  {name}={}", clean(value))?;
    }
    if let Some(path) = &snapshot.effective.path {
        writeln!(
            out,
            "  PATH={}",
            clean(
                &std::env::join_paths(path)
                    .map_err(io::Error::other)?
                    .to_string_lossy()
            )
        )?;
    }
    Ok(())
}

fn write_layer(
    out: &mut impl Write,
    ui: Output,
    title: &str,
    layer: Option<&Layer>,
) -> io::Result<()> {
    let Some(layer) = layer else { return Ok(()) };
    writeln!(out, "{}", ui.heading(HeadingIcon::Environment, title))?;
    for (name, value) in &layer.vars {
        writeln!(out, "  {name}={}", clean(value))?;
    }
    match &layer.path {
        Some(PathRule::Replace { replace }) => {
            writeln!(
                out,
                "  {} {}",
                ui.paint(Tone::Muted, "PATH 替换"),
                clean(&replace.join(":"))
            )?;
        }
        Some(PathRule::Modify { prepend, append }) => {
            for (label, paths) in [("PATH 前置", prepend), ("PATH 追加", append)] {
                if !paths.is_empty() {
                    writeln!(
                        out,
                        "  {} {}",
                        ui.paint(Tone::Muted, label),
                        clean(&paths.join(":"))
                    )?;
                }
            }
        }
        None => {}
    }
    Ok(())
}

fn default_shell() -> Shell {
    if std::env::var_os("SHELL")
        .as_deref()
        .and_then(|shell| Path::new(shell).file_name())
        == Some(OsStr::new("fish"))
    {
        Shell::Fish
    } else {
        Shell::Sh
    }
}

fn write_export(
    out: &mut impl Write,
    shell: Shell,
    environment: EffectiveEnvironment,
) -> io::Result<()> {
    for (name, value) in environment.vars {
        match shell {
            Shell::Sh => write!(out, "export {name}=")?,
            Shell::Fish => write!(out, "set -gx {name} ")?,
        }
        write_quoted(out, shell, value.as_bytes())?;
        end_statement(out, shell)?;
    }
    if let Some(paths) = environment.path {
        match shell {
            Shell::Sh => {
                write!(out, "export PATH=")?;
                let path = std::env::join_paths(paths).map_err(io::Error::other)?;
                write_quoted(out, shell, path.as_encoded_bytes())?;
            }
            Shell::Fish => {
                write!(out, "set -gx PATH")?;
                for entry in paths {
                    write!(out, " ")?;
                    write_quoted(out, shell, entry.as_encoded_bytes())?;
                }
            }
        }
        end_statement(out, shell)?;
    }
    Ok(())
}

fn end_statement(out: &mut impl Write, shell: Shell) -> io::Result<()> {
    match shell {
        Shell::Sh => writeln!(out),
        Shell::Fish => writeln!(out, ";"),
    }
}

fn write_quoted(out: &mut impl Write, shell: Shell, value: &[u8]) -> io::Result<()> {
    out.write_all(b"'")?;
    let mut raw_start = 0;
    for (index, byte) in value.iter().enumerate() {
        let escape: &[u8] = match (shell, byte) {
            (Shell::Sh, b'\'') => b"'\\''",
            (Shell::Fish, b'\'') => b"\\'",
            (Shell::Fish, b'\\') => b"\\\\",
            _ => continue,
        };
        out.write_all(&value[raw_start..index])?;
        out.write_all(escape)?;
        raw_start = index + 1;
    }
    out.write_all(&value[raw_start..])?;
    out.write_all(b"'")
}
