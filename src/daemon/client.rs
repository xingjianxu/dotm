use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::Duration;

use age::secrecy::{ExposeSecret, SecretString};
use nix::sys::socket::{getsockopt, sockopt};
use nix::unistd::geteuid;
use zeroize::Zeroizing;

use crate::config;
use crate::target::inspect::{InspectRequest, InspectResponse};

use super::import;
use super::protocol::{
    BuildImageRequest, DEFAULT_SOCKET_PATH, ErrorPayload, ExitPayload, FrameTag, ImageReadyPayload,
    MAX_FRAME_BYTES, Request, STREAM_CHUNK_BYTES, TargetRequest, read_frame, read_frame_zeroizing,
    recv_fd, write_frame, write_request,
};

pub struct Client {
    stream: UnixStream,
}

impl Client {
    /// Connect to the production root daemon socket when running unprivileged.
    /// Returns `Ok(None)` when already root or when the socket is unavailable / inaccessible.
    pub fn connect() -> io::Result<Option<Self>> {
        if geteuid().is_root() {
            return Ok(None);
        }
        Self::connect_to(Path::new(DEFAULT_SOCKET_PATH), Some(0))
    }

    pub fn connect_to(path: &Path, expected_uid: Option<u32>) -> io::Result<Option<Self>> {
        let stream = match UnixStream::connect(path) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::PermissionDenied
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if let Some(expected_uid) = expected_uid {
            let credentials =
                getsockopt(&stream, sockopt::PeerCredentials).map_err(io::Error::from)?;
            if credentials.uid() != expected_uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "refusing dotm daemon socket at {} owned by unexpected uid {}",
                        path.display(),
                        credentials.uid()
                    ),
                ));
            }
        }
        Ok(Some(Self { stream }))
    }

    pub fn inspect(mut self, request: &InspectRequest) -> io::Result<InspectResponse> {
        self.stream
            .set_read_timeout(Some(Duration::from_secs(10)))?;
        self.stream
            .set_write_timeout(Some(Duration::from_secs(10)))?;
        write_request(&mut self.stream, Request::Inspect(request.clone()))?;
        let mut output = Vec::new();
        while let Some((tag, payload)) = read_frame(&mut self.stream)? {
            match tag {
                FrameTag::StdoutData if output.len() + payload.len() <= MAX_FRAME_BYTES => {
                    output.extend(payload);
                }
                FrameTag::Exit => {
                    let exit: ExitPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    let response: InspectResponse =
                        serde_json::from_slice(&output).map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                "invalid daemon inspection response",
                            )
                        })?;
                    if response.mode() != request.mode || response.wire_exit_code() != exit.code {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "daemon inspection response does not match its request or exit code",
                        ));
                    }
                    return Ok(response);
                }
                FrameTag::Error => {
                    let error: ErrorPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    return Err(error.into_io_error());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected frame from daemon inspection",
                    ));
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "dotm daemon closed connection during inspection",
        ))
    }

    pub fn start_target(mut self, request: TargetRequest) -> io::Result<TargetSession> {
        write_request(&mut self.stream, Request::Target(request))?;
        let writer = self.stream.try_clone()?;
        Ok(TargetSession {
            reader: self.stream,
            writer: Some(writer),
            buffered_stdout: Vec::new(),
            exit_code: None,
        })
    }

    pub fn start_disk_provision(mut self) -> io::Result<UnixStream> {
        write_request(&mut self.stream, Request::DiskProvision)?;
        Ok(self.stream)
    }

    pub fn proxy_stdio(
        mut self,
        request: Request,
        mut stdin: impl Read + Send + 'static,
        mut stdout: impl Write,
        mut stderr: impl Write,
    ) -> io::Result<u8> {
        write_request(&mut self.stream, request)?;
        let mut writer = self.stream.try_clone()?;
        let mut reader = self.stream;

        // Detach the stdin pump so an early daemon exit never hangs waiting on an
        // unclosed stdin pipe (for example an interactive or rejected SSH stream).
        let stdin_pump = thread::spawn(move || -> io::Result<()> {
            let mut buffer = [0u8; STREAM_CHUNK_BYTES];
            loop {
                match stdin.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        if write_frame(&mut writer, FrameTag::StdinData, &buffer[..count]).is_err()
                        {
                            return Ok(());
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
            let _ = write_frame(&mut writer, FrameTag::StdinEof, &[]);
            Ok(())
        });

        let result = (|| -> io::Result<u8> {
            loop {
                let Some((tag, payload)) = read_frame(&mut reader)? else {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "dotm daemon closed connection before exiting",
                    ));
                };
                match tag {
                    FrameTag::StdoutData => {
                        stdout.write_all(&payload)?;
                        stdout.flush()?;
                    }
                    FrameTag::StderrData => {
                        stderr.write_all(&payload)?;
                        stderr.flush()?;
                    }
                    FrameTag::Exit => {
                        let exit: ExitPayload = serde_json::from_slice(&payload)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                        return Ok(exit.code);
                    }
                    FrameTag::Error => {
                        let error: ErrorPayload = serde_json::from_slice(&payload)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                        return Err(error.into_io_error());
                    }
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected frame from dotm daemon",
                        ));
                    }
                }
            }
        })();

        let _ = reader.shutdown(Shutdown::Both);
        drop(reader);
        if stdin_pump.is_finished()
            && let Ok(Err(error)) = stdin_pump.join()
            && result.as_ref().is_ok_and(|&code| code == 0)
        {
            return Err(error);
        }
        result
    }

    pub fn decrypt(
        mut self,
        mut input: impl Read + Send,
        expected_recipient: Option<&str>,
        mut output: impl Write,
    ) -> io::Result<()> {
        write_request(
            &mut self.stream,
            Request::Decrypt {
                expected_recipient: expected_recipient.map(str::to_owned),
            },
        )?;
        let mut writer = self.stream.try_clone()?;
        let mut reader = self.stream;

        thread::scope(|scope| {
            let sender = scope.spawn(move || -> io::Result<()> {
                let mut buffer = [0u8; STREAM_CHUNK_BYTES];
                loop {
                    match input.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            if write_frame(&mut writer, FrameTag::StdinData, &buffer[..count])
                                .is_err()
                            {
                                return Ok(());
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    }
                }
                let _ = write_frame(&mut writer, FrameTag::StdinEof, &[]);
                Ok(())
            });

            let result = (|| -> io::Result<()> {
                loop {
                    let Some((tag, payload)) = read_frame_zeroizing(&mut reader, MAX_FRAME_BYTES)?
                    else {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "dotm daemon closed connection during decrypt",
                        ));
                    };
                    match tag {
                        FrameTag::StdoutData => output.write_all(&payload)?,
                        FrameTag::Exit => {
                            let exit: ExitPayload =
                                serde_json::from_slice(&payload).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            if exit.code == 0 {
                                output.flush()?;
                                return Ok(());
                            }
                            return Err(io::Error::other(format!(
                                "dotm daemon decrypt failed with exit code {}",
                                exit.code
                            )));
                        }
                        FrameTag::Error => {
                            let error: ErrorPayload =
                                serde_json::from_slice(&payload).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            return Err(error.into_io_error());
                        }
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "unexpected frame from dotm daemon",
                            ));
                        }
                    }
                }
            })();

            let _ = reader.shutdown(Shutdown::Both);
            let send_result = sender.join().expect("decrypt input sender");
            match result {
                Ok(()) => send_result,
                Err(error) => Err(error),
            }
        })
    }

    pub fn decrypt_bytes(
        self,
        ciphertext: &[u8],
        expected_recipient: Option<&str>,
    ) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut plaintext = Zeroizing::new(Vec::new());
        self.decrypt(ciphertext, expected_recipient, &mut *plaintext)?;
        Ok(plaintext)
    }

    pub fn import_read(
        mut self,
        source: import::Request,
        mut output: impl Write,
    ) -> io::Result<()> {
        let request = serde_json::to_vec(&source).map_err(io::Error::other)?;
        write_request(&mut self.stream, Request::ImportRead)?;
        for chunk in request.chunks(STREAM_CHUNK_BYTES) {
            write_frame(&mut self.stream, FrameTag::StdinData, chunk)?;
        }
        write_frame(&mut self.stream, FrameTag::StdinEof, &[])?;
        loop {
            let Some((tag, payload)) = read_frame_zeroizing(&mut self.stream, MAX_FRAME_BYTES)?
            else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "dotm.socket 在读取导入源时断开",
                ));
            };
            match tag {
                FrameTag::StdoutData => output.write_all(&payload)?,
                FrameTag::Exit => {
                    let exit: ExitPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    if exit.code == 0 {
                        return output.flush();
                    }
                    return Err(io::Error::other(format!(
                        "dotm.socket 读取导入源失败，退出码 {}",
                        exit.code
                    )));
                }
                FrameTag::Error => {
                    let error: ErrorPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    return Err(error.into_io_error());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "dotm.socket 返回了无效的导入响应",
                    ));
                }
            }
        }
    }

    pub fn check_identity(mut self, expected_recipient: &str) -> io::Result<()> {
        write_request(
            &mut self.stream,
            Request::CheckIdentity {
                expected_recipient: expected_recipient.to_owned(),
            },
        )?;
        match read_frame(&mut self.stream)? {
            Some((FrameTag::Exit, payload)) => {
                let exit: ExitPayload = serde_json::from_slice(&payload)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if exit.code == 0 {
                    Ok(())
                } else {
                    Err(io::Error::other("dotm daemon rejected system identity"))
                }
            }
            Some((FrameTag::Error, payload)) => {
                let error: ErrorPayload = serde_json::from_slice(&payload)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                Err(error.into_io_error())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "dotm daemon closed connection during identity check",
            )),
        }
    }

    pub fn seal_identity(
        mut self,
        expected_recipient: &str,
        passphrase: &SecretString,
    ) -> io::Result<Vec<u8>> {
        write_request(
            &mut self.stream,
            Request::SealIdentity {
                expected_recipient: expected_recipient.to_owned(),
                passphrase: passphrase.expose_secret().to_owned(),
            },
        )?;
        let mut output = Vec::new();
        loop {
            let Some((tag, payload)) = read_frame(&mut self.stream)? else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "dotm daemon closed connection during seal_identity",
                ));
            };
            match tag {
                FrameTag::StdoutData => output.extend_from_slice(&payload),
                FrameTag::Exit => {
                    let exit: ExitPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    if exit.code == 0 {
                        return Ok(output);
                    }
                    return Err(io::Error::other("dotm daemon failed sealing identity"));
                }
                FrameTag::Error => {
                    let error: ErrorPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    return Err(error.into_io_error());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected frame from dotm daemon",
                    ));
                }
            }
        }
    }

    pub fn init_workspace(mut self, source_dir: &Path) -> io::Result<()> {
        write_request(&mut self.stream, Request::InitWorkspace)?;
        let mut writer = self.stream.try_clone()?;
        let mut frame_writer = FrameStreamWriter(&mut writer);
        super::init::write_workspace_tar(source_dir, &mut frame_writer)?;
        frame_writer.flush()?;
        write_frame(&mut writer, FrameTag::StdinEof, &[])?;
        drop(writer);
        match read_frame(&mut self.stream)? {
            Some((FrameTag::Exit, payload)) => {
                let exit: ExitPayload = serde_json::from_slice(&payload)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if exit.code == 0 {
                    Ok(())
                } else {
                    Err(io::Error::other("dotm daemon init workspace failed"))
                }
            }
            Some((FrameTag::Error, payload)) => {
                let error: ErrorPayload = serde_json::from_slice(&payload)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                Err(error.into_io_error())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "dotm daemon closed connection during init workspace",
            )),
        }
    }

    pub fn install_identity(
        mut self,
        raw_key: &[u8],
        expected_recipient: Option<&str>,
    ) -> io::Result<String> {
        write_request(
            &mut self.stream,
            Request::InstallIdentity {
                expected_recipient: expected_recipient.map(str::to_owned),
            },
        )?;
        for chunk in raw_key.chunks(STREAM_CHUNK_BYTES) {
            write_frame(&mut self.stream, FrameTag::StdinData, chunk)?;
        }
        write_frame(&mut self.stream, FrameTag::StdinEof, &[])?;
        let mut recipient = Vec::new();
        loop {
            match read_frame(&mut self.stream)? {
                Some((FrameTag::StdoutData, payload)) => recipient.extend_from_slice(&payload),
                Some((FrameTag::Exit, payload)) => {
                    let exit: ExitPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    if exit.code == 0 {
                        return String::from_utf8(recipient)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
                    }
                    return Err(io::Error::other("dotm daemon install identity failed"));
                }
                Some((FrameTag::Error, payload)) => {
                    let error: ErrorPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    return Err(error.into_io_error());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "dotm daemon closed connection during install identity",
                    ));
                }
            }
        }
    }

    pub fn config_update(mut self, key: &str, value: Option<&str>) -> Result<(), config::Error> {
        write_request(
            &mut self.stream,
            Request::ConfigUpdate {
                key: key.to_owned(),
                value: value.map(str::to_owned),
            },
        )
        .map_err(config::Error::Io)?;
        match read_frame(&mut self.stream).map_err(config::Error::Io)? {
            Some((FrameTag::Exit, payload)) => {
                let exit: ExitPayload = serde_json::from_slice(&payload).map_err(|error| {
                    config::Error::Io(io::Error::new(io::ErrorKind::InvalidData, error))
                })?;
                if exit.code == 0 {
                    Ok(())
                } else {
                    Err(config::Error::Io(io::Error::other(
                        "dotm daemon config update failed",
                    )))
                }
            }
            Some((FrameTag::Error, payload)) => {
                let error: ErrorPayload = serde_json::from_slice(&payload).map_err(|error| {
                    config::Error::Io(io::Error::new(io::ErrorKind::InvalidData, error))
                })?;
                Err(match error.exit_code {
                    Some(code) => config::Error::Daemon {
                        code,
                        message: error.message,
                    },
                    None => config::Error::Io(error.into_io_error()),
                })
            }
            _ => Err(config::Error::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "dotm daemon closed connection during config update",
            ))),
        }
    }

    pub fn build_image(
        mut self,
        request: BuildImageRequest,
        mut input: impl Read + Send,
        mut stderr: impl Write,
    ) -> io::Result<(ImageReadyPayload, File)> {
        write_request(&mut self.stream, Request::BuildImage(request))?;
        let mut writer = self.stream.try_clone()?;
        let mut reader = self.stream;

        thread::scope(|scope| {
            let sender = scope.spawn(move || -> io::Result<()> {
                let mut buffer = Zeroizing::new(vec![0u8; STREAM_CHUNK_BYTES]);
                loop {
                    match input.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            if write_frame(&mut writer, FrameTag::StdinData, &buffer[..count])
                                .is_err()
                            {
                                return Ok(());
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    }
                }
                let _ = write_frame(&mut writer, FrameTag::StdinEof, &[]);
                Ok(())
            });

            let result = (|| -> io::Result<(ImageReadyPayload, File)> {
                let mut ready: Option<(ImageReadyPayload, File)> = None;
                loop {
                    let Some((tag, payload)) = read_frame(&mut reader)? else {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "dotm daemon closed connection during build-image",
                        ));
                    };
                    match tag {
                        FrameTag::StderrData => {
                            stderr.write_all(&payload)?;
                            stderr.flush()?;
                        }
                        FrameTag::ImageReady => {
                            if ready.is_some() {
                                return Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "dotm daemon sent duplicate image_ready frame",
                                ));
                            }
                            let info: ImageReadyPayload = serde_json::from_slice(&payload)
                                .map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            let fd = recv_fd(&reader)?;
                            ready = Some((info, File::from(fd)));
                        }
                        FrameTag::Exit => {
                            let exit: ExitPayload =
                                serde_json::from_slice(&payload).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            if exit.code == 0 {
                                return ready.ok_or_else(|| {
                                    io::Error::new(
                                        io::ErrorKind::UnexpectedEof,
                                        "dotm daemon exited without transferring disk image",
                                    )
                                });
                            }
                            return Err(io::Error::other(format!(
                                "dotm daemon build-image failed with exit code {}",
                                exit.code
                            )));
                        }
                        FrameTag::Error => {
                            let error: ErrorPayload =
                                serde_json::from_slice(&payload).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            if error.message.contains("unknown variant `build_image`") {
                                return Err(io::Error::new(
                                    io::ErrorKind::Unsupported,
                                    "本机 dotm.service 版本过旧，不支持 build-image；请等待其空闲退出或重启 dotm.service 后重试",
                                ));
                            }
                            return Err(error.into_io_error());
                        }
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "unexpected frame from dotm daemon",
                            ));
                        }
                    }
                }
            })();

            let _ = reader.shutdown(Shutdown::Both);
            let send_result = sender.join().expect("build-image input sender");
            match result {
                Ok(image) => {
                    send_result?;
                    Ok(image)
                }
                Err(error) => Err(error),
            }
        })
    }
}

