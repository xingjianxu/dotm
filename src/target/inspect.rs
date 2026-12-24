//! Read-only target inspection shared by local, daemon, and SSH callers.

use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;

use nix::unistd::{Group, Uid, User, getegid, geteuid, getgroups};
use serde::{Deserialize, Serialize};

use crate::config::{self, ConfigPaths, MachineSettings};
use crate::daemon::client::Client;
use crate::daemon::protocol::{DEFAULT_SOCKET_PATH, MAX_REQUEST_BYTES};
use crate::secrets::{self, Identity};
use crate::state::StatePaths;
use crate::state::inspect::{Snapshot, StateFinding};

pub use crate::state::inspect::{
    ActionDetail, ApplyRun, DatabaseState, Failure, ManagedCounts, PathDetail, PendingCounts,
    SuccessfulRun,
};

pub const MAX_HISTORY: usize = 100;
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("DOTM_GIT_COMMIT"),
    ")"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum InspectMode {
    Status,
    Doctor,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectRequest {
    pub mode: InspectMode,
    #[serde(default)]
    pub history_limit: usize,
    #[serde(default)]
    pub verbose: bool,
    #[serde(default)]
    pub expected_recipient: Option<String>,
    #[serde(default)]
    pub identity_required: bool,
}

impl InspectRequest {
    fn validate(&self) -> io::Result<()> {
        let valid = match self.mode {
            InspectMode::Status => {
                self.history_limit <= MAX_HISTORY
                    && self.expected_recipient.is_none()
                    && !self.identity_required
            }
            InspectMode::Doctor => {
                self.history_limit == 0
                    && !self.verbose
                    && (!self.identity_required || self.expected_recipient.is_some())
                    && self
                        .expected_recipient
                        .as_ref()
                        .is_none_or(|value| secrets::workspace::validate_recipient(value).is_ok())
            }
        };
        if valid {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "目标探测的请求参数无效",
            ))
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum InspectResponse {
    Status(Box<StatusReport>),
    Doctor(DoctorReport),
}

impl InspectResponse {
    pub fn mode(&self) -> InspectMode {
        match self {
            Self::Status(_) => InspectMode::Status,
            Self::Doctor(_) => InspectMode::Doctor,
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Status(report) => report.exit_code,
            Self::Doctor(report) => report.exit_code,
        }
    }

    pub fn wire_exit_code(&self) -> u8 {
        match self.exit_code() {
            2 => 1,
            code => code,
        }
    }

    fn socket_error(&mut self) {
        match self {
            Self::Status(report) => {
                report.exit_code = report.exit_code.max(3);
                report.status = report_status(report.exit_code).to_owned();
                report.errors.push(
                    "无法通过 dotm.socket 探测，已尝试本地只读检查。请确认本机 daemon 版本与 dotm 一致。"
                        .to_owned(),
                );
            }
            Self::Doctor(report) => {
                report.exit_code = report.exit_code.max(3);
                report.checks.push(Check::new(
                    "target.daemon_inspect",
                    "target",
                    CheckStatus::Error,
                    "dotm.socket 探测失败，已尝试本地只读检查，请核对 daemon 版本",
                    3,
                ));
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Binding {
    pub bound_host: Option<String>,
    pub configured_host: Option<String>,
    pub conflict: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StatusReport {
    pub status: String,
    pub exit_code: u8,
    pub dotm_version: String,
    pub logical_host: Option<String>,
    pub binding: Binding,
    pub state: DatabaseState,
    pub last_success: Option<SuccessfulRun>,
    pub latest_run: Option<ApplyRun>,
    pub managed: ManagedCounts,
    pub pending: PendingCounts,
    pub history: Vec<ApplyRun>,
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub latest_failures: Vec<Failure>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DoctorReport {
    pub exit_code: u8,
    pub dotm_version: String,
    pub logical_host: Option<String>,
    pub checks: Vec<Check>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
    Skip,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub category: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hint: Option<String>,
    pub exit_code: u8,
}

impl Check {
    pub fn new(
        id: &str,
        category: &str,
        status: CheckStatus,
        summary: impl Into<String>,
        exit_code: u8,
    ) -> Self {
        Self {
            id: id.to_owned(),
            category: category.to_owned(),
            status,
            summary: summary.into(),
            detail: None,
            hint: None,
            exit_code,
        }
    }

    fn hint(mut self, hint: &str) -> Self {
        self.hint = Some(hint.to_owned());
        self
    }

    fn detail(mut self, detail: &str) -> Self {
        self.detail = Some(detail.to_owned());
        self
    }
}

pub fn run_local(request: &InspectRequest) -> io::Result<InspectResponse> {
    request.validate()?;
    let paths = StatePaths::default();
    let inspect = || {
        run_target(
            request,
            &paths,
            Path::new(ConfigPaths::MACHINE),
            geteuid(),
            false,
            secrets::load_target_identity,
        )
    };
    match Client::connect() {
        Ok(Some(client)) => match client.inspect(request) {
            Ok(response) => Ok(response),
            Err(_) => {
                let mut response = inspect()?;
                response.socket_error();
                Ok(response)
            }
        },
        Ok(None) => inspect(),
        Err(_) => {
            let mut response = inspect()?;
            response.socket_error();
            Ok(response)
        }
    }
}

pub fn serve(mode: InspectMode) -> io::Result<u8> {
    let input = io::stdin().lock();
    let mut line = Vec::new();
    input
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_until(b'\n', &mut line)?;
    if line.len() > MAX_REQUEST_BYTES || !line.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "目标探测需要一行长度不超过 64 KiB 的 JSON",
        ));
    }
    let request: InspectRequest = serde_json::from_slice(&line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "目标探测请求不是有效的 JSON"))?;
    if request.mode != mode {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目标探测请求的模式不一致",
        ));
    }
    let response = run_local(&request)?;
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &response).map_err(io::Error::other)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(response.wire_exit_code())
}

pub(crate) fn run_target(
    request: &InspectRequest,
    paths: &StatePaths,
    machine_path: &Path,
    caller_uid: Uid,
    daemon: bool,
    load_identity: impl FnOnce() -> io::Result<Identity>,
) -> io::Result<InspectResponse> {
    request.validate()?;
    let doctor = request.mode == InspectMode::Doctor;
    let (snapshot, machine) =
        paths.inspect_snapshot(request.history_limit, request.verbose, doctor, || {
            config::load_machine(machine_path)
        });
    let binding = Binding {
        conflict: machine
            .as_ref()
            .ok()
            .and_then(|machine| machine.host.as_ref())
            .zip(snapshot.bound_host.as_ref())
            .is_some_and(|(configured, bound)| configured != bound),
        configured_host: machine
            .as_ref()
            .ok()
            .and_then(|machine| machine.host.clone()),
        bound_host: snapshot.bound_host.clone(),
    };
    let logical_host = binding
        .configured_host
        .clone()
        .or_else(|| binding.bound_host.clone())
        .or_else(|| {
            nix::unistd::gethostname()
                .ok()
                .and_then(|name| name.into_string().ok())
                .filter(|name| crate::build::valid_host_name(name))
        });
    if doctor {
        let mut checks = target_checks(paths, caller_uid, daemon, &machine, &snapshot, &binding);
        checks.push(check_identity(
            request.expected_recipient.as_deref(),
            request.identity_required,
            load_identity,
        ));
        checks.extend(check_packages(machine.as_ref().ok()));
        let exit_code = checks
            .iter()
            .map(|check| check.exit_code)
            .max()
            .unwrap_or(0);
        Ok(InspectResponse::Doctor(DoctorReport {
            exit_code,
            dotm_version: VERSION.to_owned(),
            logical_host,
            checks,
        }))
    } else {
        let mut errors = Vec::new();
        let mut exit_code = 0;
        if let Err(error) = &machine {
            let (message, code) = config_error(error);
            errors.push(message.to_owned());
            exit_code = code;
        }
        for finding in &snapshot.findings {
            errors.push(match finding.hint() {
                Some(hint) => format!("{}，{hint}", finding.summary()),
                None => finding.summary().to_owned(),
            });
            exit_code = exit_code.max(finding.code());
        }
        if binding.conflict {
            errors.push("系统配置主机名与部署绑定冲突".to_owned());
            exit_code = 4;
        }
        Ok(InspectResponse::Status(Box::new(StatusReport {
            status: report_status(exit_code).to_owned(),
            exit_code,
            dotm_version: VERSION.to_owned(),
            logical_host,
            binding,
            state: snapshot.state,
            last_success: snapshot.last_success,
            latest_run: snapshot.latest_run,
            managed: snapshot.managed,
            pending: snapshot.pending,
            history: snapshot.history,
            errors,
            latest_failures: snapshot.latest_failures,
        })))
    }
}

fn report_status(exit_code: u8) -> &'static str {
    match exit_code {
        0 => "ok",
        3 => "incomplete",
        _ => "error",
    }
}

