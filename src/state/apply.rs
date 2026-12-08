use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;

use rusqlite::{TransactionBehavior, params};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;
use crate::bundle::VerifiedBundle;
use crate::target::{DesiredKind, ResourcePlan};

const APPLY_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS managed_resource_declarations (
        path TEXT PRIMARY KEY NOT NULL REFERENCES managed_resources(path) ON DELETE CASCADE,
        attributes TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS apply_runs (
        id INTEGER PRIMARY KEY,
        host TEXT NOT NULL,
        workspace_id TEXT NOT NULL,
        workspace_fingerprint TEXT NOT NULL,
        bundle_sha256 TEXT NOT NULL,
        started_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
        finished_at TEXT,
        status TEXT NOT NULL CHECK (status IN ('running', 'succeeded', 'failed', 'interrupted')),
        error TEXT
    );
    CREATE TABLE IF NOT EXISTS apply_run_resources (
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        path TEXT NOT NULL,
        kind TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN ('completed', 'failed')),
        error TEXT,
        PRIMARY KEY (run_id, path)
    );
    CREATE TABLE IF NOT EXISTS last_success (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        workspace_id TEXT NOT NULL,
        bundle_sha256 TEXT NOT NULL,
        finished_at TEXT NOT NULL
    );";

pub(crate) struct ApplyStore<'a> {
    connection: Connection,
    paths: &'a StatePaths,
    _lock: &'a ApplyLock,
}

impl StatePaths {
    pub(crate) fn check_apply_writable(&self) -> io::Result<()> {
        let parent = self.database_directory()?;
        let directory = fs::symlink_metadata(parent);
        match directory {
            Ok(metadata) if metadata.is_dir() => check_writable(parent, AccessFlags::X_OK)?,
            Ok(_) => return Err(io::Error::other("state directory is not a directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound && geteuid().is_root() => {
                let ancestor = parent.parent().ok_or(error)?;
                check_writable(ancestor, AccessFlags::X_OK)?;
            }
            Err(error) => return Err(error),
        }
        match fs::symlink_metadata(&self.database) {
            Ok(metadata) if metadata.is_file() => check_writable(&self.database, AccessFlags::R_OK),
            Ok(_) => Err(io::Error::other("state database is not a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound && geteuid().is_root() => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state database must be initialized by the system installer or root",
            )),
            Err(error) => Err(error),
        }
    }

    /// Initialize the system database when the installer holds the same lock as apply.
    pub fn initialize_database(&self, lock: &ApplyLock) -> Result<(), ReadBindingError> {
        ApplyStore::open(self, lock).map(drop)
    }

    fn database_directory(&self) -> io::Result<&Path> {
        self.database
            .parent()
            .ok_or_else(|| io::Error::other("state database has no directory"))
    }

    fn write_error(&self, source: io::Error) -> ReadBindingError {
        ReadBindingError::Io {
            path: self.database.clone(),
            source,
        }
    }
}

fn check_writable(path: &Path, additional: AccessFlags) -> io::Result<()> {
    faccessat(
        AT_FDCWD,
        path,
        AccessFlags::W_OK | additional,
        AtFlags::AT_EACCESS,
    )
    .map_err(io::Error::from)
}

impl<'a> ApplyStore<'a> {
    pub(crate) fn open(
        paths: &'a StatePaths,
        lock: &'a ApplyLock,
    ) -> Result<Self, ReadBindingError> {
        let io_error = |error| paths.write_error(error);
        let sqlite_error = |error| paths.read_sqlite_error(error);
        let parent = paths.database_directory().map_err(io_error)?;
        let uid = geteuid();
        let group = if uid.is_root() {
            Group::from_name("dotm").map_err(|error| io_error(error.into()))?
        } else {
            None
        };
        if uid.is_root() {
            match DirBuilder::new().mode(0o2775).create(parent) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(error)),
            }
        }
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(O_DIRECTORY | O_NOFOLLOW)
            .open(parent)
            .map_err(io_error)?;
        set_lock_permissions(&directory, 0o2775, group.as_ref()).map_err(io_error)?;

