use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Result, params};

use super::{ApplyStore, ReadBindingError, table_exists};

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS package_config_baselines (
        path TEXT PRIMARY KEY NOT NULL,
        uid INTEGER,
        gid INTEGER,
        mode INTEGER,
        owner_name TEXT,
        group_name TEXT,
        package TEXT,
        service TEXT,
        source TEXT NOT NULL CHECK (source IN ('file', 'package', 'service', 'explicit')),
        CHECK (
            (uid IS NULL AND gid IS NULL AND mode IS NULL)
            OR (uid IS NOT NULL AND gid IS NOT NULL AND mode IS NOT NULL
                AND uid BETWEEN 0 AND 4294967294 AND gid BETWEEN 0 AND 4294967294
                AND mode BETWEEN 0 AND 4095)
        )
    )";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Attributes {
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Baseline {
    pub attributes: Option<Attributes>,
    pub owner_name: Option<String>,
    pub group_name: Option<String>,
    pub package: Option<String>,
    pub service: Option<String>,
    pub source: String,
}

pub(crate) type Baselines = BTreeMap<PathBuf, Baseline>;

pub(super) fn read(connection: &Connection) -> Result<Baselines> {
    if !table_exists(connection, "package_config_baselines")? {
        return Ok(Baselines::new());
    }
    let mut query =
        connection.prepare("SELECT path, uid, gid, mode, owner_name, group_name, package, service, source FROM package_config_baselines")?;
    query
        .query_map([], |row| {
            let path = PathBuf::from(row.get::<_, String>(0)?);
            let attributes = if let Some(uid) = row.get(1)? {
                Some(Attributes {
                    uid,
                    gid: row.get(2)?,
                    mode: row.get(3)?,
                })
            } else {
                None
            };
            Ok((
                path,
                Baseline {
                    attributes,
                    owner_name: row.get(4)?,
                    group_name: row.get(5)?,
                    package: row.get(6)?,
                    service: row.get(7)?,
                    source: row.get(8)?,
                },
            ))
        })?
        .collect()
}

impl ApplyStore<'_> {
    pub(crate) fn remember_package_config(
        &mut self,
        path: &Path,
        baseline: &Baseline,
    ) -> Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO package_config_baselines
                    (path, uid, gid, mode, owner_name, group_name, package, service, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(path) DO UPDATE SET uid = excluded.uid, gid = excluded.gid,
                    mode = excluded.mode, owner_name = excluded.owner_name, group_name = excluded.group_name,
                    package = excluded.package, service = excluded.service, source = excluded.source
                 WHERE package_config_baselines.uid IS NULL AND excluded.uid IS NOT NULL",
                params![
                    path.to_str(),
                    baseline.attributes.map(|attrs| attrs.uid),
                    baseline.attributes.map(|attrs| attrs.gid),
                    baseline.attributes.map(|attrs| attrs.mode),
                    baseline.owner_name,
                    baseline.group_name,
                    baseline.package,
                    baseline.service,
                    baseline.source
                ],
            )?;
            Ok(())
        })
    }
}
