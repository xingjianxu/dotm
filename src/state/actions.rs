use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Result, Transaction, params};

use crate::target::actions::identity::{self, Identity};
use crate::target::actions::{Action, ActionStatus, EarlyWatch, PendingAction};

use super::{ApplyStore, ReadBindingError, table_exists};

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS action_watches (
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        source TEXT NOT NULL, account TEXT NOT NULL, name TEXT NOT NULL, path TEXT NOT NULL,
        PRIMARY KEY (run_id, path, account, name, source)
    );
    CREATE TABLE IF NOT EXISTS action_write_intents (
        path TEXT PRIMARY KEY NOT NULL,
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        identity TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS pending_actions (
        source TEXT NOT NULL, account TEXT NOT NULL, name TEXT NOT NULL, path TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'failed')),
        PRIMARY KEY (account, name, source, path)
    );
    CREATE TABLE IF NOT EXISTS apply_run_actions (
        run_id INTEGER NOT NULL REFERENCES apply_runs(id),
        account TEXT NOT NULL, name TEXT NOT NULL, sources TEXT NOT NULL, paths TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN ('running', 'succeeded', 'failed', 'unknown')),
        error TEXT,
        PRIMARY KEY (run_id, account, name)
    );";

pub(super) fn trigger(tx: &Transaction<'_>, run: i64, path: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO pending_actions (source, account, name, path, status)
         SELECT source, account, name, path, 'pending' FROM action_watches
         WHERE run_id = ?1 AND path = ?2 ON CONFLICT DO NOTHING",
        params![run, path],
    )?;
    Ok(())
}

pub(super) fn complete_write(
    tx: &Transaction<'_>,
    run: i64,
    path: &str,
    published: bool,
) -> Result<()> {
    if published {
        trigger(tx, run, path)?;
    }
    tx.execute(
        "DELETE FROM action_write_intents WHERE run_id = ?1 AND path = ?2",
        params![run, path],
    )?;
    Ok(())
}

pub(super) const PENDING_ACTIONS_QUERY: &str =
    "SELECT source, account, name, path, status, NULL FROM pending_actions
     UNION ALL
     SELECT w.source, w.account, w.name, w.path, 'pending', i.identity
     FROM action_write_intents AS i
     JOIN action_watches AS w ON w.run_id = i.run_id AND w.path = i.path";

