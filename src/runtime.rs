use std::{env, fs};

use dotm::config::{self, ConfigPaths, Error, Settings, UserSettings, Workspace, WorkspaceSource};

use crate::cli::GlobalArgs;
use crate::output::{Color, IconMode};

pub(super) struct RuntimeContext {
    explicit_workspace: Option<Workspace>,
    user: Option<UserSettings>,
    pub color: Color,
    pub icons: IconMode,
}

impl RuntimeContext {
    pub fn resolve(args: GlobalArgs, internal: bool) -> Result<Self, Error> {
        let explicit_workspace = if internal {
            None
        } else {
            let request = args
                .workspace
                .map(|path| (path, WorkspaceSource::CommandLine))
                .or_else(|| {
                    env::var_os("DOTM_WORKSPACE")
                        .filter(|path| !path.is_empty())
                        .map(|path| (path.into(), WorkspaceSource::Environment))
                });
            if let Some((path, source)) = request {
                let setting = match source {
                    WorkspaceSource::CommandLine => "--workspace",
                    _ => "DOTM_WORKSPACE",
                };
                let invalid = || {
                    Error::Invalid(format!(
                        "{setting} 指定的目录不是 dotm 工作区: {}",
                        path.display()
                    ))
                };
                let root = fs::canonicalize(&path).map_err(|_| invalid())?;
                if !config::is_workspace(&root).map_err(|_| invalid())? {
                    return Err(invalid());
                }
                Some(Workspace { root, source })
            } else {
                None
            }
        };

        // Load preferences independently from machine settings. Commands that
        // edit settings must be able to repair an invalid user configuration.
        let user = if internal {
            None
        } else {
            ConfigPaths::from_environment()
                .and_then(|paths| paths.load_user())
                .ok()
        };
        let color = user.as_ref().and_then(|user| user.color.as_deref());
        let icons = user.as_ref().and_then(|user| user.icons.as_deref());
        Ok(Self {
            explicit_workspace,
            color: Color::resolve_with_config(args.color, color),
            icons: IconMode::resolve_with_config(args.icons, icons),
            user,
        })
    }

    pub fn user_settings(&self) -> Result<UserSettings, Error> {
        match &self.user {
            Some(user) => Ok(user.clone()),
            None => ConfigPaths::from_environment()?.load_user(),
        }
    }

    pub fn settings(&self) -> Result<Settings, Error> {
        Ok(Settings {
            machine: config::load_machine(&ConfigPaths::from_environment()?.machine)?,
            user: self.user_settings()?,
        })
    }

    pub fn has_explicit_workspace(&self) -> bool {
        self.explicit_workspace.is_some()
    }

    pub fn workspace(&self, user: &UserSettings) -> Result<Option<Workspace>, Error> {
        if let Some(workspace) = &self.explicit_workspace {
            return Ok(Some(Workspace {
                root: workspace.root.clone(),
                source: workspace.source,
            }));
        }
        user.workspace(&env::current_dir().map_err(Error::Io)?)
    }
}