fn config_error(error: &config::Error) -> (&'static str, u8) {
    match error {
        config::Error::Io(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            ("无法读取系统设置，权限不足", 3)
        }
        config::Error::Invalid(_) => ("系统 config.toml 的设置或语法无效", 2),
        _ => ("无法读取系统设置", 1),
    }
}

fn target(id: &str, status: CheckStatus, summary: &str, code: u8) -> Check {
    Check::new(id, "target", status, summary, code)
}

fn packages(id: &str, status: CheckStatus, summary: &str, code: u8) -> Check {
    Check::new(id, "packages", status, summary, code)
}

fn target_checks(
    paths: &StatePaths,
    caller: Uid,
    daemon: bool,
    machine: &Result<MachineSettings, config::Error>,
    snapshot: &Snapshot,
    binding: &Binding,
) -> Vec<Check> {
    let group = Group::from_name("dotm");
    let mut checks = vec![
        check_membership(caller, daemon, &group),
        check_state_permissions(paths, group.as_ref().ok().and_then(Option::as_ref)),
    ];
    match machine {
        Ok(_) => checks.push(target(
            "target.config_toml",
            CheckStatus::Ok,
            "系统设置可读取",
            0,
        )),
        Err(error) => {
            let (summary, code) = config_error(error);
            checks.push(target(
                "target.config_toml",
                CheckStatus::Error,
                summary,
                code,
            ));
        }
    }
    let (migration, integrity): (Vec<_>, Vec<_>) = snapshot.findings.iter().partition(|finding| {
        matches!(
            finding,
            StateFinding::Migration
                | StateFinding::MigrationConflict
                | StateFinding::MigrationUnreadable
        )
    });
    if migration.is_empty() {
        checks.push(target(
            "target.state_migration",
            CheckStatus::Ok,
            "未发现待迁移的旧状态",
            0,
        ));
    } else {
        checks.extend(
            migration
                .into_iter()
                .map(|finding| finding_check("target.state_migration", finding)),
        );
    }
    if !integrity.is_empty() {
        let finding = integrity
            .iter()
            .copied()
            .max_by_key(|finding| finding.code())
            .expect("not empty");
        let mut check = finding_check("target.sqlite_integrity", finding);
        if integrity.len() > 1 {
            check.detail = Some(
                integrity
                    .iter()
                    .map(|finding| finding.summary())
                    .collect::<Vec<_>>()
                    .join("；"),
            );
        }
        checks.push(check);
    } else if snapshot.state.initialized == Some(true) {
        checks.push(target(
            "target.sqlite_integrity",
            CheckStatus::Ok,
            "状态数据库完整性检查通过",
            0,
        ));
    } else {
        checks.push(target(
            "target.sqlite_integrity",
            CheckStatus::Skip,
            "暂无可检查的状态数据库",
            0,
        ));
    }
    checks.push(if binding.conflict {
        target(
            "target.host_binding",
            CheckStatus::Error,
            "系统配置主机名与部署绑定冲突",
            4,
        )
    } else if machine.is_err() || snapshot.state.initialized.is_none() {
        target(
            "target.host_binding",
            CheckStatus::Skip,
            "无法核对主机绑定",
            0,
        )
    } else {
        target(
            "target.host_binding",
            CheckStatus::Ok,
            "主机绑定检查通过",
            0,
        )
    });
    checks.push(check_socket(
        group.as_ref().ok().and_then(Option::as_ref),
        daemon,
    ));
    checks
}

