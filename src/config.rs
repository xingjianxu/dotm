use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table};

use crate::build::{self, BuildErrorKind};
use crate::state::{ReadBindingError, StatePaths};

#[derive(Debug)]
pub enum Error {
    Invalid(String),
    Io(io::Error),
    State(ReadBindingError),
    Conflict {
        expected: String,
        requested: String,
    },
    Entry {
        source: build::BuildError,
        hint: &'static str,
    },
    NoWorkspace,
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Io(_) => 1,
            Self::Entry { source, .. } if source.kind == BuildErrorKind::Io => 1,
            Self::Invalid(_) | Self::Entry { .. } | Self::NoWorkspace => 2,
            Self::State(_) => 3,
            Self::Conflict { .. } => 4,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => formatter.write_str(message),
            Self::Io(error) => error.fmt(formatter),
            Self::State(error) => write!(formatter, "cannot read host binding: {error}"),
            Self::Conflict { expected, requested } => {
                write!(formatter, "host binding conflict: {expected:?} vs {requested:?}")
            }
            Self::Entry { source, hint } => write!(formatter, "{source}; {hint}"),
            Self::NoWorkspace => formatter.write_str(
                "no dotm workspace found; enter a configuration repository or run dotm config set repo <absolute-path>",
            ),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub struct ConfigPaths {
    pub machine: PathBuf,
    pub user: PathBuf,
}

impl ConfigPaths {
    pub const MACHINE: &str = "/etc/dotm/config.toml";

    pub fn from_environment() -> Result<Self, Error> {
        let base = match env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
            Some(value) => PathBuf::from(value),
            None => env::home_dir()
                .filter(|home| !home.as_os_str().is_empty())
                .ok_or_else(|| {
                    Error::Io(io::Error::other(
                        "cannot determine the current user's home directory",
                    ))
                })?
                .join(".config"),
        };
        Ok(Self {
            machine: Self::MACHINE.into(),
            user: base.join("dotm/config.toml"),
        })
    }

    pub fn load(&self) -> Result<Settings, Error> {
        let machine = load_machine(&self.machine)?;
        Ok(Settings {
            machine,
            user: self.load_user()?,
        })
    }

    pub fn load_user(&self) -> Result<UserSettings, Error> {
        let (document, _) = read_document(&self.user)?;
        Ok(parse_settings(&document, &self.user, Scope::User)?.user)
    }

    pub fn update(&self, state: &StatePaths, key: &str, value: Option<&str>) -> Result<(), Error> {
        let name = key;
        let account = name.strip_prefix("user_age_identities.");
        let key: Key = account
            .map_or(name, |_| "user_age_identities")
            .parse()
            .map_err(|()| Error::Invalid(format!("unknown setting {key:?}")))?;
        let scope = key.scope();
        let path = match scope {
            Scope::Machine => &self.machine,
            Scope::User => &self.user,
        };
        if key == Key::UserAgeIdentities && !account.is_some_and(valid_identity_account) {
            return Err(invalid_setting(
                path,
                name,
                "expected user_age_identities.<account>",
            ));
        }
        let item = value.map(|value| key.item(path, value)).transpose()?;
        if let Some(item) = &item {
            if account.is_some() {
                identity_path(path, name, item)?;
            } else {
                parse_value(&mut Settings::default(), path, key, item)?;
            }
        }
        let _apply_lock = if key == Key::Host {
            let lock = state.lock_apply().map_err(Error::Io)?;
            if let Some(requested) = value {
                let binding = state.read_binding().map_err(Error::State)?;
                check_target_host(requested, None, binding.as_deref())?;
            }
            Some(lock)
        } else {
            None
        };
        let parent = path
            .parent()
            .ok_or_else(|| Error::Io(io::Error::other("configuration path has no parent")))?;
        if item.is_some() {
            create_config_dir(parent, scope).map_err(|error| path_error(parent, error))?;
        }
        let directory = match File::open(parent) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound && item.is_none() => {
                return Ok(());
            }
            Err(error) => return Err(path_error(parent, error)),
        };
        // Serialize read-modify-write across keys, including across atomic renames.
        directory
            .lock()
            .map_err(|error| path_error(parent, error))?;
        let (mut document, mode) = read_document(path)?;
        let changed = if let Some(account) = account {
            let table = match &item {
                Some(_) => Some(
                    document
                        .entry(key.name())
                        .or_insert(Item::Table(Table::new())),
                ),
                None => document.get_mut(key.name()),
            };
            match table {
                Some(table) => {
                    let table = table.as_table_like_mut().ok_or_else(|| {
                        invalid_setting(path, key.name(), "expected a table of account paths")
                    })?;
                    let changed = match item {
                        Some(item) => {
                            table.insert(account, item);
                            true
                        }
                        None => table.remove(account).is_some(),
                    };
                    if table.is_empty() {
                        document.remove(key.name());
                    }
                    changed
                }
                None => false,
            }
        } else {
            match item {
                Some(item) => {
                    document[key.name()] = item;
                    true
                }
                None => document.remove(key.name()).is_some(),
            }
        };
        parse_settings(&document, path, scope)?;
        if changed {
            let mode = mode.unwrap_or(match scope {
                Scope::Machine => 0o644,
                Scope::User => 0o600,
            });
            replace_config(
                parent,
                path,
                &directory,
                document.to_string().as_bytes(),
                mode,
            )
            .map_err(|error| path_error(path, error))?;
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct MachineSettings {
    pub host: Option<String>,
    pub aur_user: Option<String>,
    pub host_age_identity: Option<PathBuf>,
    pub user_age_identities: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Default)]
pub struct UserSettings {
    pub repo: Option<PathBuf>,
    pub jobs: Option<usize>,
    pub age_identity: Option<PathBuf>,
}

impl UserSettings {
    pub fn jobs(&self) -> usize {
        self.jobs.unwrap_or(4)
    }

