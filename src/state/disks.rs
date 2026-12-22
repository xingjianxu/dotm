use std::io;

use rusqlite::{Connection, OptionalExtension, params};

use super::{ApplyStore, ReadBindingError, table_exists};
use crate::bundle::sha256;
use crate::target::disks::{self, DisksPlan, EntryKind, FSTAB, ManagedEntry};

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS managed_disks_fstab (
        entry_key TEXT PRIMARY KEY NOT NULL,
        disk_name TEXT NOT NULL,
        is_system_disk INTEGER NOT NULL CHECK (is_system_disk IN (0, 1)),
        kind TEXT NOT NULL CHECK (kind IN ('mount', 'swap'))
    );
    CREATE TABLE IF NOT EXISTS pending_disks_fstab (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        before_digest TEXT,
        after_digest TEXT NOT NULL,
        entries TEXT NOT NULL
    );";

#[derive(Debug, Default)]
pub(crate) struct History {
    pub entries: Vec<ManagedEntry>,
    pending: Option<Pending>,
}

#[derive(Debug)]
struct Pending {
    before: Option<String>,
    after: String,
    entries: Vec<ManagedEntry>,
}

impl History {
    pub(super) fn read(connection: &Connection) -> rusqlite::Result<Self> {
        let entries = if table_exists(connection, "managed_disks_fstab")? {
            connection
                .prepare("SELECT entry_key, disk_name, is_system_disk, kind FROM managed_disks_fstab ORDER BY entry_key")?
                .query_map([], |row| {
                    let kind = match row.get::<_, String>(3)?.as_str() {
                        "mount" => EntryKind::Mount,
                        "swap" => EntryKind::Swap,
                        _ => return Err(rusqlite::Error::InvalidQuery),
                    };
                    Ok(ManagedEntry {
                        entry_key: row.get(0)?,
                        disk_name: row.get(1)?,
                        is_system_disk: row.get(2)?,
                        kind,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?
        } else {
            Vec::new()
        };
        Ok(Self {
            entries,
            pending: Pending::read(connection)?,
        })
    }

    pub(crate) fn owns_fstab(&self) -> bool {
        self.pending.is_some() || !self.entries.is_empty()
    }

    pub(crate) fn has_unfinished_write(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn effective_entries(&self, current: Option<&[u8]>) -> io::Result<&[ManagedEntry]> {
        let published = self
            .pending
            .as_ref()
            .map(|pending| pending.published(current))
            .transpose()?
            .unwrap_or(false);
        Ok(if published {
            &self.pending.as_ref().expect("pending publication").entries
        } else {
            &self.entries
        })
    }
}

impl Pending {
    fn read(connection: &Connection) -> rusqlite::Result<Option<Self>> {
        if !table_exists(connection, "pending_disks_fstab")? {
            return Ok(None);
        }
        connection
            .query_row(
                "SELECT before_digest, after_digest, entries FROM pending_disks_fstab WHERE singleton = 1",
                [],
                |row| {
                    let encoded: String = row.get(2)?;
                    let entries = serde_json::from_str(&encoded).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2, rusqlite::types::Type::Text, Box::new(error),
                        )
                    })?;
                    Ok(Self { before: row.get(0)?, after: row.get(1)?, entries })
                },
            )
            .optional()
    }

    fn published(&self, current: Option<&[u8]>) -> io::Result<bool> {
        let digest = current.map(sha256);
        if digest.as_deref() == Some(self.after.as_str()) {
            Ok(true)
        } else if digest == self.before {
            Ok(false)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "/etc/fstab changed after an interrupted disks write; restore its pre-apply or staged contents before retrying",
            ))
        }
    }
}

impl ApplyStore<'_> {
    pub(crate) fn stage_disks(&mut self, plan: &DisksPlan) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            let entries = serde_json::to_string(&plan.entries)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            tx.execute(
                "INSERT INTO pending_disks_fstab (singleton, before_digest, after_digest, entries)
                 VALUES (1, ?1, ?2, ?3)
                 ON CONFLICT(singleton) DO UPDATE SET before_digest = excluded.before_digest,
                    after_digest = excluded.after_digest, entries = excluded.entries",
                params![
                    plan.original.as_deref().map(sha256),
                    sha256(&plan.contents),
                    entries
                ],
            )?;
            Ok(())
        })
    }

    pub(crate) fn recover_disks(&mut self) -> io::Result<()> {
        let pending = Pending::read(&self.connection).map_err(io::Error::other)?;
        let Some(pending) = pending else {
            return Ok(());
        };
        let current = disks::read_fstab()?;
        let published = pending.published(current.as_deref())?;
        self.transaction(|tx| {
            if published {
                publish(tx, &pending.entries)?;
            } else {
                tx.execute("DELETE FROM pending_disks_fstab", [])?;
            }
            Ok(())
        })
        .map_err(io::Error::other)
    }

    pub(crate) fn initialize_disks(
        &mut self,
        entries: &[ManagedEntry],
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| publish(tx, entries))
    }
}

pub(super) fn publish(connection: &Connection, entries: &[ManagedEntry]) -> rusqlite::Result<()> {
    connection.execute("DELETE FROM managed_disks_fstab", [])?;
    let mut insert = connection.prepare(
        "INSERT INTO managed_disks_fstab (entry_key, disk_name, is_system_disk, kind)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for entry in entries {
        insert.execute(params![
            entry.entry_key,
            entry.disk_name,
            entry.is_system_disk,
            entry.kind.as_str()
        ])?;
    }
    if entries.is_empty() {
        connection.execute("DELETE FROM managed_resources WHERE path = ?1", [FSTAB])?;
    }
    connection.execute("DELETE FROM pending_disks_fstab", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_interrupted_publication_using_fstab_bytes() {
        let pending = Pending {
            before: Some(sha256(b"old")),
            after: sha256(b"written"),
            entries: Vec::new(),
        };
        assert!(!pending.published(Some(b"old")).unwrap());
        assert!(pending.published(Some(b"written")).unwrap());
        assert_eq!(
            pending.published(Some(b"edited")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
        );
    }
}