fn finding_check(id: &str, finding: &StateFinding) -> Check {
    let code = finding.code();
    let status = if code == 3 {
        CheckStatus::Skip
    } else {
        CheckStatus::Error
    };
    let mut check = target(id, status, finding.summary(), code);
    check.hint = finding.hint().map(str::to_owned);
    check
}

fn check_membership(
    caller: Uid,
    daemon: bool,
    group: &Result<Option<Group>, nix::errno::Errno>,
) -> Check {
    let id = "target.group_membership";
    let group = match group {
        Ok(Some(group)) => group,
        Ok(None) => {
            return target(id, CheckStatus::Error, "系统缺少 dotm 组", 4)
                .hint("运行 sudo systemd-sysusers 创建安装所需的系统组");
        }
        Err(_) => return target(id, CheckStatus::Error, "无法读取 dotm 组", 1),
    };
    if caller.is_root() || daemon || getegid() == group.gid {
        return target(id, CheckStatus::Ok, "执行账号符合 dotm 特权服务条件", 0);
    }
    match getgroups() {
        Ok(groups) if groups.contains(&group.gid) => {
            target(id, CheckStatus::Ok, "执行账号属于 dotm 组", 0)
        }
        Ok(_) => target(id, CheckStatus::Warn, "执行账号不属于 dotm 组", 0)
            .hint("运行 sudo usermod -aG dotm <user> 后重新登录"),
        Err(_) => target(id, CheckStatus::Error, "无法读取执行账号的附加组", 1),
    }
}

