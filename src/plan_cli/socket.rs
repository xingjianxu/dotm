use std::io::{self, Write};

use serde::{Deserialize, Serialize};

use dotm::bundle::LocatedBundle;
use dotm::daemon::client::TargetSession;
use dotm::daemon::{Client, TargetRequest};
use dotm::target::withdrawal::{Candidate, Decisions};
use dotm::target::{RemountCandidate, RemountMode, RemountPolicy};
use dotm::transport;

use crate::output::Output;

use super::{Outcome, Terminal};

pub(super) const WITHDRAWAL_PREFLIGHT: &str = "--local-withdrawal-preflight";
pub(super) const HOST_PROBE: &str = "--local-host-probe";
pub(super) const OUTPUT_WIDTH: &str = "--local-output-width";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostProbe {
    pub binding: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct WithdrawalPreview<C> {
    host: String,
    bundle_sha256: String,
    delete_candidates: C,
    #[serde(default)]
    remount_candidates: Vec<RemountCandidate>,
}

pub(super) fn write_preflight(stdout: &mut impl Write, outcome: &Outcome) -> io::Result<()> {
    let remount_candidates = outcome.plan.remount_candidates().to_vec();
    serde_json::to_writer(
        &mut *stdout,
        &WithdrawalPreview {
            host: outcome.host.clone().expect("verified bundle"),
            bundle_sha256: outcome.bundle_sha256.clone().expect("verified bundle"),
            delete_candidates: &outcome.plan.delete_candidates,
            remount_candidates,
        },
    )?;
    writeln!(stdout)?;
    stdout.flush()
}

pub(super) struct Target {
    session: TargetSession,
}

impl Target {
    pub(super) fn connect(
        apply: bool,
        json: bool,
        probe: bool,
        withdrawal_preflight: bool,
        output: Output,
    ) -> io::Result<Option<Self>> {
        let Some(client) = Client::connect()? else {
            return Ok(None);
        };
        let (color, verbose, output_width) = if json {
            (None, false, None)
        } else if output.color || output.terminal || output.verbose {
            (
                Some(if output.color { "always" } else { "never" }.to_owned()),
                output.verbose,
                output
                    .terminal
                    .then(|| output.width.clamp(1, u16::MAX as usize) as u16),
            )
        } else {
            (None, false, None)
        };
        let session = client.start_target(TargetRequest {
            apply,
            json,
            color,
            verbose,
            output_width,
            icons: if json { None } else { output.wire_icons() },
            host_probe: probe,
            withdrawal_preflight,
        })?;
        Ok(Some(Self { session }))
    }

    pub(super) fn binding(&mut self, stderr: &mut impl Write) -> io::Result<Option<HostProbe>> {
        let Some(line) = self.session.read_stdout_line(stderr)? else {
            return Ok(None);
        };
        match serde_json::from_str(&line) {
            Ok(probe) => Ok(Some(probe)),
            Err(_) => {
                self.session.put_back_stdout(line.as_bytes());
                Ok(None)
            }
        }
    }

    pub(super) fn confirm(
        &mut self,
        package: &LocatedBundle,
        terminal: &mut Terminal,
        remount_mode: Option<RemountMode>,
        stderr: &mut impl Write,
    ) -> io::Result<Option<(Decisions, Option<RemountPolicy>)>> {
        let mut payload = Vec::new();
        transport::send_withdrawal_preflight(&mut payload, &package.bytes, &package.info.sha256)?;
        let sent = self.session.write_stdin(&payload);
        let Some(line) = self.session.read_stdout_line(stderr)? else {
            return Ok(None);
        };
        let Ok(preview) = serde_json::from_str::<WithdrawalPreview<Vec<Candidate>>>(&line) else {
            self.session.put_back_stdout(line.as_bytes());
            return Ok(None);
        };
        sent?;
        if preview.host != package.verified.manifest.host
            || preview.bundle_sha256 != package.info.sha256
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "守护进程撤回预检结果与请求不匹配",
            ));
        }
        let decisions = terminal.confirm(
            &preview.host,
            &preview.bundle_sha256,
            &preview.delete_candidates,
        )?;
        let remount = match remount_mode {
            Some(mode) => Some(RemountPolicy::from(mode)),
            None if !preview.remount_candidates.is_empty() => {
                Some(terminal.confirm_remount(&preview.host, &preview.remount_candidates)?)
            }
            None => None,
        };
        Ok(Some((decisions, remount)))
    }

    pub(super) fn finish(
        self,
        package: Option<&LocatedBundle>,
        decisions: Option<&Decisions>,
        remount: Option<&RemountPolicy>,
        stdout: &mut impl Write,
        stderr: &mut impl Write,
    ) -> io::Result<(u8, bool)> {
        let payload = package
            .map(|package| {
                let mut bytes = Vec::new();
                transport::send_with_options(
                    &mut bytes,
                    &package.bytes,
                    &package.info.sha256,
                    false,
                    decisions,
                    remount,
                )?;
                Ok::<_, io::Error>(bytes)
            })
            .transpose()?;
        self.session.finish(payload, stdout, stderr)
    }
}
