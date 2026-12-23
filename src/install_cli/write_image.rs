use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::SystemTime;

use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Args, ValueEnum};
use console::{Term, truncate_str};
use serde::{Deserialize, Serialize};

use crate::cli::path_without_dash;
use crate::output::clean;
use dotm::transport::ssh;

const SECTOR: usize = 512;
const MAX_CONTROL_BYTES: u64 = 8192;
const MAX_PROGRESS_LINE_BYTES: usize = 8192;
const PROGRESS_PREFIX: &str = "镜像进度: 已写入 ";
const CLEAR_PROGRESS_LINE: &[u8] = b"\r\x1b[2K";
const RECEIVER: &str = include_str!("write_image.py");
const BOOTSTRAP: &str = r#"import base64, os, sys
code = base64.b64decode(sys.argv[1])
if os.geteuid() != 0:
    os.execvp("sudo", ["sudo", "-n", "--", "python3", "-I", "-u", "-c", code])
exec(code)"#;

#[derive(Args)]
pub(crate) struct WriteImageArgs {
    /// 本地 512 字节扇区的 GPT 裸盘镜像
    #[arg(value_name = "IMAGE", value_parser = path_without_dash())]
    image: PathBuf,
    /// OpenSSH 别名或 IP 地址，可带 user@ 前缀
    #[arg(long = "ssh", value_name = "DEST", value_parser = ssh_destination)]
    destination: String,
    /// 目标救援环境中 /dev 下的整盘路径
    #[arg(long, value_name = "PATH", value_parser = device_path)]
    device: String,
    /// 传输压缩模式
    #[arg(long, value_enum, default_value_t = Compression::Zstd)]
    compression: Compression,
    /// 仅检查并展示远端磁盘
    #[arg(long, conflicts_with = "yes")]
    dry_run: bool,
    /// 跳过交互确认，直接覆盖远端磁盘开头的镜像区域
    #[arg(long)]
    yes: bool,
}

#[derive(Clone, Copy, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum Compression {
    Zstd,
    Openssh,
    None,
}

#[derive(Serialize)]
struct Request<'a> {
    version: u8,
    device: &'a str,
    size: u64,
    compression: Compression,
    plan: bool,
}

#[derive(Deserialize)]
struct Preview {
    path: String,
    capacity: u64,
    model: Option<String>,
    serial: Option<String>,
    wwn: Option<String>,
}

struct Image {
    file: File,
    size: u64,
    modified: SystemTime,
}

pub(super) fn run(options: WriteImageArgs) -> io::Result<u8> {
    let image = Image::open(&options.image).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("镜像 {}: {error}", clean(&options.image.to_string_lossy())),
        )
    })?;
    let mut command = ssh_command(&options);
    let progress = if !options.dry_run
        && io::stderr().is_terminal()
        && env::var_os("TERM").as_deref() != Some(OsStr::new("dumb"))
    {
        let (reader, writer) = UnixStream::pair()?;
        command.stderr(OwnedFd::from(writer.try_clone()?));
        Some((reader, writer))
    } else {
        None
    };
    let mut ssh = command
        .spawn()
        .map_err(|error| io::Error::new(error.kind(), format!("无法启动 OpenSSH: {error}")))?;
    let input = ssh.stdin.take().expect("piped SSH stdin");
    let output = ssh.stdout.take().expect("piped SSH stdout");
    let progress = progress.map(|(reader, writer)| {
        let worker = thread::spawn(move || relay_progress(BufReader::new(reader)));
        (writer, worker)
    });
    let mut started = false;
    let exchange = exchange(&options, image, input, BufReader::new(output), &mut started);
    let status = ssh.wait();
    if let Some((writer, worker)) = progress {
        // SSH helpers can inherit stderr and outlive the SSH process.
        let _ = writer.shutdown(Shutdown::Write);
        let _ = worker.join();
    }
    let result = exchange.and_then(|()| {
        let status = status?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("OpenSSH 退出状态: {status}")))
        }
    });
    result.map_err(|error| {
        if started {
            io::Error::new(
                error.kind(),
                format!("写入未完成，远端磁盘可能已部分写入: {error}"),
            )
        } else {
            error
        }
    })?;
    if !options.dry_run {
        writeln!(io::stdout().lock(), "镜像写入完成，远端已同步落盘")?;
    }
    Ok(0)
}

