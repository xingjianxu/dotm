use std::io::{self, IoSlice, IoSliceMut, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

use nix::cmsg_space;
use nix::errno::Errno;
use nix::sys::socket::{ControlMessage, ControlMessageOwned, MsgFlags, recvmsg, sendmsg};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

pub const DEFAULT_SOCKET_PATH: &str = "/run/dotm/dotm.sock";
pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const STREAM_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_BUILD_IMAGE_HEADER_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_BUILD_IMAGE_BUNDLE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_BUILD_IMAGE_REPOSITORY_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_BUILD_IMAGE_IDENTITY_BYTES: usize = 1024 * 1024;
pub const MAX_BUILD_IMAGE_INITIAL_PASSWORD_BYTES: usize = 4096;
const FD_SENTINEL: u8 = b'F';

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameTag {
    Request = 1,
    StdinData = 2,
    StdinEof = 3,
    DiskLayout = 4,
    DiskDecision = 5,
    StdoutData = 16,
    StderrData = 17,
    Exit = 18,
    Error = 19,
    ImageReady = 20,
    DiskConfirmation = 21,
}

impl FrameTag {
    fn from_byte(byte: u8) -> io::Result<Self> {
        match byte {
            1 => Ok(Self::Request),
            2 => Ok(Self::StdinData),
            3 => Ok(Self::StdinEof),
            4 => Ok(Self::DiskLayout),
            5 => Ok(Self::DiskDecision),
            16 => Ok(Self::StdoutData),
            17 => Ok(Self::StderrData),
            18 => Ok(Self::Exit),
            19 => Ok(Self::Error),
            20 => Ok(Self::ImageReady),
            21 => Ok(Self::DiskConfirmation),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown daemon frame tag {byte}"),
            )),
        }
    }
}

pub fn write_frame(writer: &mut impl Write, tag: FrameTag, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon frame exceeds maximum size",
        ));
    }
    let mut header = [0u8; 5];
    header[0] = tag as u8;
    header[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    writer.write_all(&header)?;
    if !payload.is_empty() {
        writer.write_all(payload)?;
    }
    writer.flush()
}

pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<(FrameTag, Vec<u8>)>> {
    read_frame_inner(reader, MAX_FRAME_BYTES)
}

pub fn read_frame_zeroizing(
    reader: &mut impl Read,
    limit: usize,
) -> io::Result<Option<(FrameTag, Zeroizing<Vec<u8>>)>> {
    read_frame_inner(reader, limit)
        .map(|frame| frame.map(|(tag, bytes)| (tag, Zeroizing::new(bytes))))
}

