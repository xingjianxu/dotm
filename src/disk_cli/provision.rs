use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use dotm::bundle::lock_workspace_preview;
use dotm::daemon::Client;
use dotm::daemon::protocol::{
    ErrorPayload, ExitPayload, FrameTag, MAX_FRAME_BYTES, read_frame, write_error, write_exit,
    write_frame,
};
use dotm::state::{ApplyLock, StatePaths};
use dotm::target::{DiskProvisionBinding, DiskProvisionPartition};
use nix::fcntl::{FcntlArg, SealFlag, fcntl};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::memfd::{MFdFlags, memfd_create};
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};

use crate::runtime::RuntimeContext;

use super::{DiskError, Layout, RUNTIME, ScriptSources, evaluate_layout, script_data};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Provision {
    host: String,
    disk: String,
    device: Option<String>,
    plan: bool,
    layout: Layout,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn invalid_engine() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "本机磁盘运行时返回无效记录")
}

pub(super) fn run(
    host: Option<String>,
    disk: String,
    device: Option<String>,
    dry_run: bool,
    ctx: &RuntimeContext,
) -> io::Result<u8> {
    let (workspace, local_host) = match crate::prepare_build(host.is_none(), ctx) {
        Ok(workspace) => workspace,
        Err(error) => return crate::handle_config(Err(error), ctx.color),
    };
    let host = host
        .or(local_host)
        .expect("requested or selected local host");
    if host.chars().any(char::is_control) {
        crate::output::eprint_error(ctx.color, "主机名不能包含控制字符");
        return Ok(2);
    }
    let layout = {
        let _reader = lock_workspace_preview(&workspace)?;
        let mut sources = ScriptSources::default();
        match evaluate_layout(&workspace, &host, None, &mut sources) {
            Ok(evaluation) => {
                sources.check_current()?;
                evaluation.layout
            }
            Err(DiskError::Configuration { message, exit_code }) => {
                crate::output::eprint_error(ctx.color, message);
                return Ok(exit_code);
            }
            Err(DiskError::Io(error)) => return Err(error),
        }
    };
    let request = Provision {
        host,
        disk,
        device,
        plan: dry_run,
        layout,
    };
    if let Err(error) = request.validate() {
        crate::output::eprint_error(ctx.color, error);
        return Ok(2);
    }
    let mut terminal = Terminal::open(dry_run)?;
    if geteuid().is_root() {
        return provision(&request, &mut terminal);
    }
    let Some(client) = Client::connect()? else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "无法连接本机 /run/dotm/dotm.sock，请检查 dotm.socket 和本账号的 dotm 组权限",
        ));
    };
    request.remote(client, &mut terminal)
}

