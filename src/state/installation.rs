use std::collections::BTreeMap;

use rusqlite::{Connection, params};

use super::{ApplyStore, OptionalExtension, ReadBindingError, StatePaths, table_exists};
use crate::target::actions::Action;

pub(crate) type PackageGroups = BTreeMap<String, Vec<String>>;

pub(crate) struct InstallSession {
    pub bundle_sha256: String,
    pub groups: Option<PackageGroups>,
}

pub(crate) struct InstalledPackages {
    pub bundle_sha256: String,
    pub groups: PackageGroups,
}

impl InstalledPackages {
    pub(super) fn read(connection: &Connection) -> rusqlite::Result<Option<Self>> {
        if !table_exists(connection, "install_attempts")? {
            return Ok(None);
        }
        connection
            .query_row(
                "SELECT last.bundle_sha256, i.package_groups FROM last_success last
             JOIN apply_runs r ON r.bundle_sha256 = last.bundle_sha256 AND r.status = 'succeeded'
             JOIN install_attempts i ON i.run_id = r.id AND i.package_groups IS NOT NULL
             ORDER BY r.id DESC LIMIT 1",
                [],
                |row| {
                    Ok(Self {
                        bundle_sha256: row.get(0)?,
                        groups: decode_groups(row.get(1)?)?,
                    })
                },
            )
            .optional()
    }
}

fn decode_groups(value: String) -> rusqlite::Result<PackageGroups> {
    serde_json::from_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(error))
    })
}

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS install_sessions (
        install_id TEXT PRIMARY KEY NOT NULL,
        bundle_sha256 TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS install_attempts (
        run_id INTEGER PRIMARY KEY REFERENCES apply_runs(id),
        install_id TEXT NOT NULL REFERENCES install_sessions(install_id),
        package_groups TEXT
    );
    CREATE TABLE IF NOT EXISTS install_actions (
        install_id TEXT NOT NULL REFERENCES install_sessions(install_id),
        account TEXT NOT NULL,
        name TEXT NOT NULL,
        run_id INTEGER NOT NULL REFERENCES install_attempts(run_id),
        status TEXT NOT NULL CHECK (status IN ('running', 'unknown', 'succeeded', 'failed')),
        PRIMARY KEY (install_id, account, name)
    );";

impl StatePaths {
    pub(crate) fn read_install_session(
        &self,
        id: &str,
    ) -> Result<Option<InstallSession>, ReadBindingError> {
        let Some(connection) = self.open_read_only()? else {
            return Ok(None);
        };
        let read = || {
            if !table_exists(&connection, "install_sessions")? {
                return Ok(None);
            }
            connection
                .query_row(
                    "SELECT bundle_sha256,
                         (SELECT package_groups FROM install_attempts
                          WHERE install_id = ?1 AND package_groups IS NOT NULL ORDER BY run_id LIMIT 1)
                     FROM install_sessions WHERE install_id = ?1",
                    [id],
                    |row| Ok(InstallSession {
                        bundle_sha256: row.get(0)?,
                        groups: row.get::<_, Option<String>>(1)?.map(decode_groups).transpose()?,
                    }),
                )
                .optional()
        };
        read().map_err(|error| self.read_sqlite_error(error))
    }
}

impl ApplyStore<'_> {
    pub(crate) fn begin_install_action(
        &mut self,
        id: &str,
        run: i64,
        action: &Action,
    ) -> Result<bool, ReadBindingError> {
        self.transaction(|tx| {
            let written = tx.execute(
                "INSERT INTO install_actions (install_id, account, name, run_id, status)
                 VALUES (?1, ?2, ?3, ?4, 'running')
                 ON CONFLICT (install_id, account, name) DO UPDATE SET run_id = excluded.run_id, status = 'running'
                 WHERE status != 'succeeded'",
                params![id, action.account_key(), action.key(), run],
            )?;
            Ok(written != 0)
        })
    }

    pub(crate) fn finish_install_action(
        &mut self,
        run: i64,
        action: &Action,
        success: bool,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "UPDATE install_actions SET status = ?4 WHERE run_id = ?1 AND account = ?2 AND name = ?3",
                params![run, action.account_key(), action.key(), if success { "succeeded" } else { "failed" }],
            )?;
            Ok(())
        })
    }
}
