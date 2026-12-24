use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use super::{ApplyStore, ReadBindingError, StatePaths, table_exists};
use crate::target::ResourceKind;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS file_originals (
        id TEXT PRIMARY KEY NOT NULL,
        path TEXT NOT NULL,
        owner INTEGER NOT NULL,
        kind TEXT NOT NULL,
        manifest_digest TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN ('capturing', 'active', 'archived', 'restoring', 'cleanup')),
        intent TEXT,
        captured_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
    );
    CREATE UNIQUE INDEX IF NOT EXISTS current_file_original
        ON file_originals(path) WHERE status IN ('capturing', 'active', 'restoring');
";

#[derive(Debug)]
pub(crate) struct Original {
    pub id: String,
    pub owner: u32,
    pub kind: Option<ResourceKind>,
    pub root: PathBuf,
    pub manifest_digest: String,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Intent {
    pub run: i64,
    pub before: Option<String>,
    pub after: String,
    pub displaced: Option<String>,
    pub kind: ResourceKind,
    pub stage: Option<String>,
}

impl StatePaths {
    pub(crate) fn originals_root(&self) -> PathBuf {
        if self.database == Path::new(super::SYSTEM_DATABASE) {
            PathBuf::from("/var/lib/dotm/originals")
        } else {
            self.database.with_file_name("originals")
        }
    }
}

fn kind(value: &str) -> rusqlite::Result<Option<ResourceKind>> {
    match value {
        "missing" => Ok(None),
        "file" => Ok(Some(ResourceKind::File)),
        "symlink" => Ok(Some(ResourceKind::Symlink)),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn original(row: &rusqlite::Row<'_>, root: &Path, offset: usize) -> rusqlite::Result<Original> {
    Ok(Original {
        id: row.get(offset)?,
        owner: row.get(offset + 1)?,
        kind: kind(&row.get::<_, String>(offset + 2)?)?,
        root: root.to_owned(),
        manifest_digest: row.get(offset + 3)?,
    })
}

pub(super) fn read(
    connection: &Connection,
    paths: &StatePaths,
) -> rusqlite::Result<BTreeMap<PathBuf, Original>> {
    if !table_exists(connection, "file_originals")? {
        return Ok(BTreeMap::new());
    }
    let root = paths.originals_root();
    connection
        .prepare("SELECT path, id, owner, kind, manifest_digest FROM file_originals WHERE status = 'active'")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?.into(), original(row, &root, 1)?))
        })?
        .collect()
}

impl ApplyStore<'_> {
    pub(crate) fn originals_root(&self) -> PathBuf {
        self.paths.originals_root()
    }

    pub(crate) fn stage_original(
        &mut self,
        path: &Path,
        original: &Original,
        intent: &Intent,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO file_originals (id, path, owner, kind, manifest_digest, status, intent)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'capturing', ?6)",
                params![
                    original.id,
                    path.to_str(),
                    original.owner,
                    original.kind.map_or("missing", |kind| kind.as_str()),
                    original.manifest_digest,
                    encode(intent)?
                ],
            )?;
            Ok(())
        })
    }

    pub(crate) fn stage_restore(
        &mut self,
        path: &Path,
        id: &str,
        intent: &Intent,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            if tx.execute(
                "UPDATE file_originals SET status = 'restoring', intent = ?3
                 WHERE id = ?1 AND path = ?2 AND status = 'active'",
                params![id, path.to_str(), encode(intent)?],
            )? != 1
            {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            Ok(())
        })
    }

    pub(crate) fn original_operations(&self) -> Result<Vec<Operation>, ReadBindingError> {
        let root = self.originals_root();
        let entries = (|| {
            self.connection
                .prepare(
                    "SELECT path, status, id, owner, kind, manifest_digest, intent FROM file_originals
                 WHERE status IN ('capturing', 'restoring', 'cleanup') ORDER BY path",
                )?
                .query_map([], |row| {
                    let intent = row
                        .get::<_, Option<String>>(6)?
                        .map(|value| {
                            serde_json::from_str(&value).map_err(|error| {
                                rusqlite::Error::FromSqlConversionFailure(
                                    6,
                                    rusqlite::types::Type::Text,
                                    Box::new(error),
                                )
                            })
                        })
                        .transpose()?;
                    Ok(Operation {
                        path: row.get::<_, String>(0)?.into(),
                        status: row.get(1)?,
                        original: original(row, &root, 2)?,
                        intent,
                    })
                })?
                .collect::<rusqlite::Result<_>>()
        })();
        entries.map_err(|err| self.paths.read_sqlite_error(err))
    }

    pub(crate) fn recover_capture(
        &mut self,
        path: &Path,
        original: &Original,
        kind: ResourceKind,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO managed_resources (path, kind) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                params![path.to_str(), kind.as_str()],
            )?;
            tx.execute(
                "UPDATE file_originals SET status = 'active', intent = NULL WHERE id = ?1",
                [&original.id],
            )?;
            Ok(())
        })
    }

    pub(crate) fn set_original_status(
        &mut self,
        id: &str,
        status: &str,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "UPDATE file_originals SET status = ?2, intent = NULL WHERE id = ?1",
                [id, status],
            )?;
            Ok(())
        })
    }

    pub(crate) fn forget_original(&mut self, id: &str) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "DELETE FROM file_originals WHERE id = ?1 AND status = 'cleanup'",
                [id],
            )?;
            Ok(())
        })
    }
}

fn encode(intent: &Intent) -> rusqlite::Result<String> {
    serde_json::to_string(intent)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

pub(crate) struct Operation {
    pub path: PathBuf,
    pub status: String,
    pub original: Original,
    pub intent: Option<Intent>,
}