impl Provision {
    fn remote(&self, client: Client, terminal: &mut Terminal) -> io::Result<u8> {
        let payload = serde_json::to_vec(self).map_err(io::Error::other)?;
        if payload.len() > MAX_FRAME_BYTES {
            return Err(invalid("本机磁盘布局超出请求大小限制"));
        }
        let mut stream = client.start_disk_provision()?;
        let sent = write_frame(&mut stream, FrameTag::DiskLayout, &payload);
        let mut replied = false;
        loop {
            let Some((tag, payload)) = read_frame(&mut stream)? else {
                sent?;
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "本机磁盘服务在返回结果前关闭连接",
                ));
            };
            match tag {
                FrameTag::StdoutData => terminal.output(&payload)?,
                FrameTag::DiskConfirmation if !replied && !self.plan => {
                    let device = std::str::from_utf8(&payload).map_err(io::Error::other)?;
                    if !valid_absolute_path(device) || device == "/" {
                        return Err(invalid_engine());
                    }
                    let authorized = terminal.confirm(self, device)?;
                    write_frame(&mut stream, FrameTag::DiskDecision, &[u8::from(authorized)])?;
                    replied = true;
                }
                FrameTag::Exit => {
                    let exit: ExitPayload =
                        serde_json::from_slice(&payload).map_err(io::Error::other)?;
                    return Ok(exit.code);
                }
                FrameTag::Error => {
                    let error: ErrorPayload =
                        serde_json::from_slice(&payload).map_err(io::Error::other)?;
                    return Err(error.into_io_error());
                }
                _ => return Err(invalid_engine()),
            }
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self.host.is_empty()
            || matches!(self.host.as_str(), "." | "..")
            || self.host.contains('/')
            || self.host.chars().any(char::is_control)
            || !valid_name(&self.disk)
        {
            return Err(invalid("无效的主机名或逻辑盘名"));
        }
        let selected = self
            .layout
            .devices
            .iter()
            .find(|disk| disk.name == self.disk)
            .ok_or_else(|| invalid(format!("主机 {:?} 未声明磁盘 {:?}", self.host, self.disk)))?;
        match (selected.device.as_str(), self.device.as_deref()) {
            ("runtime", None) => {
                return Err(invalid(format!(
                    "请使用 --device {}=/绝对路径 指定磁盘",
                    self.disk
                )));
            }
            ("runtime", Some(mapping)) => {
                let (name, path) = mapping
                    .split_once('=')
                    .ok_or_else(|| invalid("--device 需要参数 DISK=/绝对路径"))?;
                if name != self.disk || !valid_absolute_path(path) || path == "/" {
                    return Err(invalid("--device 必须为所选逻辑盘指定规范的绝对设备路径"));
                }
            }
            (_, Some(_)) => {
                return Err(invalid("所选磁盘使用固定设备路径，不可通过 --device 覆盖"));
            }
            (_, None) => {}
        }
        self.validate_layout()
    }

    fn validate_layout(&self) -> io::Result<()> {
        let mut names = BTreeSet::new();
        let mut fixed_paths = BTreeSet::new();
        for device in &self.layout.devices {
            if !valid_name(&device.name)
                || !names.insert(device.name.as_str())
                || !matches!(device.table.as_str(), "gpt" | "mbr")
                || (device.device != "runtime"
                    && (!valid_absolute_path(&device.device)
                        || device.device == "/"
                        || !fixed_paths.insert(device.device.as_str())))
            {
                return Err(invalid("本机磁盘布局包含无效整盘声明"));
            }
        }

        let mut counts = vec![0; self.layout.devices.len()];
        let mut parts = BTreeSet::new();
        let mut remaining = BTreeSet::new();
        for partition in &self.layout.partitions {
            let Some(disk) = self.layout.devices.get(partition.disk) else {
                return Err(invalid("本机磁盘布局包含未知的分区所属磁盘"));
            };
            let count = &mut counts[partition.disk];
            *count += 1;
            let valid_size = if partition.size == "remaining" {
                remaining.insert(partition.disk)
            } else {
                partition.size.len() <= 12
                    && partition
                        .size
                        .as_bytes()
                        .first()
                        .is_some_and(|c| matches!(c, b'1'..=b'9'))
                    && partition.size.bytes().all(|c| c.is_ascii_digit())
            };
            if partition.num != *count
                || *count > if disk.table == "gpt" { 128 } else { 4 }
                || !valid_name(&partition.name)
                || !parts.insert((partition.disk, partition.name.as_str()))
                || !valid_size
                || !valid_format(&disk.table, partition)
            {
                return Err(invalid("本机磁盘布局包含无效分区声明"));
            }
        }
        if counts.contains(&0) {
            return Err(invalid("本机磁盘布局包含无分区的磁盘"));
        }

        let mut paths = BTreeSet::new();
        for mount in &self.layout.mounts {
            let Some(partition) = self.layout.partitions.get(mount.part) else {
                return Err(invalid("本机磁盘布局包含未知的挂载所属分区"));
            };
            let valid_mount = match partition.fs.as_str() {
                "swap" => mount.path == "none" && mount.store == 0 && mount.subvol.is_empty(),
                "btrfs" => {
                    valid_absolute_path(&mount.path)
                        && mount.store <= 1
                        && valid_subvolume(&mount.subvol)
                }
                _ => {
                    valid_absolute_path(&mount.path) && mount.store == 0 && mount.subvol.is_empty()
                }
            };
            if !valid_mount
                || (mount.path != "none" && !paths.insert(mount.path.as_str()))
                || mount.options.chars().any(char::is_control)
            {
                return Err(invalid("本机磁盘布局包含无效挂载声明"));
            }
        }
        for snapshot in &self.layout.snapshots {
            let (Some(source), Some(store)) = (
                self.layout.mounts.get(snapshot.source),
                self.layout.mounts.get(snapshot.store),
            ) else {
                return Err(invalid("本机磁盘布局包含未知的快照挂载"));
            };
            if !valid_name(&snapshot.name)
                || !matches!(snapshot.timeline.as_str(), "yes" | "no")
                || source.part != store.part
                || source.store != 0
                || store.store != 1
            {
                return Err(invalid("本机磁盘布局包含无效快照声明"));
            }
        }
        Ok(())
    }
}

