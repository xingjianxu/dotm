use std::env;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, killpg, sigaction};
use nix::sys::socket::{getsockopt, sockopt};
use nix::sys::stat::{SFlag, fstat};
use nix::unistd::{Group, Pid, Uid, User, geteuid, getgrouplist};
use sha2::{Digest, Sha256};
use tempfile::Builder;
use zeroize::Zeroizing;

use crate::config::{self, ConfigPaths};
use crate::secrets::{self, Identity};
use crate::state::StatePaths;
use crate::target::inspect::{self, InspectRequest};

use super::import;
use super::protocol::{
    BuildImageRequest, Envelope, ErrorKindWire, ErrorPayload, FrameTag, ImageReadyPayload,
    MAX_REQUEST_BYTES, PROTOCOL_VERSION, Request, STREAM_CHUNK_BYTES, TargetRequest, read_frame,
    read_frame_zeroizing, send_fd, write_error, write_exit, write_frame, write_image_ready,
};

const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_SLICE: Duration = Duration::from_millis(200);
const BUILD_IMAGE_TERMINATE_GRACE: Duration = Duration::from_secs(30);
const BUILD_IMAGE_ENV_PASSTHROUGH: &[&str] = &[
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "DOTM_ARCH_WORK_DIR",
    "DOTM_ARCH_AUR_CACHE",
];
const SD_LISTEN_FDS_START: i32 = 3;
const DOTM_GROUP: &str = "dotm";

static SIGNAL_SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_signal: std::ffi::c_int) {
    SIGNAL_SHUTDOWN.store(true, Ordering::SeqCst);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthPolicy {
    /// Require root daemon and peer membership in root or the `dotm` system group.
    Production,
    /// Allow peers with the given UID (for non-root integration tests).
    SameUid(u32),
    /// Reject every peer (for negative authorization tests).
    DenyAll,
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub auth: AuthPolicy,
    pub idle_timeout: Option<Duration>,
    pub executable: Option<PathBuf>,
    pub identity_path: Option<PathBuf>,
    pub machine_config: Option<PathBuf>,
    pub state_paths: Option<StatePaths>,
    pub build_image_stage_root: Option<PathBuf>,
    pub inherit_env: bool,
}

impl ServerConfig {
    pub fn production() -> Self {
        Self {
            auth: AuthPolicy::Production,
            idle_timeout: Some(DEFAULT_IDLE_TIMEOUT),
            executable: None,
            identity_path: None,
            machine_config: None,
            state_paths: None,
            build_image_stage_root: None,
            inherit_env: false,
        }
    }
}

pub struct Server {
    config: Arc<ServerConfig>,
    shutdown: Arc<AtomicBool>,
}

impl Server {
    pub fn new(config: ServerConfig) -> Self {
        Self {
            config: Arc::new(config),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn shutdown_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown)
    }

    pub fn serve(&self, listener: UnixListener) -> io::Result<()> {
        if self.config.auth == AuthPolicy::Production && !geteuid().is_root() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "dotm daemon requires root privileges",
            ));
        }
        listener.set_nonblocking(true)?;

        let active = Arc::new(AtomicUsize::new(0));
        let last_activity = Arc::new(Mutex::new(Instant::now()));
        let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();

        loop {
            workers.retain(|handle| !handle.is_finished());
            if self.is_shutting_down() {
                break;
            }
            if let Some(timeout) = self.config.idle_timeout
                && active.load(Ordering::Acquire) == 0
                && last_activity.lock().expect("idle tracker").elapsed() >= timeout
            {
                break;
            }

            let mut poll_fds = [PollFd::new(listener.as_fd(), PollFlags::POLLIN)];
            let slice_ms = POLL_SLICE.as_millis() as u16;
            match poll(&mut poll_fds, PollTimeout::from(slice_ms)) {
                Ok(0) => continue,
                Ok(_) => {}
                Err(nix::errno::Errno::EINTR) => continue,
                Err(error) => return Err(error.into()),
            }

            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        let guard =
                            ActiveGuard::enter(Arc::clone(&active), Arc::clone(&last_activity));
                        let config = Arc::clone(&self.config);
                        workers.push(thread::spawn(move || {
                            let _guard = guard;
                            let _ = handle_connection(stream, &config);
                        }));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
        }

        for worker in workers {
            let _ = worker.join();
        }
        Ok(())
    }

    fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::Acquire) || SIGNAL_SHUTDOWN.load(Ordering::Acquire)
    }
}