fn relay_progress(mut source: impl BufRead) -> io::Result<()> {
    let terminal = Term::stderr();
    let stderr = io::stderr();
    let mut line = Vec::new();
    let mut active = false;
    let mut diagnostic = false;
    let prefix = PROGRESS_PREFIX.as_bytes();
    let result = (|| {
        loop {
            let chunk = source.fill_buf()?;
            if chunk.is_empty() {
                return Ok(());
            }
            for part in chunk.split_inclusive(|&byte| byte == b'\n') {
                let complete = part.ends_with(b"\n");
                let mut out = stderr.lock();
                if !diagnostic {
                    line.extend_from_slice(part);
                    if line.len() <= MAX_PROGRESS_LINE_BYTES
                        && (prefix.starts_with(&line) || line.starts_with(prefix))
                    {
                        if !complete {
                            continue;
                        }
                        if let Ok(progress) = std::str::from_utf8(&line[..line.len() - 1]) {
                            let width = terminal
                                .size_checked()
                                .map(|(_, cols)| usize::from(cols))
                                .filter(|&cols| cols != 0)
                                .unwrap_or(80)
                                .saturating_sub(1);
                            let progress = clean(progress);
                            active = true;
                            write!(out, "\r{}\x1b[K", truncate_str(&progress, width, ""))?;
                            out.flush()?;
                            line.clear();
                            continue;
                        }
                    }
                }
                if active {
                    out.write_all(CLEAR_PROGRESS_LINE)?;
                    active = false;
                }
                out.write_all(if diagnostic { part } else { &line })?;
                out.flush()?;
                line.clear();
                diagnostic = !complete;
            }
            let consumed = chunk.len();
            source.consume(consumed);
        }
    })();
    let cleanup = (|| {
        let mut out = stderr.lock();
        if active {
            out.write_all(CLEAR_PROGRESS_LINE)?;
        }
        out.write_all(&line)?;
        out.flush()
    })();
    if result.is_err() {
        // Keep draining the pipe so a failed terminal write cannot block SSH.
        let _ = io::copy(&mut source, &mut io::sink());
    }
    result.and(cleanup)
}

fn ssh_destination(value: &str) -> Result<String, &'static str> {
    let (user, host) = value
        .split_once('@')
        .map_or((None, value), |(user, host)| (Some(user), host));
    if !ssh::valid_alias(host)
        || user.is_some_and(|user| {
            user.is_empty()
                || user.starts_with('-')
                || !user
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        })
    {
        return Err("SSH 目的地必须是明确的别名或 IP 地址，可带 user@ 前缀");
    }
    Ok(value.to_owned())
}

fn device_path(value: &str) -> Result<String, &'static str> {
    if !value.strip_prefix("/dev/").is_some_and(|relative| {
        relative
            .split('/')
            .all(|component| !matches!(component, "" | "." | ".."))
    }) || clean(value) != value
    {
        return Err("设备必须是 /dev 下的绝对路径");
    }
    Ok(value.to_owned())
}

fn ssh_command(options: &WriteImageArgs) -> Command {
    let compression = if matches!(options.compression, Compression::Openssh) {
        "Compression=yes"
    } else {
        "Compression=no"
    };
    // The remote shell sees only fixed code and its base64 argument. Device
    // paths travel in the control frame using SSH stdin.
    let receiver = STANDARD.encode(RECEIVER);
    let remote = format!("exec python3 -I -u -c '{BOOTSTRAP}' {receiver}");
    let mut command = Command::new("ssh");
    command
        .args([
            "-T",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "ControlPersist=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "Tunnel=no",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "ForkAfterAuthentication=no",
            "-o",
            "StdinNull=no",
            "-o",
            "SessionType=default",
            "-o",
            "RemoteCommand=none",
            "-o",
            compression,
            "--",
            &options.destination,
            &remote,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    command
}

fn exchange(
    options: &WriteImageArgs,
    image: Image,
    mut input: impl Write,
    mut output: impl BufRead,
    started: &mut bool,
) -> io::Result<()> {
    serde_json::to_writer(
        &mut input,
        &Request {
            version: 1,
            device: &options.device,
            size: image.size,
            compression: options.compression,
            plan: options.dry_run,
        },
    )?;
    input.write_all(b"\n")?;
    input.flush()?;
    let preview: Preview = serde_json::from_slice(&read_frame(&mut output, "远端磁盘预览")?)?;
    device_path(&preview.path).map_err(io::Error::other)?;
    if preview.capacity < image.size {
        return Err(io::Error::other("远端磁盘容量小于镜像"));
    }
    if options.dry_run || options.yes {
        preview.show(&mut io::stdout().lock(), options, image.size)?;
    } else {
        preview.confirm(options, image.size)?;
    }
    if options.dry_run {
        return Ok(());
    }

    if !image.unchanged()? {
        return Err(io::Error::other("本地镜像在写入授权前发生变化，已取消写入"));
    }
    input.write_all(b"start\n")?;
    input.flush()?;
    expect_frame(&mut output, b"ready\n", "远端写入准备")?;
    *started = true;
    image.send(input, options.compression)?;
    expect_frame(&mut output, b"synced\n", "远端落盘确认")?;
    Ok(())
}

fn read_frame(output: &mut impl BufRead, description: &str) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    output
        .take(MAX_CONTROL_BYTES + 1)
        .read_until(b'\n', &mut frame)?;
    if frame.len() as u64 > MAX_CONTROL_BYTES || !frame.ends_with(b"\n") {
        return Err(io::Error::other(format!("未收到有效的{description}")));
    }
    Ok(frame)
}

fn expect_frame(output: &mut impl BufRead, expected: &[u8], description: &str) -> io::Result<()> {
    if read_frame(output, description)? != expected {
        return Err(io::Error::other(format!("未收到有效的{description}")));
    }
    Ok(())
}

impl Preview {
    fn show(&self, output: &mut impl Write, options: &WriteImageArgs, size: u64) -> io::Result<()> {
        writeln!(output, "SSH 目标: {}", options.destination)?;
        writeln!(output, "目标磁盘: {}", self.path)?;
        writeln!(output, "磁盘容量: {} 字节", self.capacity)?;
        writeln!(output, "镜像大小: {size} 字节")?;
        for (name, value) in [
            ("型号", &self.model),
            ("序列号", &self.serial),
            ("WWN", &self.wwn),
        ] {
            writeln!(
                output,
                "{name}: {}",
                clean(value.as_deref().unwrap_or("未知"))
            )?;
        }
        let compression = options
            .compression
            .to_possible_value()
            .expect("compression value");
        writeln!(output, "压缩模式: {}", compression.get_name())?;
        output.flush()
    }

    fn confirm(&self, options: &WriteImageArgs, size: u64) -> io::Result<()> {
        let mut tty = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|error| {
                io::Error::new(error.kind(), format!("写入确认需要本地控制终端: {error}"))
            })?;
        if !tty.is_terminal() {
            return Err(io::Error::other("写入确认需要本地控制终端"));
        }
        self.show(&mut tty, options, size)?;
        write!(
            tty,
            "此操作将覆盖远端磁盘上的数据。请输入 {} 确认: ",
            self.path
        )?;
        tty.flush()?;
        let mut answer = String::new();
        BufReader::new(tty)
            .take(MAX_CONTROL_BYTES)
            .read_line(&mut answer)?;
        if answer.trim_end_matches(['\r', '\n']) != self.path {
            return Err(io::Error::other("已取消镜像写入"));
        }
        Ok(())
    }
}