        match fs::symlink_metadata(&paths.database) {
            Ok(metadata) if metadata.is_file() => {
                // Close this independent descriptor before SQLite starts taking POSIX locks.
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(O_NOFOLLOW | O_NONBLOCK)
                    .open(&paths.database)
                    .map_err(io_error)?;
                if !file.metadata().map_err(io_error)?.is_file() {
                    return Err(io_error(io::Error::other(
                        "state database is not a regular file",
                    )));
                }
                set_lock_permissions(&file, 0o664, group.as_ref()).map_err(io_error)?;
            }
            Ok(_) => {
                return Err(io_error(io::Error::other(
                    "state database is not a regular file",
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && uid.is_root() => {
                // Publish a complete schema even if the process dies during initialization.
                let temporary = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
                set_lock_permissions(temporary.as_file(), 0o664, group.as_ref())
                    .map_err(io_error)?;
                drop(open_database(temporary.path()).map_err(sqlite_error)?);
                temporary.as_file().sync_all().map_err(io_error)?;
                temporary
                    .persist_noclobber(&paths.database)
                    .map_err(|error| io_error(error.error))?;
                directory.sync_all().map_err(io_error)?;
            }
            Err(error) => return Err(io_error(error)),
        }
        let connection = open_database(&paths.database).map_err(sqlite_error)?;
        Ok(Self {
            connection,
            paths,
            _lock: lock,
        })
    }

    pub(crate) fn start(&mut self, bundle: &VerifiedBundle) -> Result<i64, ReadBindingError> {
        let manifest = &bundle.manifest;
        self.transaction(|tx| {
            tx.execute("INSERT INTO host_binding (singleton, host) VALUES (1, ?1) ON CONFLICT DO NOTHING", [&manifest.host])?;
            // The prior process no longer holds the host lock, so any unfinished attempt was interrupted.
            tx.execute("UPDATE apply_runs SET status = 'interrupted', finished_at = CURRENT_TIMESTAMP WHERE status = 'running'", [])?;
            tx.execute(
                "INSERT INTO apply_runs (host, workspace_id, workspace_fingerprint, bundle_sha256, status)
                 VALUES (?1, ?2, ?3, ?4, 'running')",
                params![manifest.host, manifest.workspace_id, manifest.workspace_fingerprint, bundle.sha256()],
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    pub(crate) fn record_completed(
        &mut self,
        run: i64,
        resource: &ResourcePlan,
    ) -> Result<(), ReadBindingError> {
        let path = resource.desired.path.to_str().expect("resolved UTF-8 path");
        let kind = resource.desired.kind.kind().as_str();
        let (content_sha256, to) = match &resource.desired.kind {
            DesiredKind::File { content } => (
                content
                    .as_ref()
                    .map(|bytes| format!("{:x}", Sha256::digest(bytes))),
                None,
            ),
            DesiredKind::Symlink { to } => (None, Some(to)),
            DesiredKind::Directory => (None, None),
        };
        let attributes = json!({
            "content_sha256": content_sha256,
            "to": to,
            "mode": resource.desired.mode,
            "uid": resource.desired.uid,
            "gid": resource.desired.gid,
        })
        .to_string();
        self.transaction(|tx| {
            tx.execute("INSERT INTO managed_resources (path, kind) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET kind = excluded.kind", params![path, kind])?;
            tx.execute("INSERT INTO managed_resource_declarations (path, attributes) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET attributes = excluded.attributes", params![path, attributes])?;
            tx.execute("INSERT INTO apply_run_resources (run_id, path, kind, status) VALUES (?1, ?2, ?3, 'completed')", params![run, path, kind])?;
            Ok(())
        })
    }

    pub(crate) fn record_failed(
        &mut self,
        run: i64,
        resource: Option<&ResourcePlan>,
        error: &str,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            if let Some(resource) = resource {
                tx.execute("INSERT INTO apply_run_resources (run_id, path, kind, status, error) VALUES (?1, ?2, ?3, 'failed', ?4)",
                    params![run, resource.desired.path.to_str(), resource.desired.kind.kind().as_str(), error])?;
            }
            tx.execute("UPDATE apply_runs SET status = 'failed', finished_at = CURRENT_TIMESTAMP, error = ?2 WHERE id = ?1", params![run, error])?;
            Ok(())
        })
    }

    pub(crate) fn record_success(&mut self, run: i64) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute("UPDATE apply_runs SET status = 'succeeded', finished_at = CURRENT_TIMESTAMP WHERE id = ?1", [run])?;
            tx.execute(
                "INSERT INTO last_success (singleton, run_id, workspace_id, bundle_sha256, finished_at)
                 SELECT 1, id, workspace_id, bundle_sha256, finished_at FROM apply_runs WHERE id = ?1
                 ON CONFLICT(singleton) DO UPDATE SET run_id = excluded.run_id,
                     workspace_id = excluded.workspace_id, bundle_sha256 = excluded.bundle_sha256,
                     finished_at = excluded.finished_at",
                [run],
            )?;
            Ok(())
        })
    }

    fn transaction<T>(
        &mut self,
        update: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadBindingError> {
        let run = || -> rusqlite::Result<_> {
            let transaction = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = update(&transaction)?;
            transaction.commit()?;
            Ok(result)
        };
        run().map_err(|error| self.paths.read_sqlite_error(error))
    }
}

fn open_database(path: &Path) -> rusqlite::Result<Connection> {
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    connection.pragma_update(None, "journal_mode", "DELETE")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    let schema = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    schema.execute_batch(HOST_BINDING_SCHEMA)?;
    schema.execute_batch(MANAGED_RESOURCES_SCHEMA)?;
    schema.execute_batch(APPLY_SCHEMA)?;
    schema.commit()?;
    Ok(connection)
}
