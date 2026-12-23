use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, mkdirat};
use nix::unistd::{Gid, Group, fchown, geteuid};
use toml_edit::{DocumentMut, Item};

use crate::build::{self, BuildErrorKind};
use crate::state::{ReadBindingError, StatePaths};
use crate::target::{descriptor_path, open_parent};

pub const SYSTEM_WORKSPACE: &str = "/etc/dotm";
pub const WORKSPACE_CURRENT: &str = ".current";
pub const SYSTEM_CURRENT: &str = "/etc/dotm/.current";
pub(crate) const SYSTEM_ENVIRONMENT_SNAPSHOT: &str = "/var/lib/dotm/environment.json";
pub(crate) const SYSTEM_PAM_ENVIRONMENT: &str = "/etc/security/dotm";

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
    Daemon {
        code: u8,
        message: String,
    },
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Io(_) => 1,
            Self::Entry { source, .. } if source.kind == BuildErrorKind::Io => 1,
            Self::Invalid(_) | Self::Entry { .. } | Self::NoWorkspace => 2,
            Self::State(_) => 3,
            Self::Conflict { .. } => 4,
            Self::Daemon { code, .. } => *code,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => formatter.write_str(message),
            Self::Io(error) => error.fmt(formatter),
            Self::State(error) => write!(formatter, "无法读取主机绑定: {error}"),
            Self::Conflict {
                expected,
                requested,
            } => {
                write!(
                    formatter,
                    "主机绑定冲突: 预期 {expected:?}，实际 {requested:?}"
                )
            }
            Self::Entry { source, hint } => write!(formatter, "{source}；{hint}"),
            Self::NoWorkspace => formatter.write_str(
                "未找到 dotm 工作区；请使用 --workspace <目录>、进入配置仓库，或设置 repo",
            ),
            Self::Daemon { message, .. } => formatter.write_str(message),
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
    pub const MACHINE: &str = "/etc/dotm/.current/config.toml";

    pub fn from_environment() -> Result<Self, Error> {
        let base = match env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
            Some(value) => PathBuf::from(value),
            None => env::home_dir()
                .filter(|home| !home.as_os_str().is_empty())
                .ok_or_else(|| Error::Io(io::Error::other("无法确定当前用户的主目录")))?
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

    pub fn is_machine_key(key: &str) -> bool {
        matches!(key, "host" | "aur_user")
    }

    pub fn update_machine(
        machine_path: &Path,
        state: &StatePaths,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        if !Self::is_machine_key(key) {
            return Err(Error::Invalid(format!(
                "setting {key:?} is not a machine setting"
            )));
        }
        Self {
            machine: machine_path.to_owned(),
            user: PathBuf::new(),
        }
        .update(state, key, value)
    }

    pub fn update(&self, state: &StatePaths, key: &str, value: Option<&str>) -> Result<(), Error> {
        let key: Key = key
            .parse()
            .map_err(|()| Error::Invalid(format!("未知设置项 {key:?}")))?;
        let scope = key.scope();
        let path = match scope {
            Scope::Machine => &self.machine,
            Scope::User => &self.user,
        };
        let item = value.map(|value| key.item(path, value)).transpose()?;
        if let Some(item) = &item {
            parse_value(&mut Settings::default(), path, key, item)?;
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
        let is_system = *path == Path::new(Self::MACHINE);
        let open_directory = || {
            if is_system {
                let directory = if item.is_some() {
                    ensure_current_dir()?
                } else {
                    open_current_dir()?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?
                };
                File::open(descriptor_path(&directory))
            } else {
                if item.is_some() {
                    create_config_dir(parent, scope)?;
                }
                File::open(parent)
            }
        };
        let directory = match open_directory() {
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
        let anchored_parent = is_system.then(|| descriptor_path(&directory));
        let anchored_path = anchored_parent
            .as_ref()
            .map(|parent| parent.join(path.file_name().expect("config file name")));
        let (mut document, mode) = if let Some(file) = &anchored_path {
            read_system_document_for_update(path, file)?
        } else {
            read_document(path)?
        };
        let changed = match item {
            Some(item) => {
                document[key.name()] = item;
                true
            }
            None => document.remove(key.name()).is_some(),
        };
        parse_settings(&document, path, scope)?;
        if changed {
            let mode = mode.unwrap_or(match scope {
                Scope::Machine => 0o644,
                Scope::User => 0o600,
            });
            replace_config(
                anchored_parent.as_deref().unwrap_or(parent),
                anchored_path.as_deref().unwrap_or(path),
                &directory,
                document.to_string().as_bytes(),
                mode,
                is_system,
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
}

#[derive(Clone, Debug, Default)]
pub struct UserSettings {
    pub repo: Option<PathBuf>,
    pub jobs: Option<usize>,
    pub color: Option<String>,
    pub icons: Option<String>,
    pub confirm: Option<bool>,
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
        let installed = Path::new(SYSTEM_WORKSPACE);
        let workspace = fs::read_dir(installed)
            .map_err(|error| path_error(installed, error))
            .and_then(|_| is_workspace(installed));
        match workspace {
            Ok(true) => Ok(Some(Workspace {
                root: installed.to_owned(),
                source: WorkspaceSource::Installed,
            })),
            Ok(false) => Ok(None),
            Err(Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

#[derive(Debug, Default)]
pub struct Settings {
    pub machine: MachineSettings,
    pub user: UserSettings,
}

/// Target-only operations need machine settings even without a user's TOML.
pub fn load_machine(path: &Path) -> Result<MachineSettings, Error> {
    let (document, _) = if path == Path::new(ConfigPaths::MACHINE) {
        let current = Path::new(SYSTEM_CURRENT);
        let parent = open_parent(current)
            .and_then(|workspace| match workspace {
                Some(workspace) => open_system_directory(&workspace, current),
                None => Ok(None),
            })
            .map_err(|error| path_error(path, error))?;
        let Some(parent) = parent else {
            return Ok(MachineSettings::default());
        };
        let anchored_path =
            descriptor_path(&parent).join(path.file_name().expect("config file name"));
        parse_document(path, crate::target::open_regular(&anchored_path))?
    } else {
        read_document(path)?
    };
    Ok(parse_settings(&document, path, Scope::Machine)?.machine)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceSource {
    CommandLine,
    Environment,
    CurrentDirectory,
    Config,
    Installed,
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
    Color,
    Icons,
    Confirm,
}

impl std::str::FromStr for Key {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "host" => Ok(Self::Host),
            "aur_user" => Ok(Self::AurUser),
            "repo" => Ok(Self::Repo),
            "jobs" => Ok(Self::Jobs),
            "color" => Ok(Self::Color),
            "icons" => Ok(Self::Icons),
            "confirm" => Ok(Self::Confirm),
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
            Self::Color => "color",
            Self::Icons => "icons",
            Self::Confirm => "confirm",
        }
    }

    fn scope(self) -> Scope {
        match self {
            Self::Host | Self::AurUser => Scope::Machine,
            Self::Repo | Self::Jobs | Self::Color | Self::Icons | Self::Confirm => Scope::User,
        }
    }

    fn item(self, path: &Path, value: &str) -> Result<Item, Error> {
        match self {
            Self::Jobs => value
                .parse::<i64>()
                .map(toml_edit::value)
                .map_err(|_| invalid_setting(path, self.name(), "需要正整数")),
            Self::Confirm => value
                .parse::<bool>()
                .map(toml_edit::value)
                .map_err(|_| invalid_setting(path, self.name(), "需要 true 或 false")),
            _ => Ok(toml_edit::value(value)),
        }
    }
}

fn parse_settings(document: &DocumentMut, path: &Path, scope: Scope) -> Result<Settings, Error> {
    let mut settings = Settings::default();
    for (name, value) in document.iter() {
        let invalid = |message| invalid_setting(path, name, message);
        let key: Key = name.parse().map_err(|()| invalid("未知设置项"))?;
        if key.scope() != scope {
            return Err(invalid("该设置项属于另一个配置文件"));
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
                .ok_or_else(|| invalid("需要非空的逻辑主机名"))?;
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
        Key::Color => {
            let color = value
                .as_str()
                .filter(|value| matches!(*value, "auto" | "always" | "never"))
                .ok_or_else(|| invalid("需要 auto、always 或 never"))?;
            settings.user.color = Some(color.to_owned());
        }
        Key::Icons => {
            let icons = value
                .as_str()
                .filter(|value| matches!(*value, "auto" | "unicode" | "emoji" | "ascii" | "never"))
                .ok_or_else(|| invalid("需要 auto、unicode、emoji、ascii 或 never"))?;
            settings.user.icons = Some(icons.to_owned());
        }
        Key::Confirm => {
            settings.user.confirm = Some(
                value
                    .as_bool()
                    .ok_or_else(|| invalid("需要布尔值 true 或 false"))?,
            );
        }
    }
    Ok(())
}

fn read_document(path: &Path) -> Result<(DocumentMut, Option<u32>), Error> {
    parse_document(path, File::open(path))
}

fn read_system_document_for_update(
    path: &Path,
    anchored: &Path,
) -> Result<(DocumentMut, Option<u32>), Error> {
    let file = crate::target::open_regular(anchored).and_then(|file| {
        let metadata = file.metadata()?;
        if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o7777 != 0o644 {
            return Err(io::Error::other("expected root:root and mode 0644"));
        }
        Ok(file)
    });
    parse_document(path, file)
}

fn parse_document(
    path: &Path,
    file: io::Result<File>,
) -> Result<(DocumentMut, Option<u32>), Error> {
    use std::io::Read;

    let mut file = match file {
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

const DIRECTORY_FLAGS: OFlag = OFlag::O_PATH
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

pub(crate) fn system_workspace_group() -> io::Result<Gid> {
    Group::from_name("dotm")?
        .map(|group| group.gid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "system group dotm does not exist"))
}

fn protected_directory(
    directory: &File,
    path: &Path,
    root_group: bool,
    allow_group_write: bool,
) -> io::Result<()> {
    let metadata = directory.metadata()?;
    let write_mask = if allow_group_write { 0o002 } else { 0o022 };
    if metadata.uid() != 0 || metadata.mode() & write_mask != 0 || root_group && metadata.gid() != 0
    {
        let requirement = if root_group {
            "root:root"
        } else {
            "root ownership"
        };
        let write_rule = if allow_group_write {
            "no other write access"
        } else {
            "no group or other write access"
        };
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} requires {requirement} and {write_rule}", path.display()),
        ));
    }
    Ok(())
}

pub(crate) fn system_environment_path(path: &Path) -> bool {
    path == Path::new(SYSTEM_ENVIRONMENT_SNAPSHOT) || path.starts_with(SYSTEM_PAM_ENVIRONMENT)
}

pub(crate) fn check_environment_parent(path: &Path, uid: u32, mode: u32) -> io::Result<()> {
    if uid != 0 || mode & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{}: a system environment parent must be root-owned and protected against non-root writes",
                path.display()
            ),
        ));
    }
    Ok(())
}

pub(crate) fn protect_system_parent(
    directory: &File,
    path: &Path,
    destination: &Path,
) -> io::Result<()> {
    if path.starts_with(SYSTEM_CURRENT) {
        protected_directory(directory, path, true, false)?;
    } else if path == Path::new(SYSTEM_WORKSPACE) {
        protected_directory(directory, path, false, true)?;
    } else if system_environment_path(destination) {
        let metadata = directory.metadata()?;
        check_environment_parent(path, metadata.uid(), metadata.mode())?;
    }
    Ok(())
}

fn open_system_directory(parent: &File, path: &Path) -> io::Result<Option<File>> {
    let name = path.file_name().expect("system directory name");
    match openat(parent, name, DIRECTORY_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(Errno::ENOENT) => Ok(None),
        Err(Errno::ELOOP | Errno::ENOTDIR) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: expected a real directory", path.display()),
        )),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn open_current_dir() -> io::Result<Option<File>> {
    open_parent(Path::new(ConfigPaths::MACHINE))
}

pub fn ensure_system_workspace_dir() -> io::Result<File> {
    if !geteuid().is_root() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let workspace = Path::new(SYSTEM_WORKSPACE);
    let etc = open_parent(workspace)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    protected_directory(&etc, Path::new("/etc"), false, false)?;
    if let Some(directory) = open_system_directory(&etc, workspace)? {
        protected_directory(&directory, workspace, false, true)?;
        Ok(directory)
    } else {
        create_system_directory(&etc, workspace, system_workspace_group()?, 0o771)
    }
}

pub(crate) fn ensure_current_dir() -> io::Result<File> {
    if let Some(directory) = open_current_dir()? {
        return Ok(directory);
    }
    let directory = ensure_system_workspace_dir()?;
    create_system_directory(
        &directory,
        Path::new(SYSTEM_CURRENT),
        Gid::from_raw(0),
        0o755,
    )
}

fn create_system_directory(parent: &File, path: &Path, gid: Gid, mode: u32) -> io::Result<File> {
    let name = path.file_name().expect("system directory name");
    let created = match mkdirat(parent, name, Mode::S_IRWXU) {
        Ok(()) => true,
        Err(Errno::EEXIST) => false,
        Err(error) => return Err(error.into()),
    };
    let directory = open_system_directory(parent, path)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    protected_directory(
        &directory,
        path,
        !created && gid.as_raw() == 0,
        path == Path::new(SYSTEM_WORKSPACE),
    )?;
    if created {
        let opened = File::open(descriptor_path(&directory))?;
        fchown(&opened, None, Some(gid))?;
        opened.set_permissions(fs::Permissions::from_mode(mode))?;
        opened.sync_all()?;
        File::open(descriptor_path(parent))?.sync_all()?;
    }
    Ok(directory)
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
    is_system: bool,
) -> io::Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    if is_system {
        fchown(temporary.as_file(), None, Some(Gid::from_raw(0)))?;
    }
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

pub fn is_workspace(path: &Path) -> Result<bool, Error> {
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