impl Image {
    fn open(path: &Path) -> io::Result<Self> {
        let not_regular = || io::Error::other("镜像必须是普通文件");
        if !fs::metadata(path)?.is_file() {
            return Err(not_regular());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(not_regular());
        }
        let size = metadata.len();
        validate_gpt(&file, size)?;
        Ok(Self {
            file,
            size,
            modified: metadata.modified()?,
        })
    }

    fn send(mut self, mut output: impl Write, compression: Compression) -> io::Result<()> {
        if matches!(compression, Compression::Zstd) {
            let mut encoder = zstd::stream::Encoder::new(output, 3)?;
            encoder.include_checksum(true)?;
            encoder.set_pledged_src_size(Some(self.size))?;
            self.copy_exact(&mut encoder)?;
            output = encoder.finish()?;
        } else {
            self.copy_exact(&mut output)?;
        }
        output.flush()
    }

    fn unchanged(&self) -> io::Result<bool> {
        let metadata = self.file.metadata()?;
        Ok(metadata.len() == self.size && metadata.modified()? == self.modified)
    }

    fn copy_exact(&mut self, output: &mut impl Write) -> io::Result<()> {
        let copied = io::copy(&mut (&mut self.file).take(self.size), output)?;
        let mut extra = [0];
        if copied != self.size {
            return Err(io::Error::other("镜像读取中断或已被截短"));
        }
        if self.file.read(&mut extra)? != 0 || !self.unchanged()? {
            return Err(io::Error::other("镜像在传输期间发生变化"));
        }
        Ok(())
    }
}

fn validate_gpt(file: &File, size: u64) -> io::Result<()> {
    let invalid = || io::Error::other("镜像必须使用 512 字节扇区和 GPT 分区表");
    let sector = SECTOR as u64;
    if size < 6 * sector || !size.is_multiple_of(sector) {
        return Err(invalid());
    }
    let mut mbr = [0; SECTOR];
    let mut primary = [0; SECTOR];
    let mut backup = [0; SECTOR];
    file.read_exact_at(&mut mbr, 0)?;
    file.read_exact_at(&mut primary, sector)?;
    file.read_exact_at(&mut backup, size - sector)?;
    let last = size / sector - 1;
    if mbr[510..] != [0x55, 0xaa]
        || !mbr[446..510]
            .as_chunks::<16>()
            .0
            .iter()
            .any(|entry| entry[4] == 0xee && entry[8..12] == 1u32.to_le_bytes())
        || !gpt_header(&primary, 1, last)
        || !gpt_header(&backup, last, 1)
    {
        return Err(invalid());
    }
    Ok(())
}

fn gpt_header(header: &[u8; SECTOR], current: u64, alternate: u64) -> bool {
    let header_size = u32::from_le_bytes(header[12..16].try_into().expect("GPT size field"));
    &header[..8] == b"EFI PART"
        && (92..=SECTOR as u32).contains(&header_size)
        && header[24..32] == current.to_le_bytes()
        && header[32..40] == alternate.to_le_bytes()
}
