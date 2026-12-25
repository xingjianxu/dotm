use std::fs::{Metadata, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;

use nix::sys::statvfs::{FsFlags, statvfs};
use rusqlite::{TransactionBehavior, params};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;
use crate::bundle::VerifiedBundle;
use crate::target::{DesiredKind, DiskDirectoryTask, Issue, ResourceKind, ResourcePlan};
use crate::target::{account_sudoers, environment::withdrawal as environment};

pub(crate) enum GeneratedPublication<'a> {
    Environment(&'a environment::Published),
    AccountSudoers(&'a str),
    Disks(&'a [crate::target::disks::ManagedEntry]),
}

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
    CREATE TABLE IF NOT EXISTS apply_run_accounts (
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        name TEXT NOT NULL,
        operation TEXT NOT NULL CHECK (operation IN ('create', 'linger', 'update')),
        status TEXT NOT NULL CHECK (status IN ('completed', 'failed')),
        error TEXT,
        PRIMARY KEY (run_id, name, operation)
    );
    CREATE TABLE IF NOT EXISTS last_success (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        workspace_id TEXT NOT NULL,
        bundle_sha256 TEXT NOT NULL,
        finished_at TEXT NOT NULL
    );";

pub(crate) struct ApplyStore<'a> {
    pub(super) connection: Connection,
    pub(super) paths: &'a StatePaths,
    _lock: &'a ApplyLock,
}

impl StatePaths {
    pub(crate) fn check_apply_writable(&self) -> io::Result<()> {
        let privileged = geteuid().is_root();
        let system_database = self.database == Path::new(SYSTEM_DATABASE);
        let parent = self.database_directory()?;
        if system_database {
            migration::require_migrated()?;
            system_state_root(false)?;
        }
        let directory = match fs::symlink_metadata(parent) {
            Ok(metadata) if metadata.is_dir() => Some(metadata),
            Ok(_) => return Err(io::Error::other("state directory is not a directory")),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && (privileged || system_database) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let database = match fs::symlink_metadata(&self.database) {
            Ok(metadata) if metadata.is_file() => Some(metadata),
            Ok(_) => return Err(io::Error::other("state database is not a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(directory) = &directory {
            self.check_system_database_owner(directory, false)?;
        }
        if let Some(database) = &database {
            self.check_system_database_owner(database, true)?;
            check_writable_mount(&self.database)?;
        }

        let writable_directory = if directory.is_some() {
            parent
        } else {
            parent
                .parent()
                .ok_or_else(|| io::Error::other("state directory has no parent"))?
        };
        let writable_directory =
            if system_database && directory.is_none() && !writable_directory.exists() {
                Path::new("/var/lib")
            } else {
                writable_directory
            };
        check_writable_mount(writable_directory)?;
        if system_database && !privileged {
            let group = Group::from_name("dotm")?;
            let supplementary_groups = getgroups()?;
            if group.as_ref().is_none_or(|group| {
                getegid() != group.gid && !supplementary_groups.contains(&group.gid)
            }) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the current account is not a member of the dotm group",
                ));
            }
            if let Some(directory) = &directory {
                check_installed_permissions(directory, 0o2775, group.as_ref(), false)?;
            }
            if let Some(database) = &database {
                check_installed_permissions(database, 0o664, group.as_ref(), true)?;
            }
        }
        check_writable(writable_directory, AccessFlags::X_OK)?;
        if database.is_some() {
            check_writable(&self.database, AccessFlags::R_OK)
        } else if privileged {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state database must be initialized by the system installer or root",
            ))
        }
    }

    /// Prepare the system state tree and initialize its database under the host lock.
    pub fn initialize_system_database() -> io::Result<()> {
        if !geteuid().is_root() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state installation requires root",
            ));
        }
        let paths = Self::default();
        // The package manager may run inside apply, with the same lock held.
        let lock = match open_apply_lock(&paths.apply_lock, false) {
            Ok(lock) => lock,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && paths.database.is_file()
                    && !migration::has_legacy_state()? =>
            {
                // A healthy initialized layout needs no change from this hook.
                return Ok(());
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!(
                        "{}: {error}; finish any running apply, then run sudo dotm __initialize-state",
                        paths.apply_lock.display(),
                    ),
                ));
            }
        };
        migration::migrate()?;
        paths.initialize_database(&lock).map_err(io::Error::other)?;
        super::originals::initialize_system_store()
    }

    /// Initialize the database while holding the same lock as apply.
    pub fn initialize_database(&self, lock: &ApplyLock) -> Result<(), ReadBindingError> {
        self.read_apply_binding(lock)?;
        ApplyStore::open(self, lock).map(drop)
    }

    fn check_system_database_owner(
        &self,
        metadata: &Metadata,
        regular_file: bool,
    ) -> io::Result<()> {
        if self.database == Path::new(SYSTEM_DATABASE) {
            check_system_owner(metadata, regular_file)?;
        }
        Ok(())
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

fn check_writable_mount(path: &Path) -> io::Result<()> {
    let info = statvfs(path).map_err(io::Error::from)?;
    if info.flags().contains(FsFlags::ST_RDONLY) {
        return Err(io::Error::new(
            io::ErrorKind::ReadOnlyFilesystem,
            format!("{} is on a read-only mount", path.display()),
        ));
    }
    Ok(())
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
    pub(crate) fn apply_lock(&self) -> &ApplyLock {
        self._lock
    }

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
        if paths.database == Path::new(SYSTEM_DATABASE) {
            system_state_root(uid.is_root()).map_err(io_error)?;
        }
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
        paths
            .check_system_database_owner(&directory.metadata().map_err(io_error)?, false)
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
                let metadata = file.metadata().map_err(io_error)?;
                if !metadata.is_file() {
                    return Err(io_error(io::Error::other(
                        "state database is not a regular file",
                    )));
                }
                paths
                    .check_system_database_owner(&metadata, true)
                    .map_err(io_error)?;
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

    pub(crate) fn start(
        &mut self,
        bundle: &VerifiedBundle,
        install: Option<(&str, &PackageGroups)>,
    ) -> Result<i64, ReadBindingError> {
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
            let run = tx.last_insert_rowid();
            if let Some((id, groups)) = install {
                let groups = serde_json::to_string(groups).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                tx.execute(
                    "INSERT INTO install_sessions (install_id, bundle_sha256) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                    params![id, bundle.sha256()],
                )?;
                tx.execute(
                    "INSERT INTO install_attempts (run_id, install_id, package_groups) VALUES (?1, ?2, ?3)",
                    params![run, id, groups],
                )?;
                tx.execute(
                    "UPDATE install_actions SET status = 'unknown' WHERE install_id = ?1 AND status = 'running'",
                    [id],
                )?;
            }
            Ok(run)
        })
    }

    // A later ordinary declaration must protect sensitive data even if the
    // writer stops after publishing it but before recording completion.
    pub(crate) fn protect_sensitive(
        &mut self,
        path: &Path,
        recipient: &str,
    ) -> Result<(), ReadBindingError> {
        let path = path.to_str().expect("resolved UTF-8 path");
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO sensitive_paths (path, recipients) VALUES (?1,?2) ON CONFLICT DO NOTHING",
                params![path, recipient],
            )?;
            Ok(())
        })
    }

    pub(crate) fn stage_environment_file(
        &mut self,
        path: &Path,
        pending: &crate::target::environment::withdrawal::Pending,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            let pending = serde_json::to_string(pending)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            tx.execute(
                "INSERT INTO environment_files (path, pending) VALUES (?1, ?2)
                 ON CONFLICT(path) DO UPDATE SET pending = excluded.pending",
                params![path.to_str(), pending],
            )?;
            Ok(())
        })
    }

    pub(crate) fn stage_account_sudoers(
        &mut self,
        pending: &account_sudoers::Pending,
        previous_digest: Option<&str>,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            let pending = serde_json::to_string(pending)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            tx.execute(
                "INSERT INTO account_sudoers_files (path, published, pending) VALUES (?1, ?2, ?3)
                 ON CONFLICT(path) DO UPDATE SET published = excluded.published, pending = excluded.pending",
                params![account_sudoers::DROPIN, previous_digest, pending],
            )?;
            Ok(())
        })
    }

    pub(crate) fn finish_pam_retirement(&mut self, path: &Path) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute("DELETE FROM pam_blocks WHERE path = ?1", [path.to_str()])?;
            tx.execute(
                "DELETE FROM managed_resources WHERE path = ?1",
                [path.to_str()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn stage_pam_block(
        &mut self,
        path: &Path,
        edit: &crate::target::pam::Edit,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            if edit.remove {
                tx.execute(
                    "UPDATE pam_blocks SET installed = 0 WHERE path = ?1",
                    [path.to_str()],
                )?;
                return Ok(());
            }
            tx.execute(
                "INSERT INTO pam_blocks (path, service, digest, installed) VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT(path) DO NOTHING",
                params![path.to_str(), edit.service, edit.block],
            )?;
            Ok(())
        })
    }

    pub(crate) fn record_completed(
        &mut self,
        run: i64,
        resource: &ResourcePlan,
        fingerprint: Option<&str>,
        action_write: bool,
        pam_edit: Option<&crate::target::pam::Edit>,
        generated: Option<GeneratedPublication<'_>>,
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
            DesiredKind::Directory | DesiredKind::Sensitive(_) => (None, None),
        };
        self.transaction(|tx| {
            let sensitive = match &resource.desired.kind {
                DesiredKind::Sensitive(contents) => {
                    write_sensitive_marker(tx, path, &contents.backup_recipient)?;
                    true
                }
                DesiredKind::File { content: None } => tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM sensitive_paths WHERE path = ?1)",
                    [path], |row| row.get(0),
                )?,
                // A previously protected path may have been affected before a
                // later step fails. Retire its marker only on complete success.
                _ => false,
            };
            let attributes = json!({
                "content_sha256": content_sha256,
                "boot_managed": resource.boot_mount.is_some(),
                "environment_origin_recorded": true,
                "target_user": resource.desired.user.as_ref().map(|user| &user.name),
                "sensitive": sensitive,
                "to": to,
                "mode": resource.desired.mode,
                "uid": resource.desired.uid,
                "gid": resource.desired.gid,
            })
            .to_string();
            tx.execute("INSERT INTO managed_resources (path, kind) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET kind = excluded.kind", params![path, kind])?;
            tx.execute("INSERT INTO managed_resource_declarations (path, attributes) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET attributes = excluded.attributes", params![path, attributes])?;
            if let Some(fingerprint) = fingerprint {
                tx.execute(
                    "INSERT INTO managed_resource_fingerprints (path, fingerprint) VALUES (?1, ?2)
                     ON CONFLICT(path) DO UPDATE SET fingerprint = excluded.fingerprint",
                    params![path, fingerprint],
                )?;
            } else {
                tx.execute("DELETE FROM managed_resource_fingerprints WHERE path = ?1", [path])?;
            }
            tx.execute("DELETE FROM pending_withdrawals WHERE path = ?1", [path])?;
            tx.execute("UPDATE file_originals SET status = 'active', intent = NULL WHERE path = ?1 AND status = 'capturing'", [path])?;
            if !resource.desired.sources.contains_key("package_config") {
                tx.execute("DELETE FROM package_config_baselines WHERE path = ?1", [path])?;
            }
            tx.execute("INSERT INTO apply_run_resources (run_id, path, kind, status) VALUES (?1, ?2, ?3, 'completed')", params![run, path, kind])?;
            if action_write {
                super::actions::complete_write(tx, run, path, true)?;
            }
            if let Some(edit) = pam_edit {
                if edit.remove {
                    tx.execute("DELETE FROM pam_blocks WHERE path = ?1", [path])?;
                    tx.execute("DELETE FROM managed_resources WHERE path = ?1", [path])?;
                } else {
                    tx.execute("UPDATE pam_blocks SET digest = ?1, installed = 1 WHERE path = ?2", params![edit.block, path])?;
                }
            }
            if let Some(GeneratedPublication::Environment(environment)) = generated {
                let published = serde_json::to_string(environment)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                tx.execute("INSERT INTO environment_files (path, published) VALUES (?1, ?2)
                    ON CONFLICT(path) DO UPDATE SET published = excluded.published, pending = NULL", params![path, published])?;
            } else {
                tx.execute("DELETE FROM environment_files WHERE path = ?1", [path])?;
            }
            if let Some(GeneratedPublication::Disks(entries)) = generated {
                super::disks::publish(tx, entries)?;
            }
            if let Some(GeneratedPublication::AccountSudoers(digest)) = generated {
                tx.execute("INSERT INTO account_sudoers_files (path, published) VALUES (?1, ?2)
                    ON CONFLICT(path) DO UPDATE SET published = excluded.published, pending = NULL", params![path, digest])?;
            }
            Ok(())
        })
    }

    pub(crate) fn record_account(
        &mut self,
        run: i64,
        name: &str,
        operation: &str,
        failure: Option<&Issue>,
    ) -> Result<(), ReadBindingError> {
        let status = if failure.is_none() {
            "completed"
        } else {
            "failed"
        };
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO apply_run_accounts (run_id, name, operation, status, error) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![run, name, operation, status, failure.map(|issue| &issue.message)],
            )?;
            Ok(())
        })
    }

    pub(crate) fn record_failed(
        &mut self,
        run: i64,
        resource: Option<(&Path, ResourceKind)>,
        error: &str,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            if let Some((path, kind)) = resource {
                tx.execute("INSERT INTO apply_run_resources (run_id, path, kind, status, error) VALUES (?1, ?2, ?3, 'failed', ?4)
                     ON CONFLICT(run_id,path) DO UPDATE SET status='failed', error=excluded.error",
                    params![run, path.to_str(), kind.as_str(), error])?;
            }
            tx.execute("UPDATE apply_runs SET status = 'failed', finished_at = CURRENT_TIMESTAMP, error = ?2 WHERE id = ?1", params![run, error])?;
            Ok(())
        })
    }

    pub(crate) fn defer_withdrawal(&mut self, path: &Path) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO pending_withdrawals (path) VALUES (?1) ON CONFLICT DO NOTHING",
                [path.to_str()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn finish_withdrawal(
        &mut self,
        run: i64,
        path: &Path,
        kind: ResourceKind,
        deleted: bool,
    ) -> Result<(), ReadBindingError> {
        self.finish_file_withdrawal(run, path, kind, deleted, false, None)
    }

    pub(crate) fn finish_file_withdrawal(
        &mut self,
        run: i64,
        path: &Path,
        kind: ResourceKind,
        deleted: bool,
        restored: bool,
        changed: Option<bool>,
    ) -> Result<(), ReadBindingError> {
        let path = path.to_str().expect("managed UTF-8 path");
        self.transaction(|tx| {
            tx.execute("DELETE FROM environment_files WHERE path = ?1", [path])?;
            tx.execute("DELETE FROM package_config_baselines WHERE path = ?1", [path])?;
            if path == account_sudoers::DROPIN {
                tx.execute("DELETE FROM account_sudoers_files WHERE path = ?1", [path])?;
            }
            let disposition = if restored { "cleanup" } else { "archived" };
            tx.execute("UPDATE file_originals SET status = ?2, intent = NULL
                WHERE path = ?1 AND status IN ('active', 'restoring')", params![path, disposition])?;
            tx.execute("DELETE FROM managed_resources WHERE path = ?1", [path])?;
            tx.execute(
                "INSERT INTO apply_run_resources (run_id, path, kind, status) VALUES (?1, ?2, ?3, 'completed') ON CONFLICT DO NOTHING",
                params![run, path, kind.as_str()],
            )?;
            if deleted {
                tx.execute("INSERT INTO deletion_events (run_id, path) VALUES (?1, ?2)", params![run, path])?;
            }
            if changed.unwrap_or(deleted) {
                super::actions::trigger(tx, run, path)?;
            }
            Ok(())
        })
    }

    pub(crate) fn start_deletion(
        &mut self,
        intent: &DeletionIntent,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO deletion_intents (path, run_id, kind, stage, stage_identity, object_identity)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![intent.path.to_str(), intent.run, intent.kind.as_str(), intent.stage, intent.stage_identity, intent.object_identity],
            )?;
            Ok(())
        })
    }

    pub(crate) fn clear_deletion(&mut self, path: &Path) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "DELETE FROM deletion_intents WHERE path = ?1",
                [path.to_str()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn pending_deletions(&self) -> Result<Vec<DeletionIntent>, ReadBindingError> {
        let read = || -> rusqlite::Result<_> {
            let mut statement = self.connection.prepare(
                "SELECT i.run_id, i.path, i.kind, i.stage, i.stage_identity, i.object_identity,
                    e.run_id IS NOT NULL
                 FROM deletion_intents AS i
                 LEFT JOIN deletion_events AS e ON e.run_id = i.run_id AND e.path = i.path
                 ORDER BY i.path",
            )?;
            statement
                .query_map([], |row| {
                    Ok(DeletionIntent {
                        run: row.get(0)?,
                        path: PathBuf::from(row.get::<_, String>(1)?),
                        kind: if row.get::<_, String>(2)? == "file" {
                            ResourceKind::File
                        } else {
                            ResourceKind::Symlink
                        },
                        stage: row.get(3)?,
                        stage_identity: row.get(4)?,
                        object_identity: row.get(5)?,
                        committed: row.get(6)?,
                    })
                })?
                .collect()
        };
        read().map_err(|error| self.paths.read_sqlite_error(error))
    }

    pub(crate) fn record_success(
        &mut self,
        run: i64,
        sync_records: &[(PathBuf, Option<super::sync::Record>)],
        resources: &[ResourcePlan],
        disk_directory_tasks: Option<(&str, &[DiskDirectoryTask])>,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            super::disk_directories::replace(tx, disk_directory_tasks)?;
            super::sync::record_success(tx, run, sync_records)?;
            let mut clear_sensitive = tx.prepare("DELETE FROM sensitive_paths WHERE path = ?1")?;
            for resource in resources {
                if matches!(resource.desired.kind, DesiredKind::File { content: Some(_) }
                    | DesiredKind::Directory | DesiredKind::Symlink { .. })
                {
                    clear_sensitive.execute([resource.desired.path.to_str().expect("resolved UTF-8 path")])?;
                }
            }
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

    pub(super) fn transaction<T>(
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
    migrate_account_events(&schema)?;
    schema.execute_batch(super::withdrawal::SCHEMA)?;
    schema.execute_batch(super::originals::SCHEMA)?;
    schema.execute_batch(super::disks::SCHEMA)?;
    schema.execute_batch(super::disk_directories::SCHEMA)?;
    schema.execute_batch(super::actions::SCHEMA)?;
    schema.execute_batch(super::installation::SCHEMA)?;
    schema.execute_batch(super::sync::SCHEMA)?;
    schema.execute_batch(super::package_config::SCHEMA)?;
    schema.commit()?;
    Ok(connection)
}

fn write_sensitive_marker(
    tx: &rusqlite::Transaction<'_>,
    path: &str,
    recipient: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO sensitive_paths (path, recipients) VALUES (?1,?2)
         ON CONFLICT(path) DO UPDATE SET recipients = excluded.recipients",
        params![path, recipient],
    )?;
    Ok(())
}

fn migrate_account_events(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    let schema: String = tx.query_row(
        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'apply_run_accounts'",
        [],
        |row| row.get(0),
    )?;
    if schema.contains("'update'") {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE apply_run_accounts_new (
            run_id INTEGER NOT NULL REFERENCES apply_runs(id),
            name TEXT NOT NULL,
            operation TEXT NOT NULL CHECK (operation IN ('create', 'linger', 'update')),
            status TEXT NOT NULL CHECK (status IN ('completed', 'failed')),
            error TEXT,
            PRIMARY KEY (run_id, name, operation)
        );
        INSERT INTO apply_run_accounts_new (run_id, name, operation, status, error)
            SELECT run_id, name, operation, status, error FROM apply_run_accounts;
        DROP TABLE apply_run_accounts;
        ALTER TABLE apply_run_accounts_new RENAME TO apply_run_accounts;",
    )
}

#[cfg(test)]
#[test]
fn account_update_records_preserve_the_legacy_history() {
    let mut connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE apply_runs (id INTEGER PRIMARY KEY);
         INSERT INTO apply_runs VALUES (1);
         CREATE TABLE apply_run_accounts (
            run_id INTEGER NOT NULL REFERENCES apply_runs(id),
            name TEXT NOT NULL,
            operation TEXT NOT NULL CHECK (operation IN ('create', 'linger')),
            status TEXT NOT NULL CHECK (status IN ('completed', 'failed')),
            error TEXT,
            PRIMARY KEY (run_id, name, operation)
         );
         INSERT INTO apply_run_accounts VALUES (1, 'alice', 'create', 'completed', NULL);",
        )
        .unwrap();
    let update = "INSERT INTO apply_run_accounts VALUES (1, 'alice', 'update', 'completed', NULL)";
    assert!(connection.execute(update, []).is_err());
    {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        migrate_account_events(&tx).unwrap();
        tx.commit().unwrap();
    }
    connection.execute(update, []).unwrap();
    {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        migrate_account_events(&tx).unwrap();
        tx.commit().unwrap();
    }
    let count: u32 = connection
        .query_row("SELECT count(*) FROM apply_run_accounts", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 2);
}