fn valid_format(table: &str, partition: &super::Partition) -> bool {
    let kind = partition.kind.as_str();
    let fs = partition.fs.as_str();
    let label = &partition.label;
    let fslabel = &partition.fslabel;
    let max = match (kind, fs) {
        ("esp", "vfat") if table == "gpt" => 11,
        ("linux", "vfat") => 11,
        ("linux", "xfs") => 12,
        ("linux", "ext4") => 16,
        ("linux", "btrfs") => 255,
        ("swap", "swap") => 15,
        _ => return false,
    };
    let plain_label = |label: &str| {
        label.trim() == label
            && !label.contains(['/', '\\'])
            && !label.chars().any(char::is_control)
    };
    plain_label(label)
        && plain_label(fslabel)
        && !label.contains('"')
        && label.chars().all(|c| c.len_utf16() == 1)
        && label.encode_utf16().count() <= 36
        && (table != "mbr" || label.is_empty())
        && fslabel.len() <= max
        && (fs != "vfat"
            || (fslabel != "NO NAME"
                && fslabel.bytes().all(|b| {
                    b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b' ' | b'_' | b'-')
                })))
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 255
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn valid_absolute_path(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && path[1..]
                .split('/')
                .all(|part| !matches!(part, "" | "." | ".."))
            && !path.chars().any(char::is_control))
}

fn valid_subvolume(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 255
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@' | b'.' | b'-'))
}

trait Session {
    fn output(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn confirm(&mut self, request: &Provision, device: &str) -> io::Result<bool>;
}

struct Terminal(Option<File>);

impl Terminal {
    fn open(plan: bool) -> io::Result<Self> {
        if plan {
            return Ok(Self(None));
        }
        let tty = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|error| {
                io::Error::new(error.kind(), format!("格式化操作需要控制终端: {error}"))
            })?;
        if !tty.is_terminal() {
            return Err(invalid("格式化操作需要控制终端"));
        }
        Ok(Self(Some(tty)))
    }
}

impl Session for Terminal {
    fn output(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.0 {
            Some(tty) => tty.write_all(bytes),
            None => {
                let mut stdout = io::stdout().lock();
                stdout.write_all(bytes)?;
                stdout.flush()
            }
        }
    }

    fn confirm(&mut self, request: &Provision, device: &str) -> io::Result<bool> {
        let tty = self
            .0
            .as_mut()
            .ok_or_else(|| invalid("格式化操作需要控制终端"))?;
        write!(
            tty,
            "\n警告：{device} 上的全部数据和快照都将丢失。\n确认清空 {}/{}（{device}）上的全部数据与快照？[y/N] ",
            request.host, request.disk,
        )?;
        tty.flush()?;
        let mut answer = String::new();
        BufReader::new(tty).read_line(&mut answer)?;
        Ok(answer
            .trim_end_matches(['\r', '\n'])
            .eq_ignore_ascii_case("y")
            || answer
                .trim_end_matches(['\r', '\n'])
                .eq_ignore_ascii_case("yes"))
    }
}

