use std::collections::BTreeMap;
use std::io::{self, Write};

use dotm::config::{self, ConfigPaths, HostSource, Settings, WorkspaceSource};
use dotm::state::StatePaths;
use serde::Serialize;
use serde_json::{Value, json};

use crate::cli::{ConfigArgs, ConfigCommand};
use crate::output::{Output, Tone, clean, pad_right};
use crate::runtime::RuntimeContext;
use crate::{handle_config, report_command_error, write_json};

const KEYS: [&str; 7] = [
    "host", "aur_user", "repo", "jobs", "color", "icons", "confirm",
];

pub(super) fn run(args: ConfigArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    match args.command {
        None => query(None, args.json, ctx),
        Some(ConfigCommand::Get { key, json }) => query(Some(&key), json, ctx),
        Some(ConfigCommand::Set { setting }) => {
            let [key, value] = setting.as_slice() else {
                unreachable!("clap requires a key and value");
            };
            handle_config(update(key, Some(value)), ctx.color)
        }
        Some(ConfigCommand::Unset { key }) => handle_config(update(&key, None), ctx.color),
    }
}

fn update(key: &str, value: Option<&str>) -> Result<(), config::Error> {
    if dotm::daemon::client::try_config_update(key, value)? {
        return Ok(());
    }
    ConfigPaths::from_environment()?.update(&StatePaths::default(), key, value)
}

#[derive(Default, Serialize)]
struct Setting {
    value: Value,
    source: Option<String>,
}

impl Setting {
    fn new<T: Serialize>(value: T, source: impl Into<String>) -> Self {
        Self {
            value: json!(value),
            source: Some(source.into()),
        }
    }
}

fn query(key: Option<&str>, json: bool, ctx: &RuntimeContext) -> io::Result<u8> {
    let command = if key.is_some() {
        "config_get"
    } else {
        "config"
    };
    let result = read(key, json, command, ctx);
    match result {
        Ok(code) => Ok(code),
        Err(error) => report_command_error(
            error.exit_code(),
            &error,
            json.then_some(command),
            ctx.color,
        ),
    }
}

fn read(
    key: Option<&str>,
    json: bool,
    command: &str,
    ctx: &RuntimeContext,
) -> Result<u8, config::Error> {
    if let Some(key) = key
        && !KEYS.contains(&key)
    {
        return Err(config::Error::Invalid(format!("未知设置项 {key:?}")));
    }
    let paths = ConfigPaths::from_environment()?;
    let settings = ctx.settings()?;
    let view = View {
        ctx,
        paths,
        settings,
    };
    let mut stdout = io::stdout().lock();
    if let Some(key) = key {
        let setting = view.get(key)?;
        let code = u8::from(setting.value.is_null());
        if json {
            write_json(
                &mut stdout,
                &json!({
                    "schema_version": 1, "command": command, "exit_code": code,
                    "key": key, "value": setting.value, "source": setting.source,
                }),
            )
            .map_err(config::Error::Io)?;
        } else if code == 0 {
            writeln!(stdout, "{}", value_text(&setting.value)).map_err(config::Error::Io)?;
        }
        return Ok(code);
    }
    let rows = KEYS
        .into_iter()
        .map(|key| view.get(key).map(|setting| (key, setting)))
        .collect::<Result<Vec<_>, _>>()?;
    if json {
        let settings: BTreeMap<_, _> = rows.into_iter().collect();
        write_json(
            &mut stdout,
            &json!({
                "schema_version": 1, "command": command, "exit_code": 0, "settings": settings,
                "files": {
                    "machine": view.paths.machine.to_string_lossy(),
                    "user": view.paths.user.to_string_lossy()
                },
            }),
        )
        .map_err(config::Error::Io)?;
    } else {
        write_text(&mut stdout, ctx, &rows, &view.paths).map_err(config::Error::Io)?;
    }
    Ok(0)
}

struct View<'a> {
    ctx: &'a RuntimeContext,
    paths: ConfigPaths,
    settings: Settings,
}

impl View<'_> {
    fn get(&self, key: &str) -> Result<Setting, config::Error> {
        let user = &self.settings.user;
        let user_file = self.paths.user.display().to_string();
        let user_source = |configured: bool| {
            if configured {
                user_file.as_str()
            } else {
                "默认"
            }
        };
        Ok(match key {
            "host" => {
                let state = StatePaths::default();
                let host = config::effective_host(&self.settings.machine, &state)?;
                let source = match host.source {
                    HostSource::Preset => format!("预设 ({})", self.paths.machine.display()),
                    HostSource::Binding => format!("绑定 ({})", state.database.display()),
                    HostSource::Hostname => "系统主机名".to_owned(),
                };
                Setting::new(host.name, source)
            }
            "aur_user" => self
                .settings
                .machine
                .aur_user
                .as_ref()
                .map_or_else(Setting::default, |account| {
                    Setting::new(account, self.paths.machine.display().to_string())
                }),
            "repo" => match self.ctx.workspace(user)? {
                Some(workspace) => {
                    let source = match workspace.source {
                        WorkspaceSource::CommandLine => "--workspace",
                        WorkspaceSource::Environment => "DOTM_WORKSPACE",
                        WorkspaceSource::CurrentDirectory => "当前工作区",
                        WorkspaceSource::Config => &user_file,
                        WorkspaceSource::Installed => "系统工作区",
                    };
                    Setting::new(workspace.root.to_string_lossy(), source)
                }
                None => Setting::default(),
            },
            "jobs" => Setting::new(user.jobs(), user_source(user.jobs.is_some())),
            "color" => Setting::new(
                user.color.as_deref().unwrap_or("auto"),
                user_source(user.color.is_some()),
            ),
            "icons" => Setting::new(
                user.icons.as_deref().unwrap_or("auto"),
                user_source(user.icons.is_some()),
            ),
            "confirm" => Setting::new(
                user.confirm.unwrap_or(false),
                user_source(user.confirm.is_some()),
            ),
            _ => unreachable!("config query validates its key"),
        })
    }
}

fn value_text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn write_text(
    stdout: &mut impl Write,
    ctx: &RuntimeContext,
    rows: &[(&str, Setting)],
    paths: &ConfigPaths,
) -> io::Result<()> {
    let ui = Output::new(ctx.color, false);
    writeln!(stdout, "{}", ui.paint(Tone::Title, "当前设置"))?;
    for (key, setting) in rows {
        let value = if setting.value.is_null() {
            "(未设置)".to_owned()
        } else {
            clean(&value_text(&setting.value))
        };
        let key = ui.paint(Tone::Muted, pad_right(key, 8));
        let source = setting.source.as_deref().unwrap_or_default();
        if source.is_empty() {
            writeln!(stdout, "  {key}  {value}")?;
        } else if 16 + console::measure_text_width(&value) + console::measure_text_width(source)
            <= ui.width
        {
            writeln!(
                stdout,
                "  {key}  {}  {}",
                pad_right(&value, 18),
                ui.paint(Tone::Muted, source)
            )?;
        } else {
            writeln!(stdout, "  {key}  {value}")?;
            writeln!(stdout, "              {}", ui.paint(Tone::Muted, source))?;
        }
    }
    writeln!(stdout, "\n{}", ui.paint(Tone::Title, "配置文件"))?;
    for (label, path) in [("机器级", &paths.machine), ("用户级", &paths.user)] {
        writeln!(
            stdout,
            "  {}  {}",
            ui.paint(Tone::Muted, pad_right(label, 8)),
            path.display()
        )?;
    }
    Ok(())
}
