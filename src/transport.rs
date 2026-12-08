//! The shared request stream for local privilege changes and SSH target processes.

use std::io::{BufRead, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bundle::{self, BundleError, VerifiedBundle};

pub mod ssh;

const STANDARD_FRAME_VERSION: u32 = 1;
// A receiver that lacks preview support must reject this before applying anything.
const APPLY_PLAN_FRAME_VERSION: u32 = 2;

#[derive(Deserialize, Serialize)]
struct Header<'a> {
    frame_version: u32,
    expect_sha256: std::borrow::Cow<'a, str>,
    bundle_size: u64,
    delete_decisions: Vec<Value>,
}

pub struct Request {
    pub sha256: String,
    pub bundle: VerifiedBundle,
    pub show_apply_plan: bool,
}

pub fn receive(mut input: impl BufRead) -> Result<Request, BundleError> {
    let invalid = |message: &str| BundleError::Invalid(format!("stdin: {message}"));
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(invalid("missing newline after the control frame"));
    }
    let header: Header<'_> = serde_json::from_slice(&line)
        .map_err(|error| BundleError::Invalid(format!("stdin control frame: {error}")))?;
    let show_apply_plan = match header.frame_version {
        STANDARD_FRAME_VERSION => false,
        APPLY_PLAN_FRAME_VERSION => true,
        _ => return Err(invalid("unsupported frame_version")),
    };
    if !bundle::is_sha256(&header.expect_sha256) {
        return Err(invalid(
            "expect_sha256 must be 64 lowercase hexadecimal characters",
        ));
    }
    if !header.delete_decisions.is_empty() {
        return Err(invalid(
            "deletion decisions are not supported by this target",
        ));
    }
    let mut bytes = Vec::new();
    let mut payload = input.by_ref().take(header.bundle_size);
    payload.read_to_end(&mut bytes)?;
    if payload.limit() != 0 {
        return Err(invalid("truncated bundle payload"));
    }
    if !input.fill_buf()?.is_empty() {
        return Err(invalid("trailing bytes after the bundle payload"));
    }
    let bundle = bundle::read_verified(&bytes, &header.expect_sha256)?;
    Ok(Request {
        sha256: header.expect_sha256.into_owned(),
        bundle,
        show_apply_plan,
    })
}

pub fn send(output: impl Write, bytes: &[u8], sha256: &str) -> std::io::Result<()> {
    send_request(output, bytes, sha256, false)
}

pub fn send_request(
    mut output: impl Write,
    bytes: &[u8],
    sha256: &str,
    show_apply_plan: bool,
) -> std::io::Result<()> {
    serde_json::to_writer(
        &mut output,
        &Header {
            frame_version: if show_apply_plan {
                APPLY_PLAN_FRAME_VERSION
            } else {
                STANDARD_FRAME_VERSION
            },
            expect_sha256: sha256.into(),
            bundle_size: bytes.len() as u64,
            delete_decisions: Vec::new(),
        },
    )?;
    output.write_all(b"\n")?;
    output.write_all(bytes)
}
