use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use nix::fcntl::{AT_FDCWD, AtFlags};
use nix::libc::{O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK};
use nix::unistd::{AccessFlags, Group, Uid, faccessat, fchown, getegid, geteuid, getgroups};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::build::valid_host_name;
use crate::target::ResourceKind;

mod actions;
mod apply;
mod disk_directories;
pub(crate) mod disks;
pub(crate) mod inspect;
mod installation;
pub(crate) mod login_shells;
mod migration;
pub(crate) mod originals;
pub(crate) mod package_config;
pub(crate) mod sync;
mod withdrawal;
pub(crate) use apply::{ApplyStore, GeneratedPublication};
pub(crate) use installation::{InstalledPackages, PackageGroups};
pub use withdrawal::ManagedSnapshot;
pub(crate) use withdrawal::{DeletionIntent, PamBlock, WithdrawalRecords};

/// Create the singleton table as part of apply's state schema transaction.
pub const HOST_BINDING_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS host_binding (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    host TEXT NOT NULL
)";

/// Create alongside the host binding schema when apply initializes the database.
pub const MANAGED_RESOURCES_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS managed_resources (
    path TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('file', 'directory', 'symlink'))
)";

pub type ManagedResources = BTreeMap<PathBuf, ResourceKind>;

const SYSTEM_STATE_ROOT: &str = "/var/lib/dotm";
const SYSTEM_DATABASE: &str = "/var/lib/dotm/state/state.db";
const SYSTEM_APPLY_LOCK: &str = "/run/dotm/apply.lock";
const INSTALL_APPLY_LOCK: &str = "/var/lib/dotm/install.lock";

#[derive(Clone, Debug)]
pub struct StatePaths {
    pub database: PathBuf,
    pub apply_lock: PathBuf,
}

impl StatePaths {
    /// Use the apply lock without creating it or adjusting ownership and permissions.
    pub fn lock_sync_read_only(&self) -> io::Result<Option<File>> {
        self.read_lock(true)
    }

    fn read_lock(&self, wait: bool) -> io::Result<Option<File>> {
        let open = || -> io::Result<File> {
            let parent = crate::target::open_parent(&self.apply_lock)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            let name = self.apply_lock.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid apply lock path")
            })?;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                .open(crate::target::descriptor_path(&parent).join(name))?;
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.nlink() != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "apply lock must be a regular file with one link",
                ));
            }
            if self.apply_lock == Path::new(SYSTEM_APPLY_LOCK)
                || self.apply_lock == Path::new(INSTALL_APPLY_LOCK)
            {
                check_system_owner(&metadata, true)?;
            }
            if wait {
                file.lock_shared()?;
            } else {
                file.try_lock_shared().map_err(io::Error::from)?;
            }
            Ok(file)
        };
        match open() {
            Ok(lock) => Ok(Some(lock)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::symlink_metadata(&self.database) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error),
                    Ok(_) => Err(uninitialized_lock()),
                }
            }
            Err(error) => Err(io::Error::new(
                error.kind(),
                format!("{}: {error}", self.apply_lock.display()),
            )),
        }
    }

    pub fn installation() -> Self {
        Self {
            apply_lock: PathBuf::from(INSTALL_APPLY_LOCK),
            ..Self::default()
        }
    }
}

impl Default for StatePaths {
    fn default() -> Self {
        Self {
            database: PathBuf::from(SYSTEM_DATABASE),
            apply_lock: PathBuf::from(SYSTEM_APPLY_LOCK),
        }
    }
}

#[derive(Debug)]
pub enum ReadBindingError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Sqlite {
        path: PathBuf,
        source: rusqlite::Error,
    },
    InvalidHost {
        path: PathBuf,
        host: String,
    },
}