pub struct TargetSession {
    reader: UnixStream,
    writer: Option<UnixStream>,
    buffered_stdout: Vec<u8>,
    exit_code: Option<u8>,
}

impl TargetSession {
    pub fn write_stdin(&mut self, bytes: &[u8]) -> io::Result<()> {
        let writer = self.writer.as_mut().expect("stdin still open");
        for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
            write_frame(writer, FrameTag::StdinData, chunk)?;
        }
        Ok(())
    }

    pub fn put_back_stdout(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            let mut combined = Vec::with_capacity(bytes.len() + self.buffered_stdout.len());
            combined.extend_from_slice(bytes);
            combined.extend_from_slice(&self.buffered_stdout);
            self.buffered_stdout = combined;
        }
    }

    /// Read one newline-terminated stdout line while forwarding any interleaved stderr live.
    pub fn read_stdout_line(&mut self, stderr: &mut impl Write) -> io::Result<Option<String>> {
        loop {
            if let Some(position) = self.buffered_stdout.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.buffered_stdout.drain(..=position).collect();
                let text = String::from_utf8(line)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                return Ok(Some(text));
            }
            if self.exit_code.is_some() {
                return Ok(None);
            }
            let Some((tag, payload)) = read_frame(&mut self.reader)? else {
                return Ok(None);
            };
            match tag {
                FrameTag::StdoutData => self.buffered_stdout.extend_from_slice(&payload),
                FrameTag::StderrData => {
                    stderr.write_all(&payload)?;
                    stderr.flush()?;
                }
                FrameTag::Exit => {
                    let exit: ExitPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    self.exit_code = Some(exit.code);
                    return Ok(None);
                }
                FrameTag::Error => {
                    let error: ErrorPayload = serde_json::from_slice(&payload)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    return Err(error.into_io_error());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected frame from dotm daemon",
                    ));
                }
            }
        }
    }

    pub fn finish(
        mut self,
        stdin_payload: Option<Vec<u8>>,
        stdout: &mut impl Write,
        stderr: &mut impl Write,
    ) -> io::Result<(u8, bool)> {
        let mut writer = self.writer.take();
        let mut reported = false;

        if !self.buffered_stdout.is_empty() {
            stdout.write_all(&self.buffered_stdout)?;
            stdout.flush()?;
            self.buffered_stdout.clear();
            reported = true;
        }
        if let Some(code) = self.exit_code {
            return Ok((code, reported));
        }

        let mut reader = self.reader;
        thread::scope(|scope| {
            let sender = scope.spawn(move || -> io::Result<()> {
                if let Some(mut writer) = writer.take() {
                    if let Some(bytes) = stdin_payload {
                        for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
                            if write_frame(&mut writer, FrameTag::StdinData, chunk).is_err() {
                                return Ok(());
                            }
                        }
                    }
                    let _ = write_frame(&mut writer, FrameTag::StdinEof, &[]);
                }
                Ok(())
            });

            let result = (|| -> io::Result<(u8, bool)> {
                loop {
                    let Some((tag, payload)) = read_frame(&mut reader)? else {
                        return Ok((1, reported));
                    };
                    match tag {
                        FrameTag::StdoutData => {
                            if !payload.is_empty() {
                                stdout.write_all(&payload)?;
                                stdout.flush()?;
                                reported = true;
                            }
                        }
                        FrameTag::StderrData => {
                            stderr.write_all(&payload)?;
                            stderr.flush()?;
                        }
                        FrameTag::Exit => {
                            let exit: ExitPayload =
                                serde_json::from_slice(&payload).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            return Ok((exit.code, reported));
                        }
                        FrameTag::Error => {
                            let error: ErrorPayload =
                                serde_json::from_slice(&payload).map_err(|error| {
                                    io::Error::new(io::ErrorKind::InvalidData, error)
                                })?;
                            return Err(error.into_io_error());
                        }
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "unexpected frame from dotm daemon",
                            ));
                        }
                    }
                }
            })();

            let _ = reader.shutdown(Shutdown::Both);
            let send_result = sender.join().expect("daemon target stdin writer");
            match result {
                Ok((code, reported)) => {
                    if code == 0 {
                        send_result?;
                    }
                    Ok((code, reported))
                }
                Err(error) => Err(error),
            }
        })
    }
}

