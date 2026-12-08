//! The shared request stream for local privilege changes and SSH target processes.

use std::io::{BufRead, Read, Write};

use crate::target::withdrawal::{Confirmation, Decisions};
use serde::{Deserialize, Serialize};

use crate::bundle::{self, BundleError, VerifiedBundle};

pub mod ssh;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    Standard = 1,
    ApplyPlan = 2,
    LocalWithdrawalPreflight = 3,
    WithdrawalPreview = 4,
}

#[derive(Deserialize, Serialize)]
struct Header<'a, T> {
    frame_version: u32,
    expect_sha256: std::borrow::Cow<'a, str>,
    bundle_size: u64,
    delete_decisions: T,
}

pub struct Request {
    pub sha256: String,
    pub bundle: VerifiedBundle,
    pub frame: Frame,
    pub decisions: Decisions,
}

pub fn receive(mut input: impl BufRead, allowed: &[Frame]) -> Result<Request, BundleError> {
    let invalid = |message: &str| BundleError::Invalid(format!("stdin: {message}"));
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(invalid("missing newline after the control frame"));
    }
    let header: Header<'_, Vec<Confirmation>> = serde_json::from_slice(&line)
        .map_err(|error| BundleError::Invalid(format!("stdin control frame: {error}")))?;
    let frame = allowed
        .iter()
        .copied()
        .find(|frame| *frame as u32 == header.frame_version)
        .ok_or_else(|| invalid("unsupported frame_version"))?;
    if !bundle::is_sha256(&header.expect_sha256) {
        return Err(invalid(
            "expect_sha256 must be 64 lowercase hexadecimal characters",
        ));
    }
    if matches!(
        frame,
        Frame::LocalWithdrawalPreflight | Frame::WithdrawalPreview
    ) && !header.delete_decisions.is_empty()
    {
        return Err(invalid(
            "withdrawal preflight does not accept deletion decisions",
        ));
    }
    let decisions =
        Decisions::for_bundle(&header.expect_sha256, header.delete_decisions).map_err(invalid)?;
    let mut bytes = Vec::new();
    let mut payload = input.by_ref().take(header.bundle_size);
    payload.read_to_end(&mut bytes)?;
    if payload.limit() != 0 {
        return Err(invalid("truncated bundle payload"));
    }
    if frame != Frame::LocalWithdrawalPreflight && !input.fill_buf()?.is_empty() {
        return Err(invalid("trailing bytes after the bundle payload"));
    }
    let bundle = bundle::read_verified(&bytes, &header.expect_sha256)?;
    Ok(Request {
        sha256: header.expect_sha256.into_owned(),
        bundle,
        frame,
        decisions,
    })
}

pub fn send(output: impl Write, bytes: &[u8], sha256: &str) -> std::io::Result<()> {
    send_request(output, bytes, sha256, false)
}

pub fn send_request(
    output: impl Write,
    bytes: &[u8],
    sha256: &str,
    show_apply_plan: bool,
) -> std::io::Result<()> {
    send_with_decisions(output, bytes, sha256, show_apply_plan, None)
}

pub fn send_with_decisions(
    output: impl Write,
    bytes: &[u8],
    sha256: &str,
    show_apply_plan: bool,
    decisions: Option<&Decisions>,
) -> std::io::Result<()> {
    if decisions.is_some_and(|decisions| decisions.bundle_sha256() != sha256) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "deletion decisions belong to a different bundle",
        ));
    }
    let frame_version = if show_apply_plan {
        Frame::ApplyPlan
    } else {
        Frame::Standard
    };
    send_frame(
        output,
        bytes,
        sha256,
        frame_version,
        decisions.map_or(&[], Decisions::entries),
    )
}

pub fn send_withdrawal_preflight(
    output: impl Write,
    bytes: &[u8],
    sha256: &str,
) -> std::io::Result<()> {
    send_frame(output, bytes, sha256, Frame::LocalWithdrawalPreflight, &[])
}

pub fn send_withdrawal_preview(
    output: impl Write,
    bytes: &[u8],
    sha256: &str,
) -> std::io::Result<()> {
    send_frame(output, bytes, sha256, Frame::WithdrawalPreview, &[])
}

fn send_frame(
    mut output: impl Write,
    bytes: &[u8],
    sha256: &str,
    frame: Frame,
    decisions: &[Confirmation],
) -> std::io::Result<()> {
    serde_json::to_writer(
        &mut output,
        &Header {
            frame_version: frame as u32,
            expect_sha256: sha256.into(),
            bundle_size: bytes.len() as u64,
            delete_decisions: decisions,
        },
    )?;
    output.write_all(b"\n")?;
    output.write_all(bytes)
}