    pub fn workspace(&self, cwd: &Path) -> Result<Option<Workspace>, Error> {
        for candidate in cwd.ancestors() {
            if is_workspace(candidate)? {
                return Ok(Some(Workspace {
                    root: candidate.to_owned(),
                    source: WorkspaceSource::CurrentDirectory,
                }));
            }
        }
        if let Some(repo) = &self.repo
            && is_workspace(repo)?
        {
            return Ok(Some(Workspace {
                root: repo.clone(),
                source: WorkspaceSource::Config,
            }));
        }
        Ok(None)
    }
}

#[derive(Debug, Default)]
pub struct Settings {
    pub machine: MachineSettings,
    pub user: UserSettings,
}

/// Target-only operations need machine settings even without a user's TOML.
pub fn load_machine(path: &Path) -> Result<MachineSettings, Error> {
    let (document, _) = read_document(path)?;
    Ok(parse_settings(&document, path, Scope::Machine)?.machine)
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkspaceSource {
    CurrentDirectory,
    Config,
}

#[derive(Debug)]
pub struct Workspace {
    pub root: PathBuf,
    pub source: WorkspaceSource,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HostSource {
    Preset,
    Binding,
    Hostname,
}

#[derive(Debug)]
pub struct EffectiveHost {
    pub name: String,
    pub source: HostSource,
}

#[derive(Debug)]
pub struct HostSelection {
    pub host: EffectiveHost,
    pub entry: String,
}

pub fn effective_host(
    machine: &MachineSettings,
    state: &StatePaths,
) -> Result<EffectiveHost, Error> {
    let bound = state.read_binding().map_err(Error::State)?;
    effective_host_with_binding(machine, bound)
}

pub fn effective_host_with_binding(
    machine: &MachineSettings,
    bound: Option<String>,
) -> Result<EffectiveHost, Error> {
    if let Some(preset) = &machine.host {
        check_target_host(preset, None, bound.as_deref())?;
        Ok(EffectiveHost {
            name: preset.clone(),
            source: HostSource::Preset,
        })
    } else if let Some(name) = bound {
        Ok(EffectiveHost {
            name,
            source: HostSource::Binding,
        })
    } else {
        let hostname = nix::unistd::gethostname().map_err(|error| Error::Io(error.into()))?;
        let name = hostname
            .into_string()
            .map_err(|_| Error::Io(io::Error::other("system hostname is not valid UTF-8")))?;
        Ok(EffectiveHost {
            name,
            source: HostSource::Hostname,
        })
    }
}

pub fn select_local_host(
    workspace: &Path,
    machine: &MachineSettings,
    state: &StatePaths,
) -> Result<HostSelection, Error> {
    select_host_entry(workspace, effective_host(machine, state)?)
}

pub fn select_host_entry(workspace: &Path, host: EffectiveHost) -> Result<HostSelection, Error> {
    let entry = build::find_host_entry(workspace, &host.name).map_err(|source| {
        let hint = match source.kind {
            BuildErrorKind::MissingHostEntry if host.source == HostSource::Binding => {
                "check the entry for the bound host in the current workspace"
            }
            BuildErrorKind::MissingHostEntry => {
                "use dotm config set host <name> to choose a configuration"
            }
            BuildErrorKind::DuplicateHostEntry => "keep exactly one host entry",
            _ => "check the current workspace and host selection",
        };
        Error::Entry { source, hint }
    })?;
    Ok(HostSelection {
        host,
        entry: entry.path,
    })
}

/// Verify a requested target or bundle host against both local identifiers.
pub fn check_target_host(
    requested: &str,
    preset: Option<&str>,
    bound: Option<&str>,
) -> Result<(), Error> {
    if let (Some(bound), Some(preset)) = (bound, preset)
        && bound != preset
    {
        return Err(Error::Conflict {
            expected: bound.to_owned(),
            requested: preset.to_owned(),
        });
    }
    if let Some(expected) = [bound, preset]
        .into_iter()
        .flatten()
        .find(|name| *name != requested)
    {
        return Err(Error::Conflict {
            expected: expected.to_owned(),
            requested: requested.to_owned(),
        });
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Machine,
    User,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Host,
    AurUser,
    Repo,
    Jobs,
    AgeIdentity,
    HostAgeIdentity,
    UserAgeIdentities,
}

impl std::str::FromStr for Key {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "host" => Ok(Self::Host),
            "aur_user" => Ok(Self::AurUser),
            "repo" => Ok(Self::Repo),
            "jobs" => Ok(Self::Jobs),
            "age_identity" => Ok(Self::AgeIdentity),
            "host_age_identity" => Ok(Self::HostAgeIdentity),
            "user_age_identities" => Ok(Self::UserAgeIdentities),
            _ => Err(()),
        }
    }
}

impl Key {
    fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::AurUser => "aur_user",
            Self::Repo => "repo",
            Self::Jobs => "jobs",
            Self::AgeIdentity => "age_identity",
            Self::HostAgeIdentity => "host_age_identity",
            Self::UserAgeIdentities => "user_age_identities",
        }
    }