fn check_state_permissions(paths: &StatePaths, group: Option<&Group>) -> Check {
    let id = "target.state_permissions";
    let state = paths.database.parent().expect("state database directory");
    let run = paths.apply_lock.parent().expect("apply lock directory");
    let paths = [
        (Path::new("/var/lib/dotm"), true, Some(0), 0o755),
        (state, true, group.map(|group| group.gid.as_raw()), 0o2775),
        (
            Path::new(crate::state::originals::SYSTEM_ORIGINALS),
            true,
            group.map(|group| group.gid.as_raw()),
            0o1770,
        ),
        (
            &paths.database,
            false,
            group.map(|group| group.gid.as_raw()),
            0o664,
        ),
        (run, true, group.map(|group| group.gid.as_raw()), 0o2775),
        (
            &paths.apply_lock,
            false,
            group.map(|group| group.gid.as_raw()),
            0o660,
        ),
    ];
    let mut missing = false;
    for (path, directory, gid, mode) in paths {
        match fs::symlink_metadata(path) {
            Ok(metadata)
                if (if directory {
                    metadata.is_dir()
                } else {
                    metadata.is_file() && metadata.nlink() == 1
                }) && metadata.uid() == 0
                    && gid.is_none_or(|gid| metadata.gid() == gid)
                    && metadata.mode() & 0o7777 == mode => {}
            Ok(_) => {
                return target(
                    id,
                    CheckStatus::Error,
                    "状态文件或目录的属主、组、模式不符合安装约定",
                    4,
                )
                .detail(&path.display().to_string())
                .hint("运行 sudo systemd-tmpfiles --create 或 sudo dotm __initialize-state");
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing = true,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return target(id, CheckStatus::Error, "无权核对状态文件或目录", 3)
                    .hint(crate::daemon::SOCKET_ACCESS_HINT);
            }
            Err(_) => return target(id, CheckStatus::Error, "无法核对状态文件或目录", 1),
        }
    }
    if missing {
        target(id, CheckStatus::Skip, "部分状态文件或目录尚未创建", 0)
    } else {
        target(id, CheckStatus::Ok, "状态文件与目录权限符合安装约定", 0)
    }
}

fn check_socket(group: Option<&Group>, daemon: bool) -> Check {
    let id = "target.daemon_socket";
    let path = Path::new(DEFAULT_SOCKET_PATH);
    let unavailable = || {
        target(id, CheckStatus::Warn, "dotm.socket 未启用或无法连接", 0)
            .hint("运行 sudo systemctl enable --now dotm.socket")
    };
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.file_type().is_socket()
                && metadata.uid() == 0
                && group.is_some_and(|group| group.gid.as_raw() == metadata.gid())
                && metadata.mode() & 0o7777 == 0o660 =>
        {
            if daemon {
                return target(id, CheckStatus::Ok, "已通过 daemon 探测协议验证 socket", 0);
            }
            match Client::connect_to(path, Some(0)) {
                Ok(Some(client)) => {
                    let request = InspectRequest {
                        mode: InspectMode::Status,
                        history_limit: 0,
                        verbose: false,
                        expected_recipient: None,
                        identity_required: false,
                    };
                    if client.inspect(&request).is_ok() {
                        target(id, CheckStatus::Ok, "dotm.socket 探测握手成功", 0)
                    } else {
                        target(id, CheckStatus::Error, "dotm.socket 探测握手失败", 1)
                    }
                }
                Ok(None) if !geteuid().is_root() => {
                    target(id, CheckStatus::Warn, "执行账号无法连接 dotm.socket", 0)
                        .hint(crate::daemon::SOCKET_ACCESS_HINT)
                }
                Ok(None) => unavailable(),
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    target(id, CheckStatus::Error, "dotm.socket 对端不属于 root", 4)
                }
                Err(_) => target(id, CheckStatus::Error, "dotm.socket 探活失败", 1),
            }
        }
        Ok(_) => target(
            id,
            CheckStatus::Error,
            "dotm.socket 的类型、属主、组或权限异常",
            4,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => unavailable(),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            target(id, CheckStatus::Error, "无权检查 dotm.socket", 3)
                .hint(crate::daemon::SOCKET_ACCESS_HINT)
        }
        Err(_) => target(id, CheckStatus::Error, "无法检查 dotm.socket", 1),
    }
}

