use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::unistd::geteuid;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};

use super::{ApplyLock, ApplyStore, ReadBindingError, SYSTEM_DATABASE, StatePaths};

// Only the administrator may persist authority for later account changes.
const SYSTEM_LOGIN_SHELL_DATABASE: &str = "/var/lib/dotm/login-shells.db";

const SCHEMA: &str = "
    CREATE TABLE managed_login_shells (
        name TEXT PRIMARY KEY NOT NULL,
        uid INTEGER NOT NULL,
        shell TEXT NOT NULL,
        on_withdrawal TEXT NOT NULL
    );
    CREATE TABLE login_shell_intents (
        name TEXT PRIMARY KEY NOT NULL,
        uid INTEGER NOT NULL,
        before_shell TEXT NOT NULL,
        after_shell TEXT NOT NULL,
        on_withdrawal TEXT
    );
";

#[derive(Debug, Default)]
pub(crate) struct LoginShellState {
    pub managed: BTreeMap<String, ManagedLoginShell>,
    pub pending: BTreeMap<String, LoginShellIntent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedLoginShell {
    pub uid: u32,
    pub shell: String,
    pub on_withdrawal: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoginShellIntent {
    pub uid: u32,
    pub before: String,
    pub after: String,
    pub on_withdrawal: Option<String>,
}

pub(super) struct LoginShellDatabase {
    pub(super) path: PathBuf,
    system: bool,
}

impl LoginShellDatabase {
    pub(super) fn new(paths: &StatePaths) -> Self {
        let system = paths.database == Path::new(SYSTEM_DATABASE);
        let path = if system {
            PathBuf::from(SYSTEM_LOGIN_SHELL_DATABASE)
        } else {
            let mut sidecar = paths.database.as_os_str().to_owned();
            sidecar.push(".login-shells");
            PathBuf::from(sidecar)
        };
        Self { path, system }
    }

    fn directory(&self) -> &Path {
        self.path.parent().expect("an apply database has a parent")
    }

    fn check_directory(&self) -> io::Result<bool> {
        match fs::symlink_metadata(self.directory()) {
            Ok(metadata)
                if metadata.is_dir()
                    && (!self.system
                        || (metadata.uid() == 0
                            && metadata.gid() == 0
                            && metadata.mode() & 0o7777 == 0o755)) =>
            {
                Ok(true)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "login shell state requires a directory, owned and writable only by root on the system path",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn check_file(&self) -> io::Result<bool> {
        if !self.check_directory()? {
            return Ok(false);
        }
        match fs::symlink_metadata(&self.path) {
            Ok(metadata)
                if metadata.is_file()
                    && (!self.system
                        || (metadata.uid() == 0
                            && metadata.gid() == 0
                            && metadata.mode() & 0o7777 == 0o644
                            && metadata.nlink() == 1)) =>
            {
                Ok(true)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "login shell state must be a regular file, owned and writable only by root on the system path",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn open(&self, access: OpenFlags) -> Result<Option<Connection>, ReadBindingError> {
        if !self.check_file().map_err(|error| self.io_error(error))? {
            return Ok(None);
        }
        Connection::open_with_flags(&self.path, access | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map(Some)
            .map_err(|error| self.sqlite_error(error))
    }

    pub(super) fn inspect_counts(
        &self,
        check_integrity: bool,
    ) -> Result<(u64, u64), ReadBindingError> {
        let Some(connection) = self.open(OpenFlags::SQLITE_OPEN_READ_ONLY)? else {
            return Ok((0, 0));
        };
        let read = || -> rusqlite::Result<(u64, u64)> {
            super::inspect::configure_reader(&connection)?;
            let transaction = connection.unchecked_transaction()?;
            if check_integrity {
                super::inspect::quick_check(&transaction)?;
            }
            let count = |query| transaction.query_row(query, [], |row| row.get(0));
            Ok((
                count("SELECT COUNT(*) FROM managed_login_shells")?,
                count("SELECT COUNT(*) FROM login_shell_intents")?,
            ))
        };
        read().map_err(|error| self.sqlite_error(error))
    }

    fn check_writer(&self) -> Result<(), ReadBindingError> {
        if self.system && !geteuid().is_root() {
            return Err(self.io_error(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "updating login shell state requires administrator privileges",
            )));
        }
        Ok(())
    }

    fn create(&self) -> Result<Connection, ReadBindingError> {
        let io_error = |error| self.io_error(error);
        let sqlite_error = |error| self.sqlite_error(error);
        let directory = self.directory();
        if self.system && !self.check_directory().map_err(io_error)? {
            DirBuilder::new()
                .mode(0o755)
                .create(directory)
                .map_err(io_error)?;
            fs::set_permissions(directory, Permissions::from_mode(0o755)).map_err(io_error)?;
            File::open(directory.parent().expect("system state parent"))
                .and_then(|parent| parent.sync_all())
                .map_err(io_error)?;
        }
        let temporary = tempfile::NamedTempFile::new_in(directory).map_err(io_error)?;
        let mut connection = Connection::open_with_flags(
            temporary.path(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sqlite_error)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        transaction.execute_batch(SCHEMA).map_err(sqlite_error)?;
        transaction.commit().map_err(sqlite_error)?;
        drop(connection);
        if self.system {
            temporary
                .as_file()
                .set_permissions(Permissions::from_mode(0o644))
                .map_err(io_error)?;
        }
        temporary.as_file().sync_all().map_err(io_error)?;
        temporary
            .persist_noclobber(&self.path)
            .map_err(|error| self.io_error(error.error))?;
        File::open(directory)
            .and_then(|parent| parent.sync_all())
            .map_err(io_error)?;
        self.open(OpenFlags::SQLITE_OPEN_READ_WRITE)?
            .ok_or_else(|| {
                self.io_error(io::Error::new(
                    io::ErrorKind::NotFound,
                    "login shell state disappeared",
                ))
            })
    }

    fn read(&self, flags: OpenFlags) -> Result<LoginShellState, ReadBindingError> {
        let Some(connection) = self.open(flags)? else {
            return Ok(LoginShellState::default());
        };
        let read = || -> rusqlite::Result<_> {
            let transaction = connection.unchecked_transaction()?;
            let managed = transaction
                .prepare("SELECT name, uid, shell, on_withdrawal FROM managed_login_shells")?
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        ManagedLoginShell {
                            uid: row.get(1)?,
                            shell: row.get(2)?,
                            on_withdrawal: row.get(3)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let pending = transaction
                .prepare(
                    "SELECT name, uid, before_shell, after_shell, on_withdrawal
                     FROM login_shell_intents",
                )?
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        LoginShellIntent {
                            uid: row.get(1)?,
                            before: row.get(2)?,
                            after: row.get(3)?,
                            on_withdrawal: row.get(4)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            transaction.commit()?;
            Ok(LoginShellState { managed, pending })
        };
        read().map_err(|error| self.sqlite_error(error))
    }

    fn update(
        &self,
        create: bool,
        update: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>,
    ) -> Result<bool, ReadBindingError> {
        self.check_writer()?;
        let mut connection = match self.open(OpenFlags::SQLITE_OPEN_READ_WRITE)? {
            Some(connection) => connection,
            None if create => self.create()?,
            None => return Ok(false),
        };
        let write = || -> rusqlite::Result<()> {
            connection.pragma_update(None, "synchronous", "FULL")?;
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            update(&transaction)?;
            transaction.commit()
        };
        write()
            .map(|()| true)
            .map_err(|error| self.sqlite_error(error))
    }

    fn io_error(&self, source: io::Error) -> ReadBindingError {
        ReadBindingError::Io {
            path: self.path.clone(),
            source,
        }
    }

    fn sqlite_error(&self, source: rusqlite::Error) -> ReadBindingError {
        ReadBindingError::Sqlite {
            path: self.path.clone(),
            source,
        }
    }
}

pub(super) fn read(
    paths: &StatePaths,
    lock: Option<&ApplyLock>,
) -> Result<LoginShellState, ReadBindingError> {
    let database = LoginShellDatabase::new(paths);
    match database.read(OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Err(error) if lock.is_some() && error.needs_rollback() => {
            database.check_writer()?;
            database.read(OpenFlags::SQLITE_OPEN_READ_WRITE)
        }
        result => result,
    }
}

impl ApplyStore<'_> {
    pub(crate) fn begin_login_shell(
        &mut self,
        name: &str,
        intent: &LoginShellIntent,
    ) -> Result<(), ReadBindingError> {
        LoginShellDatabase::new(self.paths).update(true, |tx| {
            tx.execute(
                "INSERT INTO login_shell_intents (name, uid, before_shell, after_shell, on_withdrawal)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![name, intent.uid, intent.before, intent.after, intent.on_withdrawal],
            )?;
            Ok(())
        }).map(drop)
    }

    pub(crate) fn finish_login_shell(
        &mut self,
        name: &str,
        intent: &LoginShellIntent,
    ) -> Result<(), ReadBindingError> {
        let database = LoginShellDatabase::new(self.paths);
        let finished = database.update(false, |tx| {
            let removed = tx.execute(
                "DELETE FROM login_shell_intents WHERE name = ?1 AND uid = ?2
                    AND before_shell = ?3 AND after_shell = ?4 AND on_withdrawal IS ?5",
                params![name, intent.uid, intent.before, intent.after, intent.on_withdrawal],
            )?;
            if removed != 1 {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            if let Some(on_withdrawal) = &intent.on_withdrawal {
                tx.execute(
                    "INSERT INTO managed_login_shells (name, uid, shell, on_withdrawal)
                     VALUES (?1, ?2, ?3, ?4) ON CONFLICT (name) DO UPDATE SET
                         uid = excluded.uid, shell = excluded.shell, on_withdrawal = excluded.on_withdrawal",
                    params![name, intent.uid, intent.after, on_withdrawal],
                )?;
            } else {
                tx.execute("DELETE FROM managed_login_shells WHERE name = ?1", [name])?;
            }
            Ok(())
        })?;
        if !finished {
            return Err(database.io_error(io::Error::new(
                io::ErrorKind::NotFound,
                "login shell state disappeared before recording the change",
            )));
        }
        Ok(())
    }

    pub(crate) fn clear_login_shell_intent(&mut self, name: &str) -> Result<(), ReadBindingError> {
        LoginShellDatabase::new(self.paths)
            .update(false, |tx| {
                tx.execute("DELETE FROM login_shell_intents WHERE name = ?1", [name])?;
                Ok(())
            })
            .map(drop)
    }

    pub(crate) fn forget_login_shell(&mut self, name: &str) -> Result<(), ReadBindingError> {
        LoginShellDatabase::new(self.paths)
            .update(false, |tx| {
                tx.execute("DELETE FROM login_shell_intents WHERE name = ?1", [name])?;
                tx.execute("DELETE FROM managed_login_shells WHERE name = ?1", [name])?;
                Ok(())
            })
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::symlink;

    use rusqlite::Connection;

    use super::super::{ApplyStore, StatePaths, table_exists};
    use super::{LoginShellDatabase, LoginShellIntent, ManagedLoginShell, SCHEMA};

    fn fixture() -> (tempfile::TempDir, StatePaths) {
        let root = tempfile::tempdir().unwrap();
        let paths = StatePaths {
            database: root.path().join("state.db"),
            apply_lock: root.path().join("apply.lock"),
        };
        File::create(&paths.apply_lock).unwrap();
        (root, paths)
    }

    #[test]
    fn login_shells_read_legacy_database_without_creating_tables() {
        let (_root, paths) = fixture();
        let connection = Connection::open(&paths.database).unwrap();
        connection
            .execute_batch(super::super::MANAGED_RESOURCES_SCHEMA)
            .unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert!(snapshot.login_shells.managed.is_empty());
        assert!(snapshot.login_shells.pending.is_empty());
        assert!(!table_exists(&connection, "managed_login_shells").unwrap());
        assert!(!table_exists(&connection, "login_shell_intents").unwrap());
        assert!(!LoginShellDatabase::new(&paths).path.exists());

        // The general database can be written by the dotm group.
        connection.execute_batch(SCHEMA).unwrap();
        connection.execute(
            "INSERT INTO managed_login_shells VALUES ('root', 0, '/usr/bin/fish', '/usr/bin/bash')",
            [],
        ).unwrap();
        assert!(
            paths
                .read_managed_snapshot()
                .unwrap()
                .login_shells
                .managed
                .is_empty()
        );
    }

    #[test]
    fn login_shells_reject_a_sidecar_symlink() {
        let (root, paths) = fixture();
        let other = root.path().join("other.db");
        Connection::open(&other)
            .unwrap()
            .execute_batch(SCHEMA)
            .unwrap();
        symlink(&other, LoginShellDatabase::new(&paths).path).unwrap();
        let error = paths.read_managed_snapshot().err().unwrap();
        assert!(error.to_string().contains("must be a regular file"));
    }

    #[test]
    fn login_shells_persist_intents_and_resolve_tracking_under_the_apply_lock() {
        let (_root, paths) = fixture();
        File::create(&paths.database).unwrap();
        let switch = LoginShellIntent {
            uid: 1001,
            before: "/usr/bin/bash".into(),
            after: "/usr/bin/fish".into(),
            on_withdrawal: Some("/usr/bin/bash".into()),
        };
        let rollback = LoginShellIntent {
            uid: 1001,
            before: switch.after.clone(),
            after: switch.before.clone(),
            on_withdrawal: None,
        };

        {
            let lock = paths.lock_apply().unwrap();
            let mut store = ApplyStore::open(&paths, &lock).unwrap();
            store.begin_login_shell("alice", &switch).unwrap();
            assert!(store.begin_login_shell("alice", &rollback).is_err());
            assert!(store.finish_login_shell("alice", &rollback).is_err());
        }

        let lock = paths.lock_apply().unwrap();
        let mut store = ApplyStore::open(&paths, &lock).unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert_eq!(snapshot.login_shells.pending["alice"], switch);
        assert!(snapshot.login_shells.managed.is_empty());

        store.finish_login_shell("alice", &switch).unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert!(snapshot.login_shells.pending.is_empty());
        assert_eq!(
            snapshot.login_shells.managed["alice"],
            ManagedLoginShell {
                uid: 1001,
                shell: "/usr/bin/fish".into(),
                on_withdrawal: "/usr/bin/bash".into(),
            }
        );

        store.begin_login_shell("alice", &rollback).unwrap();
        store.clear_login_shell_intent("alice").unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert!(snapshot.login_shells.pending.is_empty());
        assert_eq!(snapshot.login_shells.managed.len(), 1);

        store.begin_login_shell("alice", &rollback).unwrap();
        store.finish_login_shell("alice", &rollback).unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert!(snapshot.login_shells.pending.is_empty());
        assert!(snapshot.login_shells.managed.is_empty());

        store.begin_login_shell("alice", &switch).unwrap();
        store.finish_login_shell("alice", &switch).unwrap();
        store.begin_login_shell("alice", &rollback).unwrap();
        store.forget_login_shell("alice").unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert!(snapshot.login_shells.pending.is_empty());
        assert!(snapshot.login_shells.managed.is_empty());

        store.begin_login_shell("alice", &switch).unwrap();
        store.finish_login_shell("alice", &switch).unwrap();
        drop(store);
        std::fs::remove_file(&paths.database).unwrap();
        let snapshot = paths.read_managed_snapshot().unwrap();
        assert_eq!(
            snapshot.login_shells.managed["alice"].shell,
            "/usr/bin/fish"
        );
    }
}
