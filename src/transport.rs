//! The shared request stream for local privilege changes and SSH target processes.

use std::io::{BufRead, Read, Write};

use crate::target::withdrawal::{Confirmation, Decisions};
use serde::{Deserialize, Serialize};

use crate::bundle::{self, BundleError, VerifiedBundle};

pub mod ssh;

const STANDARD_FRAME_VERSION: u32 = 1;
// A receiver that lacks preview support must reject this before applying anything.
const APPLY_PLAN_FRAME_VERSION: u32 = 2;
// Interactive local sudo can preview and execute with one authentication.
const WITHDRAWAL_PREFLIGHT_FRAME_VERSION: u32 = 3;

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
    pub show_apply_plan: bool,
    pub withdrawal_preflight: bool,
    pub decisions: Decisions,
}

pub fn receive(input: impl BufRead) -> Result<Request, BundleError> {
    receive_initial(input, false)
}

pub fn receive_initial(mut input: impl BufRead, apply: bool) -> Result<Request, BundleError> {
    let invalid = |message: &str| BundleError::Invalid(format!("stdin: {message}"));
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(invalid("missing newline after the control frame"));
    }
    let header: Header<'_, Vec<Confirmation>> = serde_json::from_slice(&line)
        .map_err(|error| BundleError::Invalid(format!("stdin control frame: {error}")))?;
    let withdrawal_preflight = header.frame_version == WITHDRAWAL_PREFLIGHT_FRAME_VERSION && apply;
    if !withdrawal_preflight
        && !matches!(
            header.frame_version,
            STANDARD_FRAME_VERSION | APPLY_PLAN_FRAME_VERSION
        )
    {
        return Err(invalid("unsupported frame_version"));
    }
    let show_apply_plan = header.frame_version == APPLY_PLAN_FRAME_VERSION;
    if !bundle::is_sha256(&header.expect_sha256) {
        return Err(invalid(
            "expect_sha256 must be 64 lowercase hexadecimal characters",
        ));
    }
    if withdrawal_preflight && !header.delete_decisions.is_empty() {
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
    if !withdrawal_preflight && !input.fill_buf()?.is_empty() {
        return Err(invalid("trailing bytes after the bundle payload"));
    }
    let bundle = bundle::read_verified(&bytes, &header.expect_sha256)?;
    Ok(Request {
        sha256: header.expect_sha256.into_owned(),
        bundle,
        show_apply_plan,
        withdrawal_preflight,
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
        APPLY_PLAN_FRAME_VERSION
    } else {
        STANDARD_FRAME_VERSION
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
    send_frame(
        output,
        bytes,
        sha256,
        WITHDRAWAL_PREFLIGHT_FRAME_VERSION,
        &[],
    )
}

fn send_frame(
    mut output: impl Write,
    bytes: &[u8],
    sha256: &str,
    frame_version: u32,
    decisions: &[Confirmation],
) -> std::io::Result<()> {
    serde_json::to_writer(
        &mut output,
        &Header {
            frame_version,
            expect_sha256: sha256.into(),
            bundle_size: bytes.len() as u64,
            delete_decisions: decisions,
        },
    )?;
    output.write_all(b"\n")?;
    output.write_all(bytes)
}
