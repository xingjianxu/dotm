use std::path::Path;

use rusqlite::{Connection, Transaction, params};

use super::{ApplyStore, ReadBindingError};
use crate::target::DiskDirectoryTask;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS pending_disk_directories (
        mountpoint TEXT PRIMARY KEY NOT NULL,
        host TEXT NOT NULL,
        task TEXT NOT NULL,
        error TEXT
    );";

pub(super) fn replace(
    tx: &Transaction<'_>,
    pending: Option<(&str, &[DiskDirectoryTask])>,
) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM pending_disk_directories", [])?;
    if let Some((host, tasks)) = pending {
        let mut statement = tx.prepare(
            "INSERT INTO pending_disk_directories (mountpoint, host, task) VALUES (?1, ?2, ?3)",
        )?;
        for task in tasks {
            let payload = serde_json::to_string(task)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            statement.execute(params![task.mountpoint, host, payload])?;
        }
    }
    Ok(())
}

fn pending(connection: &Connection, host: &str) -> rusqlite::Result<Vec<DiskDirectoryTask>> {
    let mut statement = connection.prepare(
        "SELECT mountpoint, host, task FROM pending_disk_directories ORDER BY mountpoint",
    )?;
    let mut rows = statement.query([])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let mountpoint: String = row.get(0)?;
        let task_host: String = row.get(1)?;
        let payload: String = row.get(2)?;
        let task: DiskDirectoryTask = serde_json::from_str(&payload).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        if host != task_host
            || mountpoint != task.mountpoint
            || !Path::new(&mountpoint).is_absolute()
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        result.push(task);
    }
    Ok(result)
}

impl ApplyStore<'_> {
    pub(crate) fn pending_disk_directory_tasks(
        &self,
        host: &str,
    ) -> Result<Vec<DiskDirectoryTask>, ReadBindingError> {
        pending(&self.connection, host).map_err(|error| self.paths.read_sqlite_error(error))
    }

    pub(crate) fn finish_disk_directory_task(
        &mut self,
        mountpoint: &str,
        error: Option<&str>,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            if let Some(error) = error {
                tx.execute(
                    "UPDATE pending_disk_directories SET error = ?2 WHERE mountpoint = ?1",
                    params![mountpoint, error],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM pending_disk_directories WHERE mountpoint = ?1",
                    [mountpoint],
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::DisksDirectory;

    #[test]
    fn queue_replacement_is_atomic_and_checks_host_and_path() {
        let mut database = Connection::open_in_memory().unwrap();
        database.execute_batch(SCHEMA).unwrap();
        let task = DiskDirectoryTask {
            disk: "system".into(),
            partition: "data".into(),
            mountpoint: "/data".into(),
            filesystem: "ext4".into(),
            subvol: None,
            partuuid: Some("8a56a527-f518-4725-a8f0-a3f2fea6f877".into()),
            directories: vec![DisksDirectory {
                path: "projects".into(),
                mode: Some(0o750),
                owner: None,
                group: None,
            }],
        };
        let tx = database.transaction().unwrap();
        replace(&tx, Some(("lab", std::slice::from_ref(&task)))).unwrap();
        tx.commit().unwrap();

        assert_eq!(pending(&database, "lab").unwrap(), vec![task.clone()]);
        assert!(pending(&database, "other").is_err());

        let tx = database.transaction().unwrap();
        assert!(replace(&tx, Some(("lab", &[task.clone(), task.clone()]))).is_err());
        tx.rollback().unwrap();
        assert_eq!(pending(&database, "lab").unwrap(), vec![task]);

        database
            .execute(
                "UPDATE pending_disk_directories SET mountpoint = '/other'",
                [],
            )
            .unwrap();
        assert!(pending(&database, "lab").is_err());

        let tx = database.transaction().unwrap();
        replace(&tx, None).unwrap();
        tx.commit().unwrap();
        assert!(pending(&database, "lab").unwrap().is_empty());
    }
}