pub(super) fn read(connection: &Connection) -> Result<Vec<PendingAction>> {
    if !table_exists(connection, "pending_actions")? {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(PENDING_ACTIONS_QUERY)?;
    statement
        .query_map([], |row| {
            Ok(PendingAction {
                source: row.get(0)?,
                account: row.get(1)?,
                name: row.get(2)?,
                path: PathBuf::from(row.get::<_, String>(3)?),
                status: match row.get::<_, String>(4)?.as_str() {
                    "running" => ActionStatus::Unknown,
                    "failed" => ActionStatus::Failed,
                    _ => ActionStatus::Pending,
                },
                identity: row.get(5)?,
            })
        })?
        .collect()
}

const INSERT_WATCH: &str =
    "INSERT OR IGNORE INTO action_watches (run_id, source, account, name, path)
                           VALUES (?1, ?2, ?3, ?4, ?5)";

fn record_watches(
    tx: &Transaction<'_>,
    run: i64,
    actions: &[Action],
    only_paths: Option<&BTreeSet<PathBuf>>,
) -> Result<()> {
    let mut insert = tx.prepare_cached(INSERT_WATCH)?;
    for action in actions {
        for source in &action.sources {
            for path in action
                .watch
                .iter()
                .filter(|path| only_paths.is_none_or(|paths| paths.contains(*path)))
            {
                insert.execute(params![
                    run,
                    source.path,
                    action.account_key(),
                    action.key(),
                    path.to_str()
                ])?;
            }
        }
    }
    Ok(())
}

impl ApplyStore<'_> {
    pub(crate) fn register_actions(
        &mut self,
        run: i64,
        actions: &[Action],
    ) -> std::result::Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "UPDATE apply_run_actions SET status = 'unknown' WHERE status = 'running'",
                [],
            )?;
            tx.execute(
                "DELETE FROM action_watches
                 WHERE run_id NOT IN (SELECT run_id FROM action_write_intents)
                   AND run_id NOT IN (SELECT run_id FROM deletion_intents)",
                [],
            )?;
            for row in read(tx)? {
                if row.identity.is_none() && !actions.iter().any(|action| action.matches(&row)) {
                    tx.execute(
                        "DELETE FROM pending_actions WHERE (account, name, source, path) = (?1, ?2, ?3, ?4)",
                        params![row.account, row.name, row.source, row.path.to_str()],
                    )?;
                }
            }
            record_watches(tx, run, actions, None)
        })
    }

    pub(crate) fn register_early_watches(
        &mut self,
        run: i64,
        actions: &[Action],
        deferred: &[EarlyWatch],
        paths: &BTreeSet<PathBuf>,
    ) -> std::result::Result<(), ReadBindingError> {
        self.transaction(|tx| {
            record_watches(tx, run, actions, Some(paths))?;
            let mut insert = tx.prepare_cached(INSERT_WATCH)?;
            for watch in deferred.iter().filter(|watch| paths.contains(&watch.path)) {
                for source in &watch.source_paths {
                    insert.execute(params![
                        run,
                        source,
                        watch.account,
                        watch.action,
                        watch.path.to_str()
                    ])?;
                }
            }
            Ok(())
        })
    }

    pub(crate) fn queue_reload(
        &mut self,
        account: &str,
        path: &Path,
    ) -> std::result::Result<(), ReadBindingError> {
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO pending_actions (source, account, name, path, status)
                  VALUES ('', ?1, ?2, ?3, 'pending') ON CONFLICT DO NOTHING",
                params![account, crate::target::systemd::RELOAD_KEY, path.to_str()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn start_action_write(
        &mut self,
        run: i64,
        path: &Path,
        identity: &Identity,
    ) -> std::result::Result<(), ReadBindingError> {
        let recorded = serde_json::to_string(identity).map_err(|error| {
            self.paths
                .read_sqlite_error(rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
        })?;
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO action_write_intents (run_id, path, identity) VALUES (?1, ?2, ?3)",
                params![run, path.to_str(), recorded],
            )?;
            Ok(())
        })
    }

    pub(crate) fn recover_action_writes(
        &mut self,
        actions: &[Action],
        early_paths: Option<&BTreeSet<PathBuf>>,
    ) -> std::result::Result<(), ReadBindingError> {
        let intents = || -> Result<Vec<(i64, String, String)>> {
            let mut statement = self
                .connection
                .prepare("SELECT run_id, path, identity FROM action_write_intents ORDER BY path")?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        };
        let watched: BTreeSet<_> = self
            .pending_actions()?
            .into_iter()
            .filter_map(|entry| {
                (entry.identity.is_some() && actions.iter().any(|action| action.matches(&entry)))
                    .then_some(entry.path)
            })
            .collect();
        for (run, path, recorded) in
            intents().map_err(|error| self.paths.read_sqlite_error(error))?
        {
            if early_paths.is_some_and(|paths| !paths.contains(Path::new(&path))) {
                continue;
            }
            // During early recovery preserve publication evidence until account
            // creation lets the ordinary registration validate all watches.
            let published = (early_paths.is_some() || watched.contains(Path::new(&path)))
                && identity::published(Path::new(&path), &recorded).map_err(|source| {
                    ReadBindingError::Io {
                        path: PathBuf::from(&path),
                        source,
                    }
                })?;
            self.transaction(|tx| complete_write(tx, run, &path, published))?;
        }
        Ok(())
    }

    pub(crate) fn pending_actions(
        &self,
    ) -> std::result::Result<Vec<PendingAction>, ReadBindingError> {
        read(&self.connection).map_err(|error| self.paths.read_sqlite_error(error))
    }

    pub(crate) fn start_action(
        &mut self,
        run: i64,
        action: &Action,
    ) -> std::result::Result<(), ReadBindingError> {
        let encode = |error| {
            self.paths
                .read_sqlite_error(rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
        };
        let paths = serde_json::to_string(&action.paths).map_err(encode)?;
        let sources = serde_json::to_string(&action.sources).map_err(encode)?;
        self.transaction(|tx| {
            tx.execute(
                "INSERT INTO apply_run_actions (run_id, account, name, sources, paths, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'running')",
                params![run, action.account_key(), action.key(), sources, paths],
            )?;
            tx.execute(
                "UPDATE pending_actions SET status = 'running' WHERE account = ?1 AND name = ?2",
                params![action.account_key(), action.key()],
            )?;
            Ok(())
        })
    }

    pub(crate) fn finish_action(
        &mut self,
        run: i64,
        action: &Action,
        error: Option<&str>,
    ) -> std::result::Result<(), ReadBindingError> {
        let status = if error.is_some() {
            "failed"
        } else {
            "succeeded"
        };
        self.transaction(|tx| {
            tx.execute(
                "UPDATE apply_run_actions SET status = ?4, error = ?5
                 WHERE run_id = ?1 AND account = ?2 AND name = ?3",
                params![run, action.account_key(), action.key(), status, error],
            )?;
            let query = if error.is_some() {
                "UPDATE pending_actions SET status = 'failed' WHERE account = ?1 AND name = ?2"
            } else {
                "DELETE FROM pending_actions WHERE account = ?1 AND name = ?2"
            };
            tx.execute(query, params![action.account_key(), action.key()])?;
            Ok(())
        })
    }
}
