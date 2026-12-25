use std::io::{self, Read};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{ReadBindingError, StatePaths, actions, login_shells, migration, table_exists};
use crate::bundle::is_sha256;
use crate::target::actions::ActionStatus;

use std::path::{Component, Path};

use rusqlite::{Connection, OptionalExtension, params};

// Opening and closing a separate descriptor to check the SQLite header can
// release this process's POSIX record locks for that inode. Do it before any
// inspection connection opens and serialize these readers inside the daemon.
static READERS: Mutex<()> = Mutex::new(());
const DETAIL_LIMIT: u32 = 100;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DatabaseState {
    pub initialized: Option<bool>,
    pub legacy_migration_pending: bool,
    pub journal_recovery_needed: bool,
    pub apply_in_progress: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Snapshot {
    pub state: DatabaseState,
    pub bound_host: Option<String>,
    pub last_success: Option<SuccessfulRun>,
    pub latest_run: Option<ApplyRun>,
    pub history: Vec<ApplyRun>,
    pub managed: ManagedCounts,
    pub pending: PendingCounts,
    pub latest_failures: Vec<Failure>,
    pub findings: Vec<StateFinding>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SuccessfulRun {
    pub run_id: i64,
    pub workspace_id: String,
    pub bundle_sha256: String,
    pub finished_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApplyRun {
    pub run_id: i64,
    pub status: String,
    pub bundle_sha256: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ManagedCounts {
    pub files: u64,
    pub directories: u64,
    pub symlinks: u64,
    pub disks_fstab: u64,
    pub login_shells: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PendingCounts {
    pub withdrawals: u64,
    pub actions: u64,
    pub incomplete_intents: u64,
    #[serde(default)]
    pub disk_directories: u64,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub withdrawal_details: Vec<PathDetail>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub action_details: Vec<ActionDetail>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub disk_directory_details: Vec<DiskDirectoryDetail>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PathDetail {
    pub path: Option<String>,
    pub sensitive: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ActionDetail {
    pub name: Option<String>,
    pub account: Option<String>,
    pub status: String,
    #[serde(flatten)]
    pub watched: PathDetail,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DiskDirectoryDetail {
    #[serde(flatten)]
    pub mountpoint: PathDetail,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Failure {
    pub category: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub resource: Option<PathDetail>,
}

#[derive(Debug)]
pub(crate) enum StateFinding {
    Migration,
    MigrationConflict,
    MigrationUnreadable,
    ApplyActive,
    LockUnavailable,
    UnsafeLock,
    JournalRecovery,
    UnsupportedJournal,
    Permission,
    Invalid,
    Io,
}

impl StateFinding {
    pub fn code(&self) -> u8 {
        match self {
            Self::Migration
            | Self::MigrationConflict
            | Self::UnsafeLock
            | Self::JournalRecovery
            | Self::UnsupportedJournal
            | Self::Invalid => 4,
            Self::ApplyActive | Self::LockUnavailable | Self::Permission => 3,
            Self::Io | Self::MigrationUnreadable => 1,
        }
    }

    pub fn summary(&self) -> &'static str {
        match self {
            Self::Migration => "存在旧版目标状态，等待迁移",
            Self::MigrationConflict => "新旧位置都存在目标状态，迁移冲突",
            Self::MigrationUnreadable => "无法检查旧版目标状态",
            Self::ApplyActive => "正在应用配置，状态快照暂不可用",
            Self::LockUnavailable => "无法读取应用锁，数据库快照可能早于正在进行的应用",
            Self::UnsafeLock => "应用锁的类型或属主异常",
            Self::JournalRecovery => "数据库需要恢复上次中断留下的回滚日志",
            Self::UnsupportedJournal => {
                "检测到 WAL 模式或残留的 WAL 侧文件，已跳过可能更新共享内存的检查"
            }
            Self::Permission => "权限不足，无法读取目标状态",
            Self::Invalid => "目标状态数据库或数据库架构异常",
            Self::Io => "无法读取目标状态",
        }
    }

    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Migration => Some("完成正在进行的应用后，运行 sudo dotm __initialize-state"),
            Self::MigrationConflict => Some("保留两份状态，由管理员核对后再迁移"),
            Self::Permission | Self::LockUnavailable => Some(crate::daemon::SOCKET_ACCESS_HINT),
            _ => None,
        }
    }
}

impl StatePaths {
    pub(crate) fn inspect_snapshot<T>(
        &self,
        history_limit: usize,
        verbose: bool,
        check_integrity: bool,
        read_machine: impl FnOnce() -> T,
    ) -> (Snapshot, T) {
        let _reader = READERS.lock().expect("dotm state inspection readers");
        let guard = self.read_lock(false);
        let machine = read_machine();
        let mut snapshot = Snapshot::default();
        if self.database == Path::new(super::SYSTEM_DATABASE) {
            match migration::has_legacy_state() {
                Ok(true) => {
                    snapshot.state.legacy_migration_pending = true;
                    let finding = match migration::has_legacy_conflict() {
                        Ok(true) => StateFinding::MigrationConflict,
                        Ok(false) => StateFinding::Migration,
                        Err(_) => StateFinding::MigrationUnreadable,
                    };
                    snapshot.findings.push(finding);
                }
                Ok(false) => {}
                Err(_) => snapshot.findings.push(StateFinding::MigrationUnreadable),
            }
        }
        let guard = match guard {
            Ok(guard) => guard,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                snapshot.findings.push(StateFinding::LockUnavailable);
                // The read-only SQLite transaction still supplies one consistent
                // snapshot. The lock and any in-progress operation are unknown.
                None
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                snapshot.state.apply_in_progress = true;
                snapshot.findings.push(StateFinding::ApplyActive);
                return (snapshot, machine);
            }
            Err(_) => {
                snapshot.findings.push(StateFinding::UnsafeLock);
                return (snapshot, machine);
            }
        };
        if snapshot.state.legacy_migration_pending {
            return (snapshot, machine);
        }
        if let Err(finding) = require_rollback_format(&self.database) {
            snapshot.findings.push(finding);
            return (snapshot, machine);
        }
        let mut result = || -> Result<(), ReadBindingError> {
            let Some(connection) = self.open_read_only()? else {
                snapshot.state.initialized = Some(false);
                return Ok(());
            };
            let sql_error = |source| self.read_sqlite_error(source);
            configure_reader(&connection).map_err(sql_error)?;
            let transaction = connection.unchecked_transaction().map_err(sql_error)?;
            let connection = &transaction;
            let pages: u64 = connection
                .pragma_query_value(None, "page_count", |row| row.get(0))
                .map_err(sql_error)?;
            snapshot.state.initialized = Some(pages != 0);
            if pages != 0 {
                snapshot.bound_host = self.binding(connection)?;
                if check_integrity {
                    quick_check(connection).map_err(sql_error)?;
                    check_schema(connection).map_err(sql_error)?;
                } else {
                    collect_status(connection, &mut snapshot, history_limit, verbose)
                        .map_err(sql_error)?;
                }
            }
            Ok(())
        };
        if let Err(error) = result() {
            record_error(&mut snapshot, error);
        }
        if guard.is_some() {
            for run in snapshot.latest_run.iter_mut().chain(&mut snapshot.history) {
                if run.status == "running" {
                    run.status = "interrupted".to_owned();
                }
            }
            // A shared apply lock rules out a live action. As in apply's recovery,
            // an old running record cannot establish whether its command completed.
            let queue = snapshot
                .pending
                .action_details
                .iter_mut()
                .map(|action| &mut action.status);
            let history = snapshot
                .latest_failures
                .iter_mut()
                .filter(|failure| failure.category == "action")
                .map(|failure| &mut failure.status);
            for status in queue.chain(history) {
                if status == "running" {
                    *status = ActionStatus::Unknown.as_str().to_owned();
                }
            }
        }
        let login_database = login_shells::LoginShellDatabase::new(self);
        match require_rollback_format(&login_database.path) {
            Ok(()) => match login_database.inspect_counts(check_integrity) {
                Ok((managed, pending)) => {
                    snapshot.managed.login_shells = managed;
                    snapshot.pending.incomplete_intents += pending;
                }
                Err(error) => record_error(&mut snapshot, error),
            },
            Err(finding) => snapshot.findings.push(finding),
        }
        (snapshot, machine)
    }
}

fn record_error(snapshot: &mut Snapshot, error: ReadBindingError) {
    let finding = if error.needs_rollback() {
        snapshot.state.journal_recovery_needed = true;
        if matches!(&error, ReadBindingError::Sqlite { path, .. } if path.file_name().is_some_and(|name| name == "state.db"))
        {
            snapshot.state.initialized = Some(true);
        }
        StateFinding::JournalRecovery
    } else if error.permission_denied() {
        StateFinding::Permission
    } else if matches!(error, ReadBindingError::InvalidHost { .. })
        || matches!(&error, ReadBindingError::Io { source, .. } if source.kind() == io::ErrorKind::InvalidData)
    {
        StateFinding::Invalid
    } else {
        // SQLite return codes can carry details from arbitrary stored strings.
        // Only publish the classification.
        match error {
            ReadBindingError::Sqlite {
                source: rusqlite::Error::SqliteFailure(failure, _),
                ..
            } if matches!(
                failure.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
            {
                StateFinding::LockUnavailable
            }
            ReadBindingError::Sqlite { .. } => StateFinding::Invalid,
            _ => StateFinding::Io,
        }
    };
    snapshot.findings.push(finding);
}

pub(super) fn require_rollback_format(path: &Path) -> Result<(), StateFinding> {
    let parent = crate::target::open_parent(path).map_err(classify_io)?;
    let Some(parent) = parent else {
        return Ok(());
    };
    let filename = path.file_name().ok_or(StateFinding::Invalid)?;
    let directory = crate::target::descriptor_path(&parent);
    // A stale sidecar can make SQLite try WAL shared memory even when the
    // database header still specifies rollback mode. Do not open SQLite if
    // either sidecar exists, including a dangling symlink.
    for suffix in ["-wal", "-shm"] {
        let mut name = filename.to_os_string();
        name.push(suffix);
        match std::fs::symlink_metadata(directory.join(name)) {
            Ok(_) => return Err(StateFinding::UnsupportedJournal),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(classify_io(error)),
        }
    }
    let anchored = directory.join(filename);
    match std::fs::symlink_metadata(&anchored) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(StateFinding::Invalid),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(classify_io(error)),
    }
    let mut file = crate::target::open_regular(&anchored).map_err(classify_io)?;
    let mut header = [0; 20];
    match file.read_exact(&mut header) {
        Ok(()) if header.starts_with(b"SQLite format 3\0") && header[18..20].contains(&2) => {
            Err(StateFinding::UnsupportedJournal)
        }
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
        Err(error) => Err(classify_io(error)),
    }
}

fn classify_io(error: io::Error) -> StateFinding {
    match error.kind() {
        io::ErrorKind::PermissionDenied => StateFinding::Permission,
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => StateFinding::Invalid,
        _ => StateFinding::Io,
    }
}

pub(super) fn configure_reader(connection: &Connection) -> rusqlite::Result<()> {
    connection.busy_timeout(Duration::ZERO)?;
    connection.execute_batch(
        "PRAGMA trusted_schema = OFF; PRAGMA temp_store = MEMORY; PRAGMA query_only = ON",
    )
}

pub(super) fn quick_check(connection: &Connection) -> rusqlite::Result<()> {
    let result: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if result == "ok" {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}

fn check_schema(connection: &Connection) -> rusqlite::Result<()> {
    // The install hook creates the core tables. Later-release tables may only
    // appear when an initialized target next applies a package.
    for table in [
        "host_binding",
        "managed_resources",
        "apply_runs",
        "last_success",
    ] {
        if !table_exists(connection, table)? {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    Ok(())
}

fn collect_status(
    connection: &Connection,
    snapshot: &mut Snapshot,
    history_limit: usize,
    verbose: bool,
) -> rusqlite::Result<()> {
    snapshot.last_success = optional_success(connection)?;
    if table_exists(connection, "apply_runs")? {
        let mut query = connection.prepare(
            "SELECT id, status, bundle_sha256, started_at, finished_at, error IS NOT NULL
             FROM apply_runs ORDER BY id DESC LIMIT ?1",
        )?;
        let read = |row: &rusqlite::Row<'_>| {
            Ok(ApplyRun {
                run_id: row.get(0)?,
                status: known_status(row.get(1)?)?,
                bundle_sha256: digest(row.get(2)?)?,
                started_at: timestamp(row.get(3)?)?,
                finished_at: row
                    .get::<_, Option<String>>(4)?
                    .map(timestamp)
                    .transpose()?,
                error: row
                    .get::<_, bool>(5)?
                    .then(|| "应用失败详情已隐藏".to_owned()),
            })
        };
        snapshot.latest_run = query.query_row([1], read).optional()?;
        if history_limit > 0 {
            snapshot.history = query
                .query_map([history_limit], read)?
                .collect::<rusqlite::Result<_>>()?;
        }
    }
    if table_exists(connection, "managed_resources")? {
        let mut query =
            connection.prepare("SELECT kind, COUNT(*) FROM managed_resources GROUP BY kind")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let count = row.get(1)?;
            match row.get::<_, String>(0)?.as_str() {
                "file" => snapshot.managed.files = count,
                "directory" => snapshot.managed.directories = count,
                "symlink" => snapshot.managed.symlinks = count,
                _ => return Err(rusqlite::Error::InvalidQuery),
            }
        }
    }
    snapshot.managed.disks_fstab = count_table(connection, "managed_disks_fstab", "")?;
    snapshot.pending.withdrawals = count_table(connection, "pending_withdrawals", "")?;
    snapshot.pending.incomplete_intents = count_table(connection, "deletion_intents", "")?
        + count_table(connection, "action_write_intents", "")?
        + count_table(
            connection,
            "file_originals",
            "WHERE status IN ('capturing', 'restoring', 'cleanup')",
        )?
        + count_table(connection, "pending_disks_fstab", "")?
        + count_table(connection, "environment_files", "WHERE pending IS NOT NULL")?
        + count_table(
            connection,
            "account_sudoers_files",
            "WHERE pending IS NOT NULL",
        )?;
    snapshot.pending.disk_directories = count_table(connection, "pending_disk_directories", "")?;
    let has_actions = table_exists(connection, "pending_actions")?;
    if has_actions {
        let query = format!("SELECT COUNT(*) FROM ({})", actions::PENDING_ACTIONS_QUERY);
        snapshot.pending.actions = connection.query_row(&query, [], |row| row.get(0))?;
    }
    if verbose {
        let sensitive = sensitive_paths(connection)?;
        if snapshot.pending.withdrawals > 0 {
            let mut query = connection
                .prepare("SELECT path FROM pending_withdrawals ORDER BY path LIMIT ?1")?;
            snapshot.pending.withdrawal_details = query
                .query_map([DETAIL_LIMIT], |row| {
                    Ok(path_detail(row.get(0)?, &sensitive))
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        if has_actions && snapshot.pending.actions > 0 {
            let query = format!(
                "SELECT account, name, path, status FROM ({}) ORDER BY account, name, path LIMIT ?1",
                actions::PENDING_ACTIONS_QUERY,
            );
            snapshot.pending.action_details = connection
                .prepare(&query)?
                .query_map([DETAIL_LIMIT], |row| {
                    let watched = path_detail(row.get(2)?, &sensitive);
                    Ok(ActionDetail {
                        name: if watched.sensitive {
                            None
                        } else {
                            identifier(row.get(1)?)
                        },
                        account: if watched.sensitive {
                            None
                        } else {
                            identifier(row.get(0)?)
                        },
                        status: known_status(row.get(3)?)?,
                        watched,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        if snapshot.pending.disk_directories > 0 {
            let mut query = connection.prepare(
                "SELECT mountpoint, error FROM pending_disk_directories ORDER BY mountpoint LIMIT ?1",
            )?;
            snapshot.pending.disk_directory_details = query
                .query_map([DETAIL_LIMIT], |row| {
                    let mountpoint = path_detail(row.get(0)?, &sensitive);
                    let error = if mountpoint.sensitive {
                        None
                    } else {
                        row.get(1)?
                    };
                    Ok(DiskDirectoryDetail { mountpoint, error })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        if let Some(run) = &snapshot.latest_run
            && run.status != "succeeded"
        {
            snapshot.latest_failures = failures(connection, run.run_id, &sensitive)?;
        }
    }
    Ok(())
}

fn optional_success(connection: &Connection) -> rusqlite::Result<Option<SuccessfulRun>> {
    if !table_exists(connection, "last_success")? {
        return Ok(None);
    }
    connection
        .query_row(
            "SELECT run_id, workspace_id, bundle_sha256, finished_at FROM last_success WHERE singleton = 1",
            [],
            |row| {
                let workspace_id: String = row.get(1)?;
                digest(workspace_id.strip_prefix("sha256:").unwrap_or(&workspace_id).to_owned())?;
                Ok(SuccessfulRun {
                    run_id: row.get(0)?,
                    workspace_id,
                    bundle_sha256: digest(row.get(2)?)?,
                    finished_at: timestamp(row.get(3)?)?,
                })
            },
        )
        .optional()
}

fn count_table(connection: &Connection, table: &str, condition: &str) -> rusqlite::Result<u64> {
    if !table_exists(connection, table)? {
        return Ok(0);
    }
    connection.query_row(
        &format!("SELECT COUNT(*) FROM {table} {condition}"),
        [],
        |row| row.get(0),
    )
}

fn sensitive_paths(connection: &Connection) -> rusqlite::Result<Option<Vec<String>>> {
    if !table_exists(connection, "sensitive_paths")? {
        // Older databases without sensitivity tracking cannot establish which
        // paths are safe to include in a privileged response.
        return Ok(None);
    }
    connection
        .prepare("SELECT path FROM sensitive_paths")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map(Some)
}

fn path_detail(value: String, known: &Option<Vec<String>>) -> PathDetail {
    let path = Path::new(&value);
    let visible = value.len() <= 512
        && !value.chars().any(char::is_control)
        && !value.contains("AGE-SECRET-KEY-")
        && path.is_absolute()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
        && !path.starts_with("/etc/dotm/.current")
        && !path.starts_with("/etc/dotm/age")
        && known.as_ref().is_some_and(|paths| {
            paths
                .iter()
                .all(|other| !path.starts_with(other) && !Path::new(other).starts_with(path))
        });
    PathDetail {
        path: visible.then_some(value),
        sensitive: !visible,
    }
}

fn failures(
    connection: &Connection,
    run_id: i64,
    sensitive: &Option<Vec<String>>,
) -> rusqlite::Result<Vec<Failure>> {
    let mut failures = Vec::new();
    for (category, table, complete, fields, order) in [
        (
            "resource",
            "apply_run_resources",
            "completed",
            "path, NULL, NULL, NULL, NULL",
            "path",
        ),
        (
            "account",
            "apply_run_accounts",
            "completed",
            "NULL, name, NULL, operation, NULL",
            "name, operation",
        ),
        (
            "action",
            "apply_run_actions",
            "succeeded",
            "NULL, account, name, NULL, paths",
            "account, name",
        ),
    ] {
        if !table_exists(connection, table)? {
            continue;
        }
        let query = format!(
            "SELECT status, {fields} FROM {table} WHERE run_id = ?1 AND status <> ?2 ORDER BY {order} LIMIT ?3"
        );
        let mut statement = connection.prepare(&query)?;
        let rows = statement.query_map(params![run_id, complete, DETAIL_LIMIT], |row| {
            // Withhold identifying details for actions that touch any protected
            // path. The path list and source declarations never enter the response.
            let expose_names = category != "action"
                || row
                    .get_ref(5)?
                    .as_str()
                    .ok()
                    .and_then(|paths| serde_json::from_str::<Vec<String>>(paths).ok())
                    .is_some_and(|paths| {
                        sensitive.is_some()
                            && paths
                                .into_iter()
                                .all(|path| !path_detail(path, sensitive).sensitive)
                    });
            let get_identifier = |index| -> rusqlite::Result<Option<String>> {
                if expose_names {
                    Ok(row.get::<_, Option<String>>(index)?.and_then(identifier))
                } else {
                    Ok(None)
                }
            };
            Ok(Failure {
                category: category.to_owned(),
                status: known_status(row.get(0)?)?,
                resource: row
                    .get::<_, Option<String>>(1)?
                    .map(|value| path_detail(value, sensitive)),
                account: get_identifier(2)?,
                name: get_identifier(3)?,
                operation: get_identifier(4)?,
            })
        })?;
        for row in rows {
            failures.push(row?);
        }
    }
    Ok(failures)
}

fn digest(value: String) -> rusqlite::Result<String> {
    is_sha256(&value)
        .then_some(value)
        .ok_or(rusqlite::Error::InvalidQuery)
}

fn known_status(value: String) -> rusqlite::Result<String> {
    matches!(
        value.as_str(),
        "running" | "succeeded" | "failed" | "interrupted" | "completed" | "pending" | "unknown"
    )
    .then_some(value)
    .ok_or(rusqlite::Error::InvalidQuery)
}

fn timestamp(value: String) -> rusqlite::Result<String> {
    (value.len() == 19
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || b" :-".contains(&byte)))
    .then_some(value)
    .ok_or(rusqlite::Error::InvalidQuery)
}

fn identifier(value: String) -> Option<String> {
    (!value.is_empty()
        && value.len() <= 128
        && !value.contains("AGE-SECRET-KEY-")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:@-".contains(&byte)))
    .then_some(value)
}
