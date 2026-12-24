use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, Result};

use super::login_shells::{self, LoginShellState};
use super::{
    ApplyLock, InstalledPackages, ManagedResources, ReadBindingError, StatePaths, table_exists,
};
use crate::target::ResourceKind;
use crate::target::account_sudoers;
use crate::target::environment::withdrawal as environment;
use crate::target::withdrawal::PreviousAttributes;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS environment_files (
        path TEXT PRIMARY KEY NOT NULL,
        published TEXT,
        pending TEXT
    );
    CREATE TABLE IF NOT EXISTS account_sudoers_files (
        path TEXT PRIMARY KEY NOT NULL,
        published TEXT,
        pending TEXT
    );
    CREATE TABLE IF NOT EXISTS pam_blocks (
        path TEXT PRIMARY KEY NOT NULL,
        service TEXT NOT NULL,
        digest TEXT NOT NULL,
        installed INTEGER NOT NULL CHECK (installed IN (0, 1))
    );
    CREATE TABLE IF NOT EXISTS managed_resource_fingerprints (
        path TEXT PRIMARY KEY NOT NULL REFERENCES managed_resources(path) ON DELETE CASCADE,
        fingerprint TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS sensitive_paths (
        path TEXT PRIMARY KEY NOT NULL,
        recipients TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS pending_withdrawals (
        path TEXT PRIMARY KEY NOT NULL REFERENCES managed_resources(path) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS deletion_events (
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        path TEXT NOT NULL,
        PRIMARY KEY (run_id, path)
    );
    CREATE TABLE IF NOT EXISTS deletion_intents (
        path TEXT PRIMARY KEY NOT NULL,
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        kind TEXT NOT NULL CHECK (kind IN ('file', 'symlink')),
        stage TEXT NOT NULL,
        stage_identity TEXT NOT NULL,
        object_identity TEXT NOT NULL
    );";

pub(crate) struct DeletionIntent {
    pub run: i64,
    pub path: PathBuf,
    pub kind: ResourceKind,
    pub stage: String,
    pub stage_identity: String,
    pub object_identity: String,
    pub committed: bool,
}

#[derive(Default)]
pub struct ManagedSnapshot {
    pub(crate) resources: ManagedResources,
    pub(crate) disks: super::disks::History,
    pub(crate) package_config_baselines: super::package_config::Baselines,
    pub(crate) sync_baselines: super::sync::Baselines,
    pub(crate) pending_actions: Vec<crate::target::actions::PendingAction>,
    pub(crate) withdrawals: WithdrawalRecords,
    pub(crate) original_operations: bool,
    pub(crate) deletion_intents: BTreeSet<PathBuf>,
    pub(crate) has_ordinary_deletions: bool,
    pub(crate) has_unfinished_apply: bool,
    pub(crate) login_shells: LoginShellState,
    pub(crate) installed_packages: Option<InstalledPackages>,
}

pub(crate) struct PamBlock {
    pub digest: String,
    pub installed: bool,
}

#[derive(Default)]
pub(crate) struct WithdrawalRecords {
    pub originals: BTreeMap<PathBuf, super::originals::Original>,
    pub fingerprints: BTreeMap<PathBuf, String>,
    pub pending: BTreeSet<PathBuf>,
    pub previous: BTreeMap<PathBuf, PreviousAttributes>,
    pub sensitive: BTreeMap<PathBuf, String>,
    pub environment_files: BTreeMap<PathBuf, environment::History>,
    pub account_sudoers: Option<account_sudoers::History>,
    pub pam_blocks: BTreeMap<PathBuf, PamBlock>,
}

impl StatePaths {
    /// Take one read-only snapshot, including when opening a database created by an older dotm.
    pub fn read_managed_snapshot(&self) -> Result<ManagedSnapshot, ReadBindingError> {
        self.managed_snapshot(None)
    }

    pub(crate) fn read_apply_managed_snapshot(
        &self,
        lock: &ApplyLock,
    ) -> Result<ManagedSnapshot, ReadBindingError> {
        self.managed_snapshot(Some(lock))
    }

    fn managed_snapshot(
        &self,
        lock: Option<&ApplyLock>,
    ) -> Result<ManagedSnapshot, ReadBindingError> {
        let login_shells = login_shells::read(self, lock)?;
        let Some(connection) = self.open_read_only()? else {
            return Ok(ManagedSnapshot {
                login_shells,
                ..ManagedSnapshot::default()
            });
        };
        let read = || -> Result<_> {
            let transaction = connection.unchecked_transaction()?;
            let resources = Self::managed_resources(&transaction)?;
            let package_config_baselines = super::package_config::read(&transaction)?;
            let sync_baselines = super::sync::Baselines::read(&transaction)?;
            let disks = super::disks::History::read(&transaction)?;
            let mut withdrawals = WithdrawalRecords::read(&transaction)?;
            withdrawals.originals = super::originals::read(&transaction, self)?;
            let original_operations = table_exists(&transaction, "file_originals")?
                && transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM file_originals WHERE status IN ('capturing', 'restoring', 'cleanup'))",
                    [], |row| row.get(0),
                )?;
            let mut deletion_intents = BTreeSet::new();
            let mut has_ordinary_deletions = false;
            if table_exists(&transaction, "deletion_intents")? {
                let mut statement =
                    transaction.prepare("SELECT path, stage FROM deletion_intents")?;
                let mut rows = statement.query([])?;
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let stage: String = row.get(1)?;
                    has_ordinary_deletions |= path != account_sudoers::DROPIN
                        || !stage.starts_with(account_sudoers::DELETION_PREFIX);
                    deletion_intents.insert(PathBuf::from(path));
                }
            }
            let pending_actions = super::actions::read(&transaction)?;
            let installed_packages = InstalledPackages::read(&transaction)?;
            let has_unfinished_apply = table_exists(&transaction, "apply_runs")?
                && table_exists(&transaction, "last_success")?
                && transaction.query_row(
                    "SELECT EXISTS (SELECT 1 FROM apply_runs WHERE status != 'succeeded'
                     AND id > COALESCE((SELECT run_id FROM last_success WHERE singleton = 1), 0))",
                    [],
                    |row| row.get(0),
                )?;
            transaction.commit()?;
            Ok(ManagedSnapshot {
                resources,
                disks,
                package_config_baselines,
                sync_baselines,
                pending_actions,
                withdrawals,
                original_operations,
                deletion_intents,
                has_ordinary_deletions,
                has_unfinished_apply,
                login_shells,
                installed_packages,
            })
        };
        read().map_err(|error| self.read_sqlite_error(error))
    }
}