struct ActiveGuard {
    active: Arc<AtomicUsize>,
    last_activity: Arc<Mutex<Instant>>,
}

impl ActiveGuard {
    fn enter(active: Arc<AtomicUsize>, last_activity: Arc<Mutex<Instant>>) -> Self {
        active.fetch_add(1, Ordering::AcqRel);
        *last_activity.lock().expect("idle tracker") = Instant::now();
        Self {
            active,
            last_activity,
        }
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Ok(mut last) = self.last_activity.lock() {
            *last = Instant::now();
        }
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn serve_production() -> io::Result<()> {
    if !geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dotm __daemon requires root privileges",
        ));
    }
    install_signal_handlers()?;
    let listener = activated_listener()?.ok_or_else(|| {
        io::Error::other(
            "dotm __daemon expects a systemd-activated socket (start dotm.socket instead)",
        )
    })?;
    Server::new(ServerConfig::production()).serve(listener)
}

fn install_signal_handlers() -> io::Result<()> {
    SIGNAL_SHUTDOWN.store(false, Ordering::SeqCst);
    let action = SigAction::new(
        SigHandler::Handler(handle_shutdown_signal),
        SaFlags::empty(),
        SigSet::empty(),
    );
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        // SAFETY: `handle_shutdown_signal` only performs an async-signal-safe atomic store.
        unsafe { sigaction(signal, &action) }.map_err(io::Error::from)?;
    }
    Ok(())
}

pub fn activated_listener() -> io::Result<Option<UnixListener>> {
    let Some(listen_fds) = env::var_os("LISTEN_FDS") else {
        return Ok(None);
    };
    let Some(listen_pid) = env::var_os("LISTEN_PID") else {
        return Ok(None);
    };
    let pid: u32 = listen_pid
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid LISTEN_PID"))?;
    if pid != std::process::id() {
        return Ok(None);
    }
    let count: i32 = listen_fds
        .to_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid LISTEN_FDS"))?;
    if count != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("expected exactly 1 systemd socket fd, got {count}"),
        ));
    }

    // SAFETY: systemd passes listening socket descriptors starting at fd 3 when LISTEN_PID matches.
    let borrowed = unsafe { BorrowedFd::borrow_raw(SD_LISTEN_FDS_START) };
    let stat = fstat(borrowed).map_err(io::Error::from)?;
    if !SFlag::from_bits_truncate(stat.st_mode).contains(SFlag::S_IFSOCK) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "systemd passed descriptor is not a socket",
        ));
    }
    fcntl(borrowed, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(io::Error::from)?;
    // SAFETY: validated above as an open socket fd inherited for this PID.
    let owned = unsafe { OwnedFd::from_raw_fd(SD_LISTEN_FDS_START) };
    Ok(Some(UnixListener::from(owned)))
}

fn authorize(stream: &UnixStream, policy: &AuthPolicy) -> io::Result<Uid> {
    let credentials = getsockopt(stream, sockopt::PeerCredentials).map_err(io::Error::from)?;
    let uid = credentials.uid();
    let gid = credentials.gid();
    match policy {
        AuthPolicy::DenyAll => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dotm daemon denied peer connection",
        )),
        AuthPolicy::SameUid(expected) => {
            if uid == *expected {
                Ok(Uid::from_raw(uid))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "dotm daemon peer UID mismatch",
                ))
            }
        }
        AuthPolicy::Production => {
            if uid == 0 || is_in_dotm_group(uid, gid) {
                Ok(Uid::from_raw(uid))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "dotm daemon requires root or membership in the dotm group",
                ))
            }
        }
    }
}

fn is_in_dotm_group(uid: u32, gid: u32) -> bool {
    let Ok(Some(group)) = Group::from_name(DOTM_GROUP) else {
        return false;
    };
    if gid == group.gid.as_raw() {
        return true;
    }
    let Ok(Some(user)) = User::from_uid(Uid::from_raw(uid)) else {
        return false;
    };
    if group.mem.iter().any(|member| member == &user.name) {
        return true;
    }
    let Ok(name) = CString::new(user.name.as_str()) else {
        return false;
    };
    getgrouplist(&name, user.gid).is_ok_and(|groups| groups.contains(&group.gid))
}