fn check_identity(
    expected: Option<&str>,
    required: bool,
    load_identity: impl FnOnce() -> io::Result<Identity>,
) -> Check {
    let check = |status, message, code| {
        Check::new("secrets.identity_match", "secrets", status, message, code)
    };
    match load_identity() {
        Ok(identity) if expected.is_some_and(|expected| identity.recipient != expected) => {
            check(CheckStatus::Error, "目标端密钥与工作区公钥不匹配", 4)
                .hint("重新导入或部署与工作区公钥匹配的目标端密钥")
        }
        Ok(_) if expected.is_some() => check(CheckStatus::Ok, "目标端密钥与工作区公钥匹配", 0),
        Ok(_) => check(CheckStatus::Ok, "目标端密钥格式与权限正确", 0),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !required => {
            check(CheckStatus::Skip, "目标端未安装密钥", 0)
        }
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            check(CheckStatus::Skip, "权限不足，无法核对目标端密钥", 3)
                .hint(crate::daemon::SOCKET_ACCESS_HINT)
        }
        Err(_) => check(CheckStatus::Error, "目标端密钥缺失或格式、权限异常", 4)
            .hint("重新导入或部署目标端密钥并核对属主和 0600 权限"),
    }
}

fn check_packages(machine: Option<&MachineSettings>) -> Vec<Check> {
    let mut checks = vec![if executable("pacman") {
        packages("packages.pacman", CheckStatus::Ok, "pacman 可用", 0)
    } else {
        packages("packages.pacman", CheckStatus::Error, "未找到 pacman", 1)
    }];
    if Path::new("/var/lib/pacman/db.lck")
        .try_exists()
        .unwrap_or(false)
    {
        checks.push(packages(
            "packages.pacman_lock",
            CheckStatus::Warn,
            "检测到 pacman 数据库锁，请确认是否有软件包事务",
            0,
        ));
    }
    match fs::read_dir("/var/lib/pacman/sync").and_then(|mut entries| entries.next().transpose()) {
        Ok(None) => checks.push(
            packages(
                "packages.pacman_sync",
                CheckStatus::Warn,
                "pacman 同步库目录为空",
                0,
            )
            .hint("在合适的维护窗口运行 sudo pacman -Syu"),
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            checks.push(
                packages(
                    "packages.pacman_sync",
                    CheckStatus::Warn,
                    "pacman 尚无同步数据库",
                    0,
                )
                .hint("在合适的维护窗口运行 sudo pacman -Syu"),
            );
        }
        Err(_) => checks.push(packages(
            "packages.pacman_sync",
            CheckStatus::Warn,
            "无法读取 pacman 同步库目录",
            0,
        )),
        Ok(Some(_)) => {}
    }
    checks.push(if executable("paru") {
        packages("packages.paru", CheckStatus::Ok, "paru 可用", 0)
    } else {
        packages(
            "packages.paru",
            CheckStatus::Warn,
            "未找到 paru，仅使用 AUR 软件包时需要",
            0,
        )
    });
    checks.push(
        match machine.and_then(|settings| settings.aur_user.as_ref()) {
            Some(name) => match User::from_name(name) {
                Ok(Some(user)) if !user.uid.is_root() && user.dir.is_absolute() => packages(
                    "packages.aur_user",
                    CheckStatus::Ok,
                    "预设 AUR 构建账号可用",
                    0,
                ),
                Ok(_) => packages(
                    "packages.aur_user",
                    CheckStatus::Error,
                    "预设 AUR 构建账号不存在或不可用",
                    4,
                ),
                Err(_) => packages(
                    "packages.aur_user",
                    CheckStatus::Error,
                    "无法查询预设 AUR 构建账号",
                    1,
                ),
            },
            None => packages(
                "packages.aur_user",
                CheckStatus::Skip,
                "暂无预设 AUR 构建账号",
                0,
            ),
        },
    );
    checks
}

fn executable(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| {
            directory.join(name).metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    })
}