impl WithdrawalRecords {
    fn read(connection: &Connection) -> Result<Self> {
        let mut records = Self::default();
        if table_exists(connection, "environment_files")? {
            let mut statement =
                connection.prepare("SELECT path, published, pending FROM environment_files")?;
            records.environment_files = statement
                .query_map([], |row| {
                    Ok((
                        PathBuf::from(row.get::<_, String>(0)?),
                        environment::History {
                            published: decode_json(row.get(1)?, 1)?,
                            pending: decode_json(row.get(2)?, 2)?,
                        },
                    ))
                })?
                .collect::<Result<_>>()?;
        }
        if table_exists(connection, "account_sudoers_files")? {
            records.account_sudoers = connection
                .query_row(
                    "SELECT published, pending FROM account_sudoers_files WHERE path = ?1",
                    [account_sudoers::DROPIN],
                    |row| {
                        Ok(account_sudoers::History {
                            published: row.get(0)?,
                            pending: decode_json(row.get(1)?, 1)?,
                        })
                    },
                )
                .optional()?;
        }
        if table_exists(connection, "pam_blocks")? {
            let mut statement =
                connection.prepare("SELECT path, digest, installed FROM pam_blocks")?;
            records.pam_blocks = statement
                .query_map([], |row| {
                    Ok((
                        PathBuf::from(row.get::<_, String>(0)?),
                        PamBlock {
                            digest: row.get(1)?,
                            installed: row.get(2)?,
                        },
                    ))
                })?
                .collect::<Result<_>>()?;
        }
        if table_exists(connection, "pending_withdrawals")? {
            let mut statement = connection.prepare("SELECT path FROM pending_withdrawals")?;
            records.pending = statement
                .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
                .collect::<Result<_>>()?;
        }
        if table_exists(connection, "managed_resource_fingerprints")? {
            let mut statement = connection
                .prepare("SELECT path, fingerprint FROM managed_resource_fingerprints")?;
            records.fingerprints = statement
                .query_map([], |row| {
                    Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
                })?
                .collect::<Result<_>>()?;
        }
        if table_exists(connection, "sensitive_paths")? {
            let mut statement =
                connection.prepare("SELECT path, recipients FROM sensitive_paths")?;
            records.sensitive = statement
                .query_map([], |row| {
                    let path = PathBuf::from(row.get::<_, String>(0)?);
                    let recipient: String = row.get(1)?;
                    crate::secrets::workspace::validate_recipient(&recipient).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            1,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                    Ok((path, recipient))
                })?
                .collect::<Result<_>>()?;
        }
        if table_exists(connection, "managed_resource_declarations")? {
            let mut statement =
                connection.prepare("SELECT path, attributes FROM managed_resource_declarations")?;
            records.previous = statement
                .query_map([], |row| {
                    let path = PathBuf::from(row.get::<_, String>(0)?);
                    let attributes: String = row.get(1)?;
                    let previous = serde_json::from_str(&attributes).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            1,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                    Ok((path, previous))
                })?
                .collect::<Result<_>>()?;
        }
        Ok(records)
    }
}

fn decode_json<T: serde::de::DeserializeOwned>(
    value: Option<String>,
    index: usize,
) -> Result<Option<T>> {
    value
        .map(|value| {
            serde_json::from_str(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()
}
