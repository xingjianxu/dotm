use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};

use super::table_exists;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sync_baselines (
        workspace_id TEXT NOT NULL,
        path TEXT NOT NULL,
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        record BLOB,
        PRIMARY KEY (workspace_id, path)
    );";

#[derive(Serialize, Deserialize)]
pub(crate) enum Record {
    File([u8; 32]),
    Hidden,
    Protected {
        recipient: String,
        ciphertext: Vec<u8>,
    },
    Tree {
        device: u64,
        inode: u64,
        exclude: Vec<String>,
    },
}

#[derive(Default)]
pub(crate) struct Baselines {
    workspace: Option<String>,
    seen: BTreeSet<PathBuf>,
    current: BTreeMap<PathBuf, Record>,
}

impl Baselines {
    pub(crate) fn get(&self, workspace: &str, path: &Path) -> Option<&Record> {
        (self.workspace.as_deref() == Some(workspace))
            .then(|| self.current.get(path))
            .flatten()
    }

    pub(crate) fn has_seen(&self, workspace: &str, path: &Path) -> bool {
        self.workspace.as_deref() == Some(workspace) && self.seen.contains(path)
    }

    pub(crate) fn is_protected(&self, path: &Path) -> bool {
        matches!(
            self.current.get(path),
            Some(Record::Protected { .. } | Record::Hidden)
        )
    }

    pub(super) fn read(connection: &Connection) -> Result<Self> {
        if !table_exists(connection, "sync_baselines")? {
            return Ok(Self::default());
        }
        let Some((run, workspace)) = connection
            .query_row("SELECT run_id, workspace_id FROM last_success", [], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?
        else {
            return Ok(Self::default());
        };
        let mut baselines = Self::default();
        let mut statement = connection
            .prepare("SELECT path, run_id, record FROM sync_baselines WHERE workspace_id = ?1")?;
        let mut rows = statement.query([&workspace])?;
        while let Some(row) = rows.next()? {
            let path = PathBuf::from(row.get::<_, String>(0)?);
            baselines.seen.insert(path.clone());
            if row.get::<_, i64>(1)? == run
                && let Some(bytes) = row.get::<_, Option<Vec<u8>>>(2)?
            {
                let record = serde_json::from_slice(&bytes).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        2,
                        rusqlite::types::Type::Blob,
                        Box::new(error),
                    )
                })?;
                baselines.current.insert(path, record);
            }
        }
        baselines.workspace = Some(workspace);
        Ok(baselines)
    }
}

pub(super) fn record_success(
    connection: &Connection,
    run: i64,
    records: &[(PathBuf, Option<Record>)],
) -> Result<()> {
    // Keep path history to distinguish workspace removals from new files in a tree.
    // Drop old content records once they cease to be a comparison baseline.
    connection.execute(
        "UPDATE sync_baselines SET record = NULL WHERE record IS NOT NULL",
        [],
    )?;
    let mut insert = connection.prepare(
        "INSERT INTO sync_baselines (workspace_id, path, run_id, record)
         SELECT workspace_id, ?2, id, ?3 FROM apply_runs WHERE id = ?1
         ON CONFLICT(workspace_id, path) DO UPDATE SET run_id = excluded.run_id, record = excluded.record",
    )?;
    for (path, record) in records {
        let encoded = record
            .as_ref()
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        insert.execute(params![
            run,
            path.to_str().expect("resolved UTF-8 path"),
            encoded
        ])?;
    }
    Ok(())
}