struct ServiceSession<R, W> {
    input: R,
    output: W,
    disconnected: bool,
}

impl<R: Read, W: Write> Session for ServiceSession<R, W> {
    fn output(&mut self, bytes: &[u8]) -> io::Result<()> {
        // Keep progress and diagnostics in the journal, including after a peer
        // disconnects with a write already authorized.
        let _ = io::stderr().lock().write_all(bytes);
        if !self.disconnected {
            self.disconnected = write_frame(&mut self.output, FrameTag::StdoutData, bytes).is_err();
        }
        Ok(())
    }

    fn confirm(&mut self, request: &Provision, device: &str) -> io::Result<bool> {
        if self.disconnected
            || write_frame(
                &mut self.output,
                FrameTag::DiskConfirmation,
                device.as_bytes(),
            )
            .is_err()
        {
            self.disconnected = true;
            return Ok(false);
        }
        match read_frame(&mut self.input) {
            Ok(Some((FrameTag::DiskDecision, decision))) if decision == [1] => {
                eprintln!("已授权初始化 {}/{}（{device}）", request.host, request.disk);
                Ok(true)
            }
            Ok(Some((FrameTag::DiskDecision, decision))) if decision == [0] => Ok(false),
            Ok(None) => {
                self.disconnected = true;
                Ok(false)
            }
            _ => Err(invalid("本机磁盘服务未收到有效的确认")),
        }
    }
}

pub(crate) fn serve() -> io::Result<u8> {
    if !geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "本机磁盘执行端需要 root 权限",
        ));
    }
    let mut session = ServiceSession {
        input: io::stdin().lock(),
        output: io::stdout().lock(),
        disconnected: false,
    };
    let mut request_id = None;
    let result = (|| {
        let Some((FrameTag::DiskLayout, body)) = read_frame(&mut session.input)? else {
            return Err(invalid("本机磁盘服务未收到布局请求"));
        };
        let request: Provision = serde_json::from_slice(&body).map_err(io::Error::other)?;
        request.validate()?;
        request_id = Some((request.host.clone(), request.disk.clone(), request.plan));
        provision(&request, &mut session)
    })();
    match result {
        Ok(code) => {
            if let Some((host, disk, false)) = request_id {
                eprintln!("本机磁盘初始化 {host}/{disk} 退出，状态 {code}");
            }
            let _ = write_exit(&mut session.output, code);
            Ok(code)
        }
        Err(error) => {
            eprintln!("本机磁盘服务: {error}");
            let _ = write_error(&mut session.output, &ErrorPayload::from_io(&error));
            Ok(1)
        }
    }
}

fn provision(request: &Provision, session: &mut impl Session) -> io::Result<u8> {
    let state = StatePaths::default();
    let (_shared_lock, apply_lock) = if request.plan {
        (state.lock_sync_read_only()?, None)
    } else {
        (None, Some(state.lock_apply()?))
    };

    let mut engine = Engine::start(request, apply_lock.as_ref())?;
    let result = engine.run(request, session);
    engine.finish(session, result)
}

struct Engine {
    child: Child,
    control: BufReader<UnixStream>,
    output: UnixStream,
}