impl fmt::Display for ReadBindingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Sqlite { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::InvalidHost { path, host } => {
                write!(
                    formatter,
                    "{}: invalid stored host {host:?}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for ReadBindingError {}

impl ReadBindingError {
    pub fn permission_denied(&self) -> bool {
        matches!(self, Self::Io { source, .. } if source.kind() == io::ErrorKind::PermissionDenied)
    }

    fn needs_rollback(&self) -> bool {
        matches!(self, Self::Sqlite { source: rusqlite::Error::SqliteFailure(error, _), .. }
            if error.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
    }
}

/// An exclusive host-wide flock. Dropping the guard releases the lock.
#[derive(Debug)]
pub struct ApplyLock {
    _file: File,
}

impl ApplyLock {
    pub fn inherit_in(&self, command: &mut Command) {
        let fd = self._file.as_raw_fd();
        // The account update may outlive apply. Keep other apply processes behind
        // the same open-file-description lock until the account command exits.
        // Only the child's descriptor flag changes.
        unsafe {
            command.pre_exec(move || {
                if nix::libc::fcntl(fd, nix::libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

impl StatePaths {
    /// Read an existing binding without creating or changing the state database.
    pub fn read_binding(&self) -> Result<Option<String>, ReadBindingError> {
        let Some(connection) = self.open_read_only()? else {
            return Ok(None);
        };
        self.binding(&connection)
    }

    /// The local apply command needs a binding even before it knows which package to build.
    /// On an interrupted rollback journal, recover under the same lock used by execution.
    pub fn read_binding_before_apply(&self) -> Result<Option<String>, ReadBindingError> {
        match self.read_binding() {
            Err(error) if error.needs_rollback() => {
                let lock = self.lock_apply().map_err(|source| ReadBindingError::Io {
                    path: self.apply_lock.clone(),
                    source,
                })?;
                self.read_apply_binding(&lock)
            }
            result => result,
        }
    }

    pub(crate) fn read_apply_binding(
        &self,
        _lock: &ApplyLock,
    ) -> Result<Option<String>, ReadBindingError> {
        match self.read_binding() {
            Err(error) if error.needs_rollback() => {
                self.check_apply_writable()
                    .map_err(|source| ReadBindingError::Io {
                        path: self.database.clone(),
                        source,
                    })?;
                let recovered = Connection::open_with_flags(
                    &self.database,
                    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
                )
                .map_err(|error| self.read_sqlite_error(error))?;
                self.binding(&recovered)
            }
            result => result,
        }
    }

    fn binding(&self, connection: &Connection) -> Result<Option<String>, ReadBindingError> {
        let sqlite_error = |source| self.read_sqlite_error(source);
        if !table_exists(connection, "host_binding").map_err(sqlite_error)? {
            if self.database == Path::new(SYSTEM_DATABASE)
                && connection
                    .pragma_query_value(None, "page_count", |row| row.get::<_, u64>(0))
                    .map_err(sqlite_error)?
                    != 0
            {
                return Err(ReadBindingError::Io {
                    path: self.database.clone(),
                    source: io::Error::new(
                        io::ErrorKind::InvalidData,
                        "state schema is missing the host_binding table",
                    ),
                });
            }
            return Ok(None);
        }
        let host: Option<String> = connection
            .query_row(
                "SELECT host FROM host_binding WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_error)?;
        if let Some(host) = host.as_ref().filter(|host| !valid_host_name(host)) {
            return Err(ReadBindingError::InvalidHost {
                path: self.database.clone(),
                host: host.clone(),
            });
        }
        Ok(host)
    }

    /// Read managed paths without creating a database, tables, or a journal.
    pub fn read_managed_resources(&self) -> Result<ManagedResources, ReadBindingError> {
        let Some(connection) = self.open_read_only()? else {
            return Ok(ManagedResources::new());
        };
        Self::managed_resources(&connection).map_err(|source| self.read_sqlite_error(source))
    }

    /// Read from an already open SQLite connection, including apply's lock-protected snapshot.
    pub fn managed_resources(connection: &Connection) -> rusqlite::Result<ManagedResources> {
        if !table_exists(connection, "managed_resources")? {
            return Ok(ManagedResources::new());
        }
        let mut statement = connection.prepare("SELECT path, kind FROM managed_resources")?;
        statement
            .query_map([], |row| {
                let path: String = row.get(0)?;
                let kind: String = row.get(1)?;
                let kind = match kind.as_str() {
                    "file" => ResourceKind::File,
                    "directory" => ResourceKind::Directory,
                    "symlink" => ResourceKind::Symlink,
                    _ => {
                        return Err(rusqlite::Error::InvalidColumnType(
                            1,
                            kind,
                            rusqlite::types::Type::Text,
                        ));
                    }
                };
                let path = PathBuf::from(path);
                if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
                    return Err(rusqlite::Error::InvalidPath(path));
                }
                Ok((path, kind))
            })?
            .collect()
    }

    fn read_sqlite_error(&self, source: rusqlite::Error) -> ReadBindingError {
        ReadBindingError::Sqlite {
            path: self.database.clone(),
            source,
        }
    }

    fn open_read_only(&self) -> Result<Option<Connection>, ReadBindingError> {
        let io_error = |source| ReadBindingError::Io {
            path: self.database.clone(),
            source,
        };
        if self.database == Path::new(SYSTEM_DATABASE) {
            migration::require_migrated().map_err(io_error)?;
            if system_state_root(false).map_err(io_error)?.is_none() {
                return Ok(None);
            }
        }
        let metadata = match fs::symlink_metadata(&self.database) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        if !metadata.is_file() {
            return Err(io_error(io::Error::other(
                "state database is not a regular file",
            )));
        }
        // Closing an independently opened descriptor could release SQLite's POSIX locks.
        faccessat(
            AT_FDCWD,
            &self.database,
            AccessFlags::R_OK,
            AtFlags::AT_EACCESS,
        )
        .map_err(|error| io_error(error.into()))?;
        Connection::open_with_flags(
            &self.database,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map(Some)
        .map_err(|source| self.read_sqlite_error(source))
    }

    /// Acquire the same host lock used by apply and config changes to host.
    pub fn lock_apply(&self) -> io::Result<ApplyLock> {
        let result = open_apply_lock(&self.apply_lock, true);
        result.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("{}: {error}", self.apply_lock.display()),
            )
        })
    }
}

fn table_exists(connection: &Connection, table: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )
}

fn open_apply_lock(path: &Path, wait: bool) -> io::Result<ApplyLock> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("lock has no parent directory"))?;
    let privileged = geteuid().is_root();
    let install_lock = path == Path::new(INSTALL_APPLY_LOCK);
    let system_lock = install_lock || path == Path::new(SYSTEM_APPLY_LOCK);
    let group = if install_lock {
        Group::from_gid(nix::unistd::Gid::from_raw(0))?
    } else if privileged || system_lock {
        Group::from_name("dotm")?
    } else {
        None
    };
    if install_lock {
        if system_state_root(privileged)?.is_none() {
            return Err(uninitialized_lock());
        }
    } else if privileged {
        match DirBuilder::new().mode(0o2775).create(parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let directory = match OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW)
        .open(parent)
    {
        Err(error) if system_lock && !privileged && error.kind() == io::ErrorKind::NotFound => {
            return Err(uninitialized_lock());
        }
        result => result?,
    };
    if system_lock && !install_lock {
        check_system_permissions(&directory, 0o2775, group.as_ref(), false)?;
    } else if !install_lock {
        set_lock_permissions(&directory, 0o2775, group.as_ref())?;
    }

    let open_existing = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(path)
    };
    let file = match open_existing() {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound && privileged => {
            let temporary = tempfile::NamedTempFile::new_in(parent)?;
            set_lock_permissions(
                temporary.as_file(),
                if install_lock { 0o600 } else { 0o660 },
                group.as_ref(),
            )?;
            // Publish a ready inode without replacing a lock another caller may already hold.
            match temporary.persist_noclobber(path) {
                Ok(file) => file,
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    open_existing()?
                }
                Err(error) => return Err(error.error),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(uninitialized_lock());
        }
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("apply lock is not a regular file"));
    }
    if system_lock {
        check_system_permissions(
            &file,
            if install_lock { 0o600 } else { 0o660 },
            group.as_ref(),
            true,
        )?;
    } else {
        set_lock_permissions(&file, 0o660, group.as_ref())?;
    }
    if wait {
        file.lock()?;
    } else {
        file.try_lock().map_err(io::Error::from)?;
    }
    Ok(ApplyLock { _file: file })
}

fn system_state_root(create: bool) -> io::Result<Option<File>> {
    let path = Path::new(SYSTEM_STATE_ROOT);
    let directory = if create {
        migration::ensure_directory(path, 0o755)?
    } else {
        match OpenOptions::new()
            .read(true)
            .custom_flags(O_DIRECTORY | O_NOFOLLOW)
            .open(path)
        {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    };
    let metadata = directory.metadata()?;
    if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o7777 != 0o755 {
        return Err(io::Error::other(
            "/var/lib/dotm must be a root:root directory with mode 0755; run sudo dotm __initialize-state to migrate the old state layout",
        ));
    }
    Ok(Some(directory))
}

fn uninitialized_lock() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "apply lock must be initialized by the system installer or root",
    )
}

fn check_system_permissions(
    file: &File,
    mode: u32,
    group: Option<&Group>,
    regular_file: bool,
) -> io::Result<()> {
    let metadata = file.metadata()?;
    if geteuid().is_root() {
        check_system_owner(&metadata, regular_file)?;
        return set_lock_permissions(file, mode, group);
    }
    check_installed_permissions(&metadata, mode, group, regular_file)
}

fn check_system_owner(metadata: &fs::Metadata, regular_file: bool) -> io::Result<()> {
    if metadata.uid() != 0 || regular_file && metadata.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "system state path must be root-owned and regular files must have one link",
        ));
    }
    Ok(())
}

fn check_installed_permissions(
    metadata: &fs::Metadata,
    mode: u32,
    group: Option<&Group>,
    regular_file: bool,
) -> io::Result<()> {
    check_system_owner(metadata, regular_file)?;
    if metadata.mode() & 0o7777 != mode
        || group.is_none_or(|group| metadata.gid() != group.gid.as_raw())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "system state path requires the installed dotm group and permissions",
        ));
    }
    Ok(())
}

fn set_lock_permissions(file: &File, mode: u32, group: Option<&Group>) -> io::Result<()> {
    let metadata = file.metadata()?;
    if let Some(group) = group
        && (metadata.uid() != 0 || metadata.gid() != group.gid.as_raw())
    {
        fchown(file, Some(Uid::from_raw(0)), Some(group.gid))?;
        return file.set_permissions(fs::Permissions::from_mode(mode));
    }
    if metadata.mode() & 0o7777 != mode {
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}
