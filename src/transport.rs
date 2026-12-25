//! The shared request stream for local privilege changes and SSH target processes.

use std::io::{BufRead, Read, Write};

use crate::target::RemountPolicy;
use crate::target::withdrawal::{Confirmation, Decisions};
use serde::{Deserialize, Serialize};

use crate::bundle::{self, BundleError, VerifiedBundle};

pub mod ssh;

pub const MAX_CONTROL_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_BUNDLE_BYTES: u64 = crate::bundle::MAX_BUNDLE_BYTES as u64;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remount: Option<RemountPolicy>,
}

pub struct Request {
    pub sha256: String,
    pub bundle: VerifiedBundle,
    pub frame: Frame,
    pub decisions: Decisions,
    pub install_id: Option<String>,
    pub remount: Option<RemountPolicy>,
}

pub fn receive(input: impl BufRead, allowed: &[Frame]) -> Result<Request, BundleError> {
    receive_with_limits(
        input,
        allowed,
        MAX_CONTROL_FRAME_BYTES,
        MAX_BUNDLE_BYTES,
        false,
    )
}

pub fn receive_install(input: impl BufRead) -> Result<Request, BundleError> {
    receive_with_limits(
        input,
        &[Frame::Standard],
        MAX_CONTROL_FRAME_BYTES,
        MAX_BUNDLE_BYTES,
        true,
    )
}

fn receive_with_limits(
    mut input: impl BufRead,
    allowed: &[Frame],
    max_control_bytes: usize,
    max_bundle_bytes: u64,
    install: bool,
) -> Result<Request, BundleError> {
    let invalid = |message: &str| BundleError::Invalid(format!("stdin: {message}"));
    let mut line = Vec::new();
    input
        .by_ref()
        .take((max_control_bytes + 1) as u64)
        .read_until(b'\n', &mut line)?;
    let has_newline = line.last() == Some(&b'\n');
    if has_newline {
        line.pop();
    }
    if line.len() > max_control_bytes {
        return Err(invalid("control frame exceeds maximum size"));
    }
    if !has_newline {
        return Err(invalid("missing newline after the control frame"));
    }
    let header: Header<'_, Vec<Confirmation>> = serde_json::from_slice(&line)
        .map_err(|error| BundleError::Invalid(format!("stdin control frame: {error}")))?;
    let frame = allowed
        .iter()
        .copied()
        .find(|frame| *frame as u32 == header.frame_version)
        .ok_or_else(|| invalid("unsupported frame_version"))?;
    match &header.install_id {
        Some(id) if install && valid_install_id(id) && header.delete_decisions.is_empty() => {}
        _ if install => {
            return Err(invalid(
                "installation requires a 32-digit lowercase hexadecimal install_id and no deletion decisions",
            ));
        }
        Some(_) => return Err(invalid("install_id is only accepted by installation mode")),
        None => {}
    }
    if header.bundle_size > max_bundle_bytes {
        return Err(invalid("bundle_size exceeds maximum allowed size"));
    }
    if !bundle::is_sha256(&header.expect_sha256) {
        return Err(invalid(
            "expect_sha256 must be 64 lowercase hexadecimal characters",
        ));
    }
    if install && header.remount.is_some() {
        return Err(invalid("installation mode does not accept remount policy"));
    }
    if matches!(
        frame,
        Frame::LocalWithdrawalPreflight | Frame::WithdrawalPreview
    ) && (!header.delete_decisions.is_empty() || header.remount.is_some())
    {
        return Err(invalid(
            "withdrawal preflight does not accept deletion decisions or remount policy",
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
        install_id: header.install_id,
        remount: header.remount,
    })
}

pub(crate) fn valid_install_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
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
    send_with_options(output, bytes, sha256, show_apply_plan, decisions, None)
}

pub fn send_with_options(
    output: impl Write,
    bytes: &[u8],
    sha256: &str,
    show_apply_plan: bool,
    decisions: Option<&Decisions>,
    remount: Option<&RemountPolicy>,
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
        remount,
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
        Frame::LocalWithdrawalPreflight,
        &[],
        None,
    )
}

pub fn send_withdrawal_preview(
    output: impl Write,
    bytes: &[u8],
    sha256: &str,
) -> std::io::Result<()> {
    send_frame(output, bytes, sha256, Frame::WithdrawalPreview, &[], None)
}

fn send_frame(
    mut output: impl Write,
    bytes: &[u8],
    sha256: &str,
    frame: Frame,
    decisions: &[Confirmation],
    remount: Option<&RemountPolicy>,
) -> std::io::Result<()> {
    serde_json::to_writer(
        &mut output,
        &Header {
            frame_version: frame as u32,
            expect_sha256: sha256.into(),
            bundle_size: bytes.len() as u64,
            delete_decisions: decisions,
            install_id: None,
            remount: remount.cloned(),
        },
    )?;
    output.write_all(b"\n")?;
    output.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_overlong_control_frames_with_or_without_newline() {
        for input in [b"abcde\n".as_slice(), b"abcde"] {
            assert!(matches!(
                receive_with_limits(input, &[Frame::Standard], 4, 8, false),
                Err(BundleError::Invalid(message)) if message.contains("control frame exceeds maximum size")
            ));
        }
        assert!(matches!(
            receive_with_limits(b"abcd".as_slice(), &[Frame::Standard], 4, 8, false),
            Err(BundleError::Invalid(message)) if message.contains("missing newline")
        ));
        assert!(matches!(
            receive_with_limits(b"abcd\n".as_slice(), &[Frame::Standard], 4, 8, false),
            Err(BundleError::Invalid(message)) if message.starts_with("stdin control frame:")
        ));
    }

    #[test]
    fn rejects_oversized_payload_before_reading_it() {
        let mut input = Vec::new();
        send(&mut input, b"abc", &bundle::sha256(b"abc")).unwrap();
        let mut input = input.as_slice();
        assert!(matches!(
            receive_with_limits(&mut input, &[Frame::Standard], 256, 2, false),
            Err(BundleError::Invalid(message)) if message.contains("bundle_size exceeds maximum allowed size")
        ));
        assert_eq!(input, b"abc");
    }

    #[test]
    fn rejects_remount_policy_in_preflight_and_install_frames() {
        let mut input = Vec::new();
        serde_json::to_writer(
            &mut input,
            &Header {
                frame_version: Frame::WithdrawalPreview as u32,
                expect_sha256: bundle::sha256(b"").into(),
                bundle_size: 0,
                delete_decisions: &[] as &[Confirmation],
                install_id: None,
                remount: Some(RemountPolicy::Always),
            },
        )
        .unwrap();
        input.push(b'\n');
        assert!(matches!(
            receive_with_limits(input.as_slice(), &[Frame::WithdrawalPreview], 512, 0, false),
            Err(BundleError::Invalid(message)) if message.contains("remount policy")
        ));

        let mut install_input = Vec::new();
        serde_json::to_writer(
            &mut install_input,
            &Header {
                frame_version: Frame::Standard as u32,
                expect_sha256: bundle::sha256(b"").into(),
                bundle_size: 0,
                delete_decisions: &[] as &[Confirmation],
                install_id: Some("0123456789abcdef0123456789abcdef".into()),
                remount: Some(RemountPolicy::Always),
            },
        )
        .unwrap();
        install_input.push(b'\n');
        assert!(matches!(
            receive_with_limits(install_input.as_slice(), &[Frame::Standard], 512, 0, true),
            Err(BundleError::Invalid(message)) if message.contains("remount policy")
        ));
    }
}