impl Engine {
    fn start(request: &Provision, apply_lock: Option<&ApplyLock>) -> io::Result<Self> {
        let (control, shell_control) = UnixStream::pair()?;
        let (output, shell_output) = UnixStream::pair()?;
        output.set_nonblocking(true)?;
        let mut script = File::from(memfd_create(
            "dotm-disk-runtime",
            MFdFlags::MFD_CLOEXEC | MFdFlags::MFD_ALLOW_SEALING,
        )?);
        let script_fd = script.as_raw_fd();
        let control_fd = shell_control.as_raw_fd();
        let mut sources = ScriptSources::default();
        writeln!(script, "set -Eeuo pipefail\nexec {script_fd}<&-")?;
        script.write_all(script_data(&request.host, &request.layout).as_bytes())?;
        script.write_all(sources.read(RUNTIME)?.as_bytes())?;
        writeln!(
            script,
            "\nreadonly LOCAL_PROVISION_FD={control_fd}\ndisk_main \"$@\""
        )?;
        sources.check_current()?;
        fcntl(
            &script,
            FcntlArg::F_ADD_SEALS(
                SealFlag::F_SEAL_SEAL
                    | SealFlag::F_SEAL_SHRINK
                    | SealFlag::F_SEAL_GROW
                    | SealFlag::F_SEAL_WRITE,
            ),
        )?;
        let stderr = OwnedFd::from(shell_output.try_clone()?);
        let stdout = OwnedFd::from(shell_output);
        let arch_bash = Path::new("/usr/bin/bash");
        let mut command = if arch_bash.is_file() {
            Command::new(arch_bash)
        } else {
            Command::new("bash")
        };
        if arch_bash.is_file() {
            command
                .env_clear()
                .env("PATH", "/usr/bin")
                .env("LANG", "C.UTF-8");
        } else {
            // Source builds on non-Arch hosts also use the system Bash.
            command.env_remove("BASH_ENV").env_remove("ENV");
        }
        command
            .args(["--noprofile", "--norc", "-p"])
            .arg(format!("/proc/self/fd/{script_fd}"))
            .arg(if request.plan { "plan" } else { "provision" })
            .arg(&request.disk)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        if let Some(mapping) = &request.device {
            command.args(["--device", mapping]);
        }
        if let Some(lock) = apply_lock {
            lock.inherit_in(&mut command);
        }
        let parent = nix::unistd::getpid();
        // Only Bash inherits the sealed runtime and its private control endpoint.
        // Changes after fork do not affect descriptor flags in this process.
        unsafe {
            command.pre_exec(move || {
                // The client is independent of this worker. Stop the engine
                // only if its privileged parent itself disappears.
                nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGTERM)?;
                if nix::unistd::getppid() != parent {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                for fd in [script_fd, control_fd] {
                    if nix::libc::fcntl(fd, nix::libc::F_SETFD, 0) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok(Self {
            child,
            control: BufReader::new(control),
            output,
        })
    }

    fn run(&mut self, request: &Provision, session: &mut impl Session) -> io::Result<bool> {
        let mut binding = None;
        let mut authorized = false;
        let mut verified = false;
        let mut published = false;
        loop {
            let mut fds = [
                PollFd::new(self.control.get_ref().as_fd(), PollFlags::POLLIN),
                PollFd::new(self.output.as_fd(), PollFlags::POLLIN),
            ];
            match poll(&mut fds, PollTimeout::NONE) {
                Ok(_) => {}
                Err(nix::errno::Errno::EINTR) => continue,
                Err(error) => return Err(error.into()),
            }
            let control_ready = fds[0].revents().is_some_and(|events| !events.is_empty());
            // At a control message the shell is waiting at the corresponding
            // boundary. Drain all previously written output before confirming.
            self.drain_output(session);
            if !control_ready {
                continue;
            }
            let mut record = String::new();
            if self.control.read_line(&mut record)? == 0 {
                return Ok(published || (request.plan && binding.is_some()));
            }
            let (tag, value) = control_fields(&record)?;
            match tag {
                "disk" if binding.is_none() && !authorized => {
                    let prepared = DiskProvisionBinding::prepare(
                        &request.host,
                        &request.disk,
                        Path::new(value),
                    )?;
                    let notice = if prepared.will_update() {
                        format!(
                            "绑定更新：重建成功后更新 {}/{} 的分区标识\n",
                            request.host, request.disk
                        )
                    } else {
                        "未找到安装磁盘绑定，日常部署使用声明中的唯一标签。\n".to_owned()
                    };
                    session.output(notice.as_bytes())?;
                    authorized = !request.plan && session.confirm(request, value)?;
                    binding = Some(prepared);
                    self.reply(request.plan || authorized)?;
                }
                "write" if authorized && !verified && binding.is_some() => {
                    let prepared: &DiskProvisionBinding =
                        binding.as_ref().ok_or_else(invalid_engine)?;
                    prepared.verify_before_write().map_err(|error| {
                        io::Error::new(error.kind(), format!("写盘前无法复核磁盘绑定: {error}"))
                    })?;
                    verified = true;
                    self.reply(true)?;
                }
                "partitions" if verified && !published => {
                    let partitions = self.read_partitions(value)?;
                    let prepared = binding.take().ok_or_else(invalid_engine)?;
                    if let Err(error) = prepared.publish(&partitions) {
                        let message = format!("整盘已重新分区并格式化，绑定更新失败: {error}\n");
                        session.output(message.as_bytes())?;
                        self.reply(false)?;
                        return Ok(false);
                    }
                    published = true;
                    self.reply(true)?;
                }
                _ => return Err(invalid_engine()),
            }
        }
    }

    fn read_partitions(&mut self, count: &str) -> io::Result<Vec<DiskProvisionPartition>> {
        let count: usize = count.parse().map_err(|_| invalid_engine())?;
        if !(1..=128).contains(&count) {
            return Err(invalid_engine());
        }
        let mut partitions = Vec::with_capacity(count);
        for _ in 0..count {
            let mut record = String::new();
            self.control.read_line(&mut record)?;
            let mut fields = record
                .strip_suffix('\n')
                .ok_or_else(invalid_engine)?
                .split('\t');
            let row = DiskProvisionPartition {
                name: fields.next().ok_or_else(invalid_engine)?.to_owned(),
                fs: fields.next().ok_or_else(invalid_engine)?.to_owned(),
                path: fields.next().ok_or_else(invalid_engine)?.into(),
                uuid: fields.next().ok_or_else(invalid_engine)?.to_owned(),
                partuuid: fields.next().ok_or_else(invalid_engine)?.to_owned(),
            };
            if fields.next().is_some() {
                return Err(invalid_engine());
            }
            partitions.push(row);
        }
        Ok(partitions)
    }

    fn reply(&mut self, proceed: bool) -> io::Result<()> {
        self.control
            .get_mut()
            .write_all(if proceed { b"continue\n" } else { b"cancel\n" })
    }

    fn drain_output(&mut self, session: &mut impl Session) {
        let mut buffer = [0u8; 16 * 1024];
        loop {
            match self.output.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    // Closing or redirecting the caller's output after
                    // confirmation must not interrupt a write or publication.
                    let _ = session.output(&buffer[..n]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    fn finish(mut self, session: &mut impl Session, result: io::Result<bool>) -> io::Result<u8> {
        use std::net::Shutdown;

        // An error in preflight or publication closes the acknowledgement
        // channel so Bash can report the phase and release its device lock.
        let _ = self.control.get_ref().shutdown(Shutdown::Both);
        self.output.set_nonblocking(false)?;
        self.drain_output(session);
        let status = self.child.wait()?;
        let completed = result?;
        if status.success() && !completed {
            return Err(invalid_engine());
        }
        Ok(status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1))
    }
}

fn control_fields(record: &str) -> io::Result<(&str, &str)> {
    let (tag, value) = record
        .strip_suffix('\n')
        .and_then(|record| record.split_once('\t'))
        .ok_or_else(invalid_engine)?;
    if value.contains('\t') {
        return Err(invalid_engine());
    }
    Ok((tag, value))
}