    fn scope(self) -> Scope {
        match self {
            Self::Host | Self::AurUser | Self::HostAgeIdentity | Self::UserAgeIdentities => {
                Scope::Machine
            }
            Self::Repo | Self::Jobs | Self::AgeIdentity => Scope::User,
        }
    }

    fn item(self, path: &Path, value: &str) -> Result<Item, Error> {
        match self {
            Self::Jobs => value
                .parse::<i64>()
                .map(toml_edit::value)
                .map_err(|_| invalid_setting(path, self.name(), "expected a positive integer")),
            _ => Ok(toml_edit::value(value)),
        }
    }
}

fn parse_settings(document: &DocumentMut, path: &Path, scope: Scope) -> Result<Settings, Error> {
    let mut settings = Settings::default();
    for (name, value) in document.iter() {
        let invalid = |message| invalid_setting(path, name, message);
        let key: Key = name.parse().map_err(|()| invalid("unknown setting"))?;
        if key.scope() != scope {
            return Err(invalid("setting belongs in the other configuration file"));
        }
        parse_value(&mut settings, path, key, value)?;
    }
    Ok(settings)
}

fn parse_value(settings: &mut Settings, path: &Path, key: Key, value: &Item) -> Result<(), Error> {
    let invalid = |message| invalid_setting(path, key.name(), message);
    match key {
        Key::Host => {
            let host = value
                .as_str()
                .filter(|host| build::valid_host_name(host))
                .ok_or_else(|| invalid("expected a non-empty logical host name"))?;
            settings.machine.host = Some(host.to_owned());
        }
        Key::AurUser => {
            let user = value
                .as_str()
                .filter(|user| {
                    !user.is_empty()
                        && *user != "root"
                        && !user.contains(['/', ':'])
                        && !user
                            .chars()
                            .any(|character| character.is_whitespace() || character.is_control())
                })
                .ok_or_else(|| invalid("expected a non-root account name"))?;
            settings.machine.aur_user = Some(user.to_owned());
        }
        Key::Repo => {
            let repo = value
                .as_str()
                .filter(|repo| !repo.contains('\0'))
                .map(PathBuf::from)
                .filter(|repo| repo.is_absolute())
                .ok_or_else(|| invalid("expected an absolute repository path"))?;
            settings.user.repo = Some(repo);
        }
        Key::Jobs => {
            let jobs = value
                .as_integer()
                .and_then(|jobs| usize::try_from(jobs).ok())
                .filter(|jobs| *jobs > 0)
                .ok_or_else(|| invalid("expected a positive integer"))?;
            settings.user.jobs = Some(jobs);
        }
        Key::AgeIdentity => {
            settings.user.age_identity = Some(identity_path(path, key.name(), value)?)
        }
        Key::HostAgeIdentity => {
            settings.machine.host_age_identity = Some(identity_path(path, key.name(), value)?)
        }
        Key::UserAgeIdentities => {
            let table = value
                .as_table_like()
                .ok_or_else(|| invalid("expected a table of account paths"))?;
            for (account, value) in table.iter() {
                let entry = format!("{}.{account}", key.name());
                if !valid_identity_account(account) {
                    return Err(invalid_setting(path, &entry, "expected an account name"));
                }
                settings
                    .machine
                    .user_age_identities
                    .insert(account.to_owned(), identity_path(path, &entry, value)?);
            }
        }
    }
    Ok(())
}