pub fn try_decrypt_to_writer(
    input: impl Read + Send,
    expected_recipient: Option<&str>,
    output: impl Write,
) -> io::Result<bool> {
    let Some(client) = Client::connect()? else {
        return Ok(false);
    };
    client.decrypt(input, expected_recipient, output)?;
    Ok(true)
}

pub fn try_decrypt_bytes(
    ciphertext: &[u8],
    expected_recipient: Option<&str>,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let Some(client) = Client::connect()? else {
        return Ok(None);
    };
    client
        .decrypt_bytes(ciphertext, expected_recipient)
        .map(Some)
}

pub fn try_check_identity(expected_recipient: &str) -> io::Result<bool> {
    let Some(client) = Client::connect()? else {
        return Ok(false);
    };
    client.check_identity(expected_recipient)?;
    Ok(true)
}

pub fn try_seal_identity(
    expected_recipient: &str,
    passphrase: &SecretString,
) -> io::Result<Option<Vec<u8>>> {
    let Some(client) = Client::connect()? else {
        return Ok(None);
    };
    client
        .seal_identity(expected_recipient, passphrase)
        .map(Some)
}

pub fn try_config_update(key: &str, value: Option<&str>) -> Result<bool, config::Error> {
    if !config::ConfigPaths::is_machine_key(key) {
        return Ok(false);
    }
    let Some(client) = Client::connect().map_err(config::Error::Io)? else {
        return Ok(false);
    };
    client.config_update(key, value)?;
    Ok(true)
}

pub fn try_init_workspace(source_dir: &Path) -> io::Result<bool> {
    let Some(client) = Client::connect()? else {
        return Ok(false);
    };
    client.init_workspace(source_dir)?;
    Ok(true)
}

pub fn try_install_identity(
    raw_key: &[u8],
    expected_recipient: Option<&str>,
) -> io::Result<Option<String>> {
    let Some(client) = Client::connect()? else {
        return Ok(None);
    };
    client
        .install_identity(raw_key, expected_recipient)
        .map(Some)
}

struct FrameStreamWriter<'a>(&'a mut UnixStream);

impl Write for FrameStreamWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len().min(STREAM_CHUNK_BYTES);
        if len > 0 {
            write_frame(self.0, FrameTag::StdinData, &buf[..len])?;
        }
        Ok(len)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