fn read_frame_inner(
    reader: &mut impl Read,
    limit: usize,
) -> io::Result<Option<(FrameTag, Vec<u8>)>> {
    let mut first = [0u8; 1];
    loop {
        match reader.read(&mut first) {
            Ok(0) => return Ok(None),
            Ok(1) => break,
            Ok(_) => unreachable!(),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    let tag = FrameTag::from_byte(first[0])?;
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes)?;
    let length = u32::from_be_bytes(len_bytes) as usize;
    if length > limit.min(MAX_FRAME_BYTES) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon frame exceeds size limit",
        ));
    }
    let mut payload = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut payload)?;
    }
    Ok(Some((tag, payload)))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub version: u8,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetRequest {
    pub apply: bool,
    pub json: bool,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub verbose: bool,
    #[serde(default)]
    pub output_width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icons: Option<String>,
    #[serde(default)]
    pub host_probe: bool,
    #[serde(default)]
    pub withdrawal_preflight: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildImageIdentitySource {
    None,
    System,
    ProvidedInStream,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildImageRequest {
    pub host: String,
    pub channel: String,
    #[serde(default)]
    pub cli_mirror: Option<String>,
    #[serde(default)]
    pub host_mirror: Option<String>,
    pub bundle_sha256: String,
    #[serde(default)]
    pub age_recipient: Option<String>,
    pub identity_source: BuildImageIdentitySource,
    #[serde(default)]
    pub has_initial_password: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageReadyPayload {
    pub summary: serde_json::Value,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Target(TargetRequest),
    Inspect(crate::target::inspect::InspectRequest),
    SyncRead {
        #[serde(default)]
        host_probe: bool,
    },
    Decrypt {
        #[serde(default)]
        expected_recipient: Option<String>,
    },
    CheckIdentity {
        expected_recipient: String,
    },
    SealIdentity {
        expected_recipient: String,
        passphrase: String,
    },
    ConfigUpdate {
        key: String,
        value: Option<String>,
    },
    BuildImage(BuildImageRequest),
    ImportRead,
    DiskProvision,
    InitWorkspace,
    InstallIdentity {
        #[serde(default)]
        expected_recipient: Option<String>,
    },
}

impl Drop for Request {
    fn drop(&mut self) {
        if let Self::SealIdentity { passphrase, .. } = self {
            passphrase.zeroize();
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitPayload {
    pub code: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKindWire {
    PermissionDenied,
    NotFound,
    InvalidData,
    InvalidInput,
    AlreadyExists,
    BrokenPipe,
    Interrupted,
    Other,
}

impl From<io::ErrorKind> for ErrorKindWire {
    fn from(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::PermissionDenied => Self::PermissionDenied,
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::InvalidData => Self::InvalidData,
            io::ErrorKind::InvalidInput => Self::InvalidInput,
            io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            io::ErrorKind::BrokenPipe => Self::BrokenPipe,
            io::ErrorKind::Interrupted => Self::Interrupted,
            _ => Self::Other,
        }
    }
}

impl From<ErrorKindWire> for io::ErrorKind {
    fn from(kind: ErrorKindWire) -> Self {
        match kind {
            ErrorKindWire::PermissionDenied => Self::PermissionDenied,
            ErrorKindWire::NotFound => Self::NotFound,
            ErrorKindWire::InvalidData => Self::InvalidData,
            ErrorKindWire::InvalidInput => Self::InvalidInput,
            ErrorKindWire::AlreadyExists => Self::AlreadyExists,
            ErrorKindWire::BrokenPipe => Self::BrokenPipe,
            ErrorKindWire::Interrupted => Self::Interrupted,
            ErrorKindWire::Other => Self::Other,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorPayload {
    pub kind: ErrorKindWire,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u8>,
}

impl ErrorPayload {
    pub fn from_io(error: &io::Error) -> Self {
        Self {
            kind: error.kind().into(),
            message: error.to_string(),
            exit_code: None,
        }
    }

    pub fn into_io_error(self) -> io::Error {
        io::Error::new(self.kind.into(), self.message)
    }
}

pub fn write_request(writer: &mut impl Write, request: Request) -> io::Result<()> {
    let payload = Zeroizing::new(
        serde_json::to_vec(&Envelope {
            version: PROTOCOL_VERSION,
            request,
        })
        .map_err(io::Error::other)?,
    );
    write_frame(writer, FrameTag::Request, &payload)
}

pub fn write_exit(writer: &mut impl Write, code: u8) -> io::Result<()> {
    let payload = serde_json::to_vec(&ExitPayload { code }).map_err(io::Error::other)?;
    write_frame(writer, FrameTag::Exit, &payload)
}

pub fn write_error(writer: &mut impl Write, payload: &ErrorPayload) -> io::Result<()> {
    let bytes = serde_json::to_vec(payload).map_err(io::Error::other)?;
    write_frame(writer, FrameTag::Error, &bytes)
}

pub fn write_image_ready(writer: &mut impl Write, payload: &ImageReadyPayload) -> io::Result<()> {
    let bytes = serde_json::to_vec(payload).map_err(io::Error::other)?;
    write_frame(writer, FrameTag::ImageReady, &bytes)
}

pub fn send_fd(stream: &UnixStream, fd: BorrowedFd<'_>) -> io::Result<()> {
    let byte = [FD_SENTINEL];
    let iov = [IoSlice::new(&byte)];
    let raw = [fd.as_raw_fd()];
    let cmsg = [ControlMessage::ScmRights(&raw)];
    loop {
        match sendmsg::<()>(stream.as_raw_fd(), &iov, &cmsg, MsgFlags::empty(), None) {
            Ok(1) => return Ok(()),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to send image file descriptor over daemon socket",
                ));
            }
            Ok(n) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected byte count {n} while sending image file descriptor"),
                ));
            }
            Err(Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

pub fn recv_fd(stream: &UnixStream) -> io::Result<OwnedFd> {
    let mut byte = [0u8; 1];
    let mut iov = [IoSliceMut::new(&mut byte)];
    let mut cmsg_buffer = cmsg_space!([RawFd; 1]);
    let message = loop {
        match recvmsg::<()>(
            stream.as_raw_fd(),
            &mut iov,
            Some(&mut cmsg_buffer),
            MsgFlags::MSG_CMSG_CLOEXEC,
        ) {
            Ok(message) => break message,
            Err(Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    };
    let mut received: Option<OwnedFd> = None;
    let mut extra = false;
    let cmsgs = message.cmsgs().map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid control message while transferring image file descriptor: {error}"),
        )
    })?;
    for cmsg in cmsgs {
        if let ControlMessageOwned::ScmRights(fds) = cmsg {
            for raw_fd in fds {
                // SAFETY: kernel transferred ownership of each descriptor via SCM_RIGHTS.
                let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
                if received.is_none() {
                    received = Some(owned);
                } else {
                    extra = true;
                    drop(owned);
                }
            }
        }
    }
    if message.flags.contains(MsgFlags::MSG_CTRUNC) || extra {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon sent unexpected control message while transferring image file descriptor",
        ));
    }
    if message.bytes != 1 || byte[0] != FD_SENTINEL {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "daemon did not send image file descriptor sentinel",
        ));
    }
    received.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon did not attach image file descriptor",
        )
    })
}