fn handle_connection(mut stream: UnixStream, config: &ServerConfig) -> io::Result<()> {
    let uid = match authorize(&stream, &config.auth) {
        Ok(uid) => uid,
        Err(error) => {
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };

    let Some((tag, payload)) = read_frame_zeroizing(&mut stream, MAX_REQUEST_BYTES)? else {
        return Ok(());
    };
    if tag != FrameTag::Request {
        let _ = write_error(
            &mut stream,
            &ErrorPayload {
                kind: ErrorKindWire::InvalidData,
                message: "expected daemon request frame".to_owned(),
                exit_code: None,
            },
        );
        return Ok(());
    }
    let envelope: Envelope = match serde_json::from_slice(&payload) {
        Ok(envelope) => envelope,
        Err(error) => {
            let _ = write_error(
                &mut stream,
                &ErrorPayload {
                    kind: ErrorKindWire::InvalidData,
                    message: format!("invalid daemon request: {error}"),
                    exit_code: None,
                },
            );
            return Ok(());
        }
    };
    if envelope.version != PROTOCOL_VERSION {
        let _ = write_error(
            &mut stream,
            &ErrorPayload {
                kind: ErrorKindWire::InvalidData,
                message: format!("unsupported daemon protocol version {}", envelope.version),
                exit_code: None,
            },
        );
        return Ok(());
    }

    match &envelope.request {
        Request::Target(target) => handle_target(stream, config, target.clone()),
        Request::Inspect(request) => handle_inspect(stream, config, uid, request),
        Request::SyncRead { host_probe } => handle_sync_read(stream, config, *host_probe),
        Request::Decrypt { expected_recipient } => {
            handle_decrypt(stream, config, expected_recipient.as_deref())
        }
        Request::CheckIdentity { expected_recipient } => {
            handle_check_identity(stream, config, expected_recipient)
        }
        Request::SealIdentity {
            expected_recipient,
            passphrase,
        } => {
            let secret = SecretString::from(passphrase.as_str());
            handle_seal_identity(stream, config, expected_recipient, secret)
        }
        Request::ConfigUpdate { key, value } => {
            handle_config_update(stream, config, key, value.as_deref())
        }
        Request::BuildImage(request) => handle_build_image(stream, config, request),
        Request::DiskProvision => handle_disk_provision(stream, config),
        Request::ImportRead => handle_import_read(stream, config, uid),
        Request::InitWorkspace => handle_init_workspace(stream),
        Request::InstallIdentity { expected_recipient } => {
            handle_install_identity(stream, expected_recipient.as_deref())
        }
    }
}

fn handle_inspect(
    mut stream: UnixStream,
    config: &ServerConfig,
    peer: Uid,
    request: &InspectRequest,
) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let paths = config.state_paths.clone().unwrap_or_default();
    let machine = config
        .machine_config
        .as_deref()
        .unwrap_or(Path::new(ConfigPaths::MACHINE));
    let response = inspect::run_target(request, &paths, machine, peer, true, || {
        load_identity(config)
    });
    match response {
        Ok(report) => {
            let mut bytes = serde_json::to_vec(&report).map_err(io::Error::other)?;
            bytes.push(b'\n');
            for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
                write_frame(&mut stream, FrameTag::StdoutData, chunk)?;
            }
            write_exit(&mut stream, report.wire_exit_code())
        }
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_init_workspace(mut stream: UnixStream) -> io::Result<()> {
    let reader = FrameStdinReader::new(&mut stream);
    match super::init::install_system_workspace_from_tar(reader) {
        Ok(()) => write_exit(&mut stream, 0),
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_install_identity(
    mut stream: UnixStream,
    expected_recipient: Option<&str>,
) -> io::Result<()> {
    let mut reader = FrameStdinReader::new(&mut stream);
    let mut raw_key = Zeroizing::new(Vec::new());
    reader.read_to_end(&mut raw_key)?;
    if !reader.received_eof {
        return send_error(
            &mut stream,
            ErrorKindWire::InvalidData,
            "私钥传输缺少结束帧".into(),
        );
    }
    match super::init::install_system_identity(&raw_key, expected_recipient) {
        Ok(recipient) => {
            write_frame(&mut stream, FrameTag::StdoutData, recipient.as_bytes())?;
            write_exit(&mut stream, 0)
        }
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_import_read(mut stream: UnixStream, config: &ServerConfig, uid: Uid) -> io::Result<()> {
    let mut reader = FrameStdinReader::new(&mut stream);
    let source = match serde_json::from_reader(BufReader::new(&mut reader)) {
        Ok(source) if reader.received_eof => source,
        Ok(_) => {
            return send_error(
                &mut stream,
                ErrorKindWire::InvalidData,
                "导入请求缺少结束帧".into(),
            );
        }
        Err(error) => {
            return send_error(
                &mut stream,
                ErrorKindWire::InvalidData,
                format!("无效的导入请求: {error}"),
            );
        }
    };
    let identity = config
        .identity_path
        .as_deref()
        .unwrap_or_else(|| Path::new(secrets::SYSTEM_IDENTITY));
    let mut writer = FrameStdoutWriter::new(&mut stream);
    match import::execute(&source, uid, Some(identity), &mut writer).and_then(|()| writer.flush()) {
        Ok(()) => write_exit(&mut stream, 0),
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_disk_provision(mut stream: UnixStream, config: &ServerConfig) -> io::Result<()> {
    let executable = match &config.executable {
        Some(path) => path.clone(),
        None => env::current_exe()?,
    };
    // A peer that stops reading after confirmation cannot block disk writes.
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let input = OwnedFd::from(stream.try_clone()?);
    let output = OwnedFd::from(stream.try_clone()?);
    let mut command = Command::new(executable);
    command
        .arg("__disk-provision")
        .current_dir("/")
        .process_group(0)
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output))
        .stderr(Stdio::inherit());
    if !config.inherit_env {
        command
            .env_clear()
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/bin");
    }
    match command.spawn() {
        Ok(mut child) => {
            // The worker owns the authenticated session until completion, even
            // if the client exits after giving its confirmation.
            drop(stream);
            drop(command);
            child.wait()?;
            Ok(())
        }
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_build_image(
    mut stream: UnixStream,
    config: &ServerConfig,
    request: &BuildImageRequest,
) -> io::Result<()> {
    let request_bytes = match serde_json::to_vec(request) {
        Ok(bytes) => bytes,
        Err(error) => {
            return send_error(
                &mut stream,
                ErrorKindWire::InvalidInput,
                format!("invalid build-image request: {error}"),
            );
        }
    };
    if request_bytes.len() > MAX_REQUEST_BYTES {
        return send_error(
            &mut stream,
            ErrorKindWire::InvalidInput,
            "build-image request exceeds size limit".to_owned(),
        );
    }
    let request_len: u32 = request_bytes
        .len()
        .try_into()
        .expect("checked request size");

    let stage_root = resolve_build_image_stage_root(config);
    let stage = match Builder::new()
        .prefix(".dotm-image-stage-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&stage_root)
    {
        Ok(stage) => stage,
        Err(error) => {
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };
    let output_path = stage.path().join("image.raw");

    let executable = match &config.executable {
        Some(path) => path.clone(),
        None => env::current_exe()?,
    };
    let mut command = Command::new(&executable);
    if !config.inherit_env {
        command
            .env_clear()
            .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/bin")
            .env("HOME", "/root")
            .env("USER", "root");
        for key in BUILD_IMAGE_ENV_PASSTHROUGH {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
    }
    command
        .arg("__build-image")
        .arg("--output")
        .arg(&output_path)
        .current_dir("/")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };
    let child_pid = child.id();

    let mut child_stdin = child.stdin.take().expect("piped stdin");
    let child_stdout = child.stdout.take().expect("piped stdout");
    let mut child_stderr = child.stderr.take().expect("piped stderr");

    let mut reader = stream.try_clone()?;
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    let aborted = Arc::new(AtomicBool::new(false));
    let child_done = Arc::new(AtomicBool::new(false));

    let (status, stdout_bytes, was_aborted) = thread::scope(|scope| {
        let stdin_aborted = Arc::clone(&aborted);
        let stdin_done = Arc::clone(&child_done);
        let stdin_pump = scope.spawn(move || {
            let write_prefix = child_stdin
                .write_all(&request_len.to_be_bytes())
                .and_then(|()| child_stdin.write_all(&request_bytes))
                .and_then(|()| child_stdin.flush());
            if write_prefix.is_err() {
                drop(child_stdin);
                return;
            }
            loop {
                match read_frame_zeroizing(&mut reader, super::protocol::MAX_FRAME_BYTES) {
                    Ok(Some((FrameTag::StdinData, bytes))) => {
                        if child_stdin.write_all(&bytes).is_err() {
                            drop(child_stdin);
                            return;
                        }
                        let _ = child_stdin.flush();
                    }
                    Ok(Some((FrameTag::StdinEof, _))) => {
                        drop(child_stdin);
                        break;
                    }
                    Ok(None) | Err(_) | Ok(Some(_)) => {
                        stdin_aborted.store(true, Ordering::Release);
                        drop(child_stdin);
                        return;
                    }
                }
            }
            let disconnect_flags = PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL;
            while !stdin_done.load(Ordering::Acquire) {
                let mut poll_fds = [PollFd::new(reader.as_fd(), disconnect_flags)];
                match poll(&mut poll_fds, PollTimeout::from(100u16)) {
                    Ok(0) => continue,
                    Ok(_) => {
                        if let Some(revents) = poll_fds[0].revents()
                            && revents.intersects(disconnect_flags)
                        {
                            stdin_aborted.store(true, Ordering::Release);
                            break;
                        }
                    }
                    Err(nix::errno::Errno::EINTR) => continue,
                    Err(_) => {
                        stdin_aborted.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        });

        let stdout_pump = scope.spawn(move || -> Result<Vec<u8>, io::Error> {
            let mut buffer = Vec::new();
            let mut limited = child_stdout.take((super::protocol::MAX_FRAME_BYTES as u64) + 1);
            limited.read_to_end(&mut buffer)?;
            if buffer.len() > super::protocol::MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "build-image summary output exceeds size limit",
                ));
            }
            Ok(buffer)
        });

        let stderr_writer = Arc::clone(&writer);
        let stderr_aborted = Arc::clone(&aborted);
        let stderr_pump = scope.spawn(move || {
            let mut buffer = [0u8; STREAM_CHUNK_BYTES];
            loop {
                match child_stderr.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        let mut locked = stderr_writer.lock().expect("socket writer");
                        if write_frame(&mut *locked, FrameTag::StderrData, &buffer[..count])
                            .is_err()
                        {
                            stderr_aborted.store(true, Ordering::Release);
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        let mut terminated = false;
        let mut terminate_deadline: Option<Instant> = None;
        let mut killed = false;
        let pgid = Pid::from_raw(child_pid as i32);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {}
                Err(error) => {
                    let _ = killpg(pgid, Signal::SIGKILL);
                    break Err(error);
                }
            }
            if aborted.load(Ordering::Acquire) || SIGNAL_SHUTDOWN.load(Ordering::Acquire) {
                if !terminated {
                    let _ = killpg(pgid, Signal::SIGTERM);
                    terminated = true;
                    terminate_deadline = Some(Instant::now() + BUILD_IMAGE_TERMINATE_GRACE);
                } else if !killed
                    && terminate_deadline.is_some_and(|deadline| Instant::now() >= deadline)
                {
                    let _ = killpg(pgid, Signal::SIGKILL);
                    killed = true;
                }
            }
            thread::sleep(Duration::from_millis(50));
        };
        let was_aborted =
            aborted.load(Ordering::Acquire) || SIGNAL_SHUTDOWN.load(Ordering::Acquire);
        if was_aborted || status.is_err() {
            let _ = killpg(pgid, Signal::SIGKILL);
        }
        child_done.store(true, Ordering::Release);
        let stdout_result = stdout_pump.join().expect("build-image stdout pump");
        let _ = stderr_pump.join();
        let _ = stdin_pump.join();
        (status, stdout_result, was_aborted)
    });

    if was_aborted {
        drop(stage);
        let _ = stream.shutdown(Shutdown::Both);
        return Ok(());
    }

    let status = match status {
        Ok(status) => status,
        Err(error) => {
            drop(stage);
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };
    if !status.success() {
        drop(stage);
        let code = status
            .code()
            .filter(|code| (1..=4).contains(code))
            .unwrap_or(1) as u8;
        let mut locked = writer.lock().expect("socket writer");
        let _ = write_exit(&mut *locked, code);
        let _ = stream.shutdown(Shutdown::Both);
        return Ok(());
    }

    let stdout_bytes = match stdout_bytes {
        Ok(bytes) => bytes,
        Err(error) => {
            drop(stage);
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };
    let summary: serde_json::Value = match serde_json::from_slice(&stdout_bytes) {
        Ok(value) => value,
        Err(error) => {
            drop(stage);
            return send_error(
                &mut stream,
                ErrorKindWire::InvalidData,
                format!("build-image returned invalid summary JSON: {error}"),
            );
        }
    };

    let mut image_file = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
        .open(&output_path)
    {
        Ok(file) => file,
        Err(error) => {
            drop(stage);
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };
    let metadata = match image_file.metadata() {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => {
            drop(stage);
            return send_error(
                &mut stream,
                ErrorKindWire::InvalidData,
                "build-image output is not a regular file".to_owned(),
            );
        }
        Err(error) => {
            drop(stage);
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };
    let size_bytes = metadata.len();
    let mut digest = Sha256::new();
    if let Err(error) = io::copy(&mut image_file, &mut digest)
        .and_then(|_| image_file.seek(SeekFrom::Start(0)).map(|_| ()))
    {
        drop(stage);
        let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
        return Ok(());
    }
    let sha256 = format!("{:x}", digest.finalize());

    // Remove the stage directory immediately; the open read-only FD keeps the unlinked
    // inode alive until both daemon and client close it.
    let _ = fs::remove_dir_all(stage.path());
    drop(stage);

    let ready = ImageReadyPayload {
        summary,
        sha256,
        size_bytes,
    };
    {
        let mut locked = writer.lock().expect("socket writer");
        if write_image_ready(&mut *locked, &ready).is_ok()
            && locked.flush().is_ok()
            && send_fd(&locked, image_file.as_fd()).is_ok()
        {
            let _ = write_exit(&mut *locked, 0);
        }
    }
    drop(image_file);
    let _ = stream.shutdown(Shutdown::Both);
    Ok(())
}

fn resolve_build_image_stage_root(config: &ServerConfig) -> PathBuf {
    if let Some(root) = &config.build_image_stage_root {
        return root.clone();
    }
    if let Some(value) = env::var_os("DOTM_ARCH_WORK_DIR") {
        let candidate = PathBuf::from(value);
        if candidate.is_absolute() && candidate.is_dir() {
            return candidate;
        }
    }
    Path::new("/var/tmp").to_owned()
}

fn handle_target(
    mut stream: UnixStream,
    config: &ServerConfig,
    request: TargetRequest,
) -> io::Result<()> {
    let mut args = vec![
        "__target".to_owned(),
        "--mode".to_owned(),
        if request.apply { "apply" } else { "plan" }.to_owned(),
    ];
    if request.json {
        args.push("--json".to_owned());
    } else {
        if let Some(color) = request.color {
            if !matches!(color.as_str(), "auto" | "always" | "never") {
                return send_error(
                    &mut stream,
                    ErrorKindWire::InvalidInput,
                    format!("invalid color mode {color:?}"),
                );
            }
            args.push("--color".to_owned());
            args.push(color);
        }
        if request.verbose {
            args.push("--verbose".to_owned());
        }
        if let Some(width) = request.output_width {
            if width == 0 {
                return send_error(
                    &mut stream,
                    ErrorKindWire::InvalidInput,
                    "output width must be positive".to_owned(),
                );
            }
            args.push("--local-output-width".to_owned());
            args.push(width.to_string());
        }
        if let Some(icons) = request.icons {
            if !matches!(icons.as_str(), "unicode" | "emoji" | "ascii") {
                return send_error(
                    &mut stream,
                    ErrorKindWire::InvalidInput,
                    format!("invalid icon mode {icons:?}"),
                );
            }
            args.push("--icons".to_owned());
            args.push(icons);
        }
    }
    if request.host_probe {
        args.push("--local-host-probe".to_owned());
    }
    if request.withdrawal_preflight {
        args.push("--local-withdrawal-preflight".to_owned());
    }
    run_child(stream, config, &args)
}

fn handle_sync_read(stream: UnixStream, config: &ServerConfig, host_probe: bool) -> io::Result<()> {
    let mut args = vec!["__sync-read".to_owned()];
    if host_probe {
        args.push("--host-probe".to_owned());
    }
    run_child(stream, config, &args)
}

fn run_child(mut stream: UnixStream, config: &ServerConfig, args: &[String]) -> io::Result<()> {
    let executable = match &config.executable {
        Some(path) => path.clone(),
        None => env::current_exe()?,
    };
    let mut command = Command::new(&executable);
    if !config.inherit_env {
        command
            .env_clear()
            .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/bin")
            .env("HOME", "/root")
            .env("USER", "root");
        for key in ["LANG", "LC_ALL", "LC_CTYPE"] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
    }
    command
        .args(args)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = write_error(&mut stream, &ErrorPayload::from_io(&error));
            return Ok(());
        }
    };

    let mut child_stdin = child.stdin.take().expect("piped stdin");
    let mut child_stdout = child.stdout.take().expect("piped stdout");
    let mut child_stderr = child.stderr.take().expect("piped stderr");

    let mut reader = stream.try_clone()?;
    let writer = Arc::new(Mutex::new(stream.try_clone()?));

    thread::scope(|scope| {
        let stdin_pump = scope.spawn(move || {
            loop {
                match read_frame(&mut reader) {
                    Ok(Some((FrameTag::StdinData, bytes))) => {
                        if child_stdin.write_all(&bytes).is_err() {
                            break;
                        }
                        let _ = child_stdin.flush();
                    }
                    Ok(Some((FrameTag::StdinEof, _))) | Ok(None) | Err(_) => break,
                    Ok(Some(_)) => break,
                }
            }
            drop(child_stdin);
        });

        let stdout_writer = Arc::clone(&writer);
        let stdout_pump = scope.spawn(move || {
            let mut buffer = [0u8; STREAM_CHUNK_BYTES];
            loop {
                match child_stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        let mut locked = stdout_writer.lock().expect("socket writer");
                        if write_frame(&mut *locked, FrameTag::StdoutData, &buffer[..count])
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        let stderr_writer = Arc::clone(&writer);
        let stderr_pump = scope.spawn(move || {
            let mut buffer = [0u8; STREAM_CHUNK_BYTES];
            loop {
                match child_stderr.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        let mut locked = stderr_writer.lock().expect("socket writer");
                        if write_frame(&mut *locked, FrameTag::StderrData, &buffer[..count])
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        let _ = stdout_pump.join();
        let _ = stderr_pump.join();
        let status = child.wait();
        {
            let mut locked = writer.lock().expect("socket writer");
            match status {
                Ok(status) => {
                    let code = status
                        .code()
                        .filter(|code| (0..=4).contains(code))
                        .unwrap_or(1) as u8;
                    let _ = write_exit(&mut *locked, code);
                }
                Err(error) => {
                    let _ = write_error(&mut *locked, &ErrorPayload::from_io(&error));
                }
            }
        }
        // Wake the stdin pump if the child exited before the client closed stdin.
        let _ = stream.shutdown(Shutdown::Both);
        let _ = stdin_pump.join();
    });
    Ok(())
}

fn load_identity(config: &ServerConfig) -> io::Result<Identity> {
    match &config.identity_path {
        Some(path) => {
            let bytes = secrets::read_identity_file_bytes(path)?;
            secrets::read_identity(&bytes).map_err(|error| secrets::path_error(path, error))
        }
        None => secrets::load_target_identity(),
    }
}

fn load_raw_identity(config: &ServerConfig) -> io::Result<Zeroizing<Vec<u8>>> {
    match &config.identity_path {
        Some(path) => secrets::read_identity_file_bytes(path),
        None => secrets::load_system_identity_bytes(),
    }
}

fn verify_recipient(identity: &Identity, expected: &str) -> io::Result<()> {
    if identity.recipient == expected {
        Ok(())
    } else {
        Err(io::Error::other("private key does not match keys/dotm.pub"))
    }
}

fn handle_check_identity(
    mut stream: UnixStream,
    config: &ServerConfig,
    expected_recipient: &str,
) -> io::Result<()> {
    let result = (|| -> io::Result<()> {
        let identity = load_identity(config)?;
        verify_recipient(&identity, expected_recipient)
    })();
    match result {
        Ok(()) => write_exit(&mut stream, 0),
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_seal_identity(
    mut stream: UnixStream,
    config: &ServerConfig,
    expected_recipient: &str,
    passphrase: SecretString,
) -> io::Result<()> {
    let result = (|| -> io::Result<Vec<u8>> {
        use age::secrecy::ExposeSecret;
        if passphrase.expose_secret().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "passphrase must be nonempty",
            ));
        }
        let raw = load_raw_identity(config)?;
        let identity = secrets::read_identity(&raw)?;
        verify_recipient(&identity, expected_recipient)?;
        secrets::management::protect(&raw, passphrase)
    })();
    match result {
        Ok(ciphertext) => {
            for chunk in ciphertext.chunks(STREAM_CHUNK_BYTES) {
                write_frame(&mut stream, FrameTag::StdoutData, chunk)?;
            }
            write_exit(&mut stream, 0)
        }
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_decrypt(
    mut stream: UnixStream,
    config: &ServerConfig,
    expected_recipient: Option<&str>,
) -> io::Result<()> {
    let identity = match (|| -> io::Result<Identity> {
        let identity = load_identity(config)?;
        if let Some(expected) = expected_recipient {
            verify_recipient(&identity, expected)?;
        }
        Ok(identity)
    })() {
        Ok(identity) => identity,
        Err(error) => return write_error(&mut stream, &ErrorPayload::from_io(&error)),
    };

    let mut reader_stream = stream.try_clone()?;
    let mut frame_reader = FrameStdinReader::new(&mut reader_stream);
    let mut frame_writer = FrameStdoutWriter::new(&mut stream);
    match secrets::decrypt(&mut frame_reader, &identity, &mut frame_writer)
        .and_then(|()| frame_writer.flush())
    {
        Ok(()) => write_exit(&mut stream, 0),
        Err(error) => write_error(&mut stream, &ErrorPayload::from_io(&error)),
    }
}

fn handle_config_update(
    mut stream: UnixStream,
    config: &ServerConfig,
    key: &str,
    value: Option<&str>,
) -> io::Result<()> {
    let machine_path = config
        .machine_config
        .as_deref()
        .unwrap_or_else(|| std::path::Path::new(ConfigPaths::MACHINE));
    let state = config.state_paths.clone().unwrap_or_default();
    match ConfigPaths::update_machine(machine_path, &state, key, value) {
        Ok(()) => write_exit(&mut stream, 0),
        Err(error) => {
            let kind = match &error {
                config::Error::Io(io_error) => io_error.kind().into(),
                config::Error::Invalid(_) => ErrorKindWire::InvalidInput,
                _ => ErrorKindWire::Other,
            };
            write_error(
                &mut stream,
                &ErrorPayload {
                    kind,
                    message: error.to_string(),
                    exit_code: Some(error.exit_code()),
                },
            )
        }
    }
}

fn send_error(stream: &mut UnixStream, kind: ErrorKindWire, message: String) -> io::Result<()> {
    write_error(
        stream,
        &ErrorPayload {
            kind,
            message,
            exit_code: None,
        },
    )
}

struct FrameStdinReader<'a> {
    stream: &'a mut UnixStream,
    buffer: Vec<u8>,
    offset: usize,
    received_eof: bool,
}

impl<'a> FrameStdinReader<'a> {
    fn new(stream: &'a mut UnixStream) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
            offset: 0,
            received_eof: false,
        }
    }
}

impl Read for FrameStdinReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        loop {
            if self.offset < self.buffer.len() {
                let count = (self.buffer.len() - self.offset).min(output.len());
                output[..count].copy_from_slice(&self.buffer[self.offset..self.offset + count]);
                self.offset += count;
                if self.offset == self.buffer.len() {
                    self.buffer.clear();
                    self.offset = 0;
                }
                return Ok(count);
            }
            if self.received_eof {
                return Ok(0);
            }
            match read_frame(self.stream)? {
                Some((FrameTag::StdinData, data)) => {
                    self.buffer = data;
                    self.offset = 0;
                }
                Some((FrameTag::StdinEof, payload)) if payload.is_empty() => {
                    self.received_eof = true;
                    return Ok(0);
                }
                None => return Ok(0),
                Some(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected frame while reading daemon stdin",
                    ));
                }
            }
        }
    }
}

struct FrameStdoutWriter<'a> {
    stream: &'a mut UnixStream,
    buffer: Zeroizing<Vec<u8>>,
}

impl<'a> FrameStdoutWriter<'a> {
    fn new(stream: &'a mut UnixStream) -> Self {
        Self {
            stream,
            buffer: Zeroizing::new(Vec::with_capacity(STREAM_CHUNK_BYTES)),
        }
    }
}

impl Write for FrameStdoutWriter<'_> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(input);
        while self.buffer.len() >= STREAM_CHUNK_BYTES {
            write_frame(
                self.stream,
                FrameTag::StdoutData,
                &self.buffer[..STREAM_CHUNK_BYTES],
            )?;
            self.buffer.drain(..STREAM_CHUNK_BYTES);
        }
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            write_frame(self.stream, FrameTag::StdoutData, &self.buffer)?;
            self.buffer.clear();
        }
        self.stream.flush()
    }
}