fn valid_identity_account(account: &str) -> bool {
    !account.is_empty()
        && !matches!(account, "." | "..")
        && !account.contains(['/', ':'])
        && !account
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

fn identity_path(config: &Path, name: &str, value: &Item) -> Result<PathBuf, Error> {
    value
        .as_str()
        .filter(|value| {
            !value.contains('\0') && !matches!(value.rsplit('/').next(), Some("" | "."))
        })
        .map(PathBuf::from)
        .filter(|path| {
            path.is_absolute()
                && path.file_name().is_some()
                && !path
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
        })
        .ok_or_else(|| {
            invalid_setting(
                config,
                name,
                "expected an absolute identity file path without '..'",
            )
        })
}

fn read_document(path: &Path) -> Result<(DocumentMut, Option<u32>), Error> {
    use std::io::Read;

    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((DocumentMut::new(), None));
        }
        Err(error) => return Err(path_error(path, error)),
    };
    let mode = file
        .metadata()
        .map_err(|error| path_error(path, error))?
        .permissions()
        .mode()
        & 0o777;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| path_error(path, error))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| Error::Invalid(format!("{}: {error}", path.display())))?;
    let document = text
        .parse()
        .map_err(|error| Error::Invalid(format!("{}: {error}", path.display())))?;
    Ok((document, Some(mode)))
}

fn create_config_dir(parent: &Path, scope: Scope) -> io::Result<()> {
    if scope == Scope::User {
        return fs::create_dir_all(parent);
    }
    if let Some(ancestor) = parent.parent() {
        fs::create_dir_all(ancestor)?;
    }
    match fs::create_dir(parent) {
        Ok(()) => fs::set_permissions(parent, fs::Permissions::from_mode(0o755)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn replace_config(
    parent: &Path,
    path: &Path,
    directory: &File,
    bytes: &[u8],
    mode: u32,
) -> io::Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    directory.sync_all()
}

fn invalid_setting(path: &Path, name: &str, message: &str) -> Error {
    Error::Invalid(format!("{}: {name}: {message}", path.display()))
}

fn path_error(path: &Path, error: io::Error) -> Error {
    Error::Io(io::Error::new(
        error.kind(),
        format!("{}: {error}", path.display()),
    ))
}

fn is_workspace(path: &Path) -> Result<bool, Error> {
    for (marker, directory) in [("hosts", true), ("hosts.rb", false)] {
        let candidate = path.join(marker);
        match fs::metadata(&candidate) {
            Ok(metadata) if directory && metadata.is_dir() || !directory && metadata.is_file() => {
                return Ok(true);
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(path_error(&candidate, error)),
        }
    }
    Ok(false)
}
