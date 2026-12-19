use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

use dotm::bundle::LocatedBundle;
use dotm::daemon::client::TargetSession;
use dotm::daemon::{Client, TargetRequest};
use dotm::target::withdrawal::{Candidate, Decisions};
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
}

pub(super) fn write_preflight(stdout: &mut impl Write, outcome: &Outcome) -> io::Result<()> {
    serde_json::to_writer(
        &mut *stdout,
        &WithdrawalPreview {
            host: outcome.host.clone().expect("verified bundle"),
            bundle_sha256: outcome.bundle_sha256.clone().expect("verified bundle"),
            delete_candidates: &outcome.plan.delete_candidates,
        },
    )?;
    writeln!(stdout)?;
    stdout.flush()
}

pub(super) enum Target {
    Sudo {
        child: Child,
        output: BufReader<ChildStdout>,
        initial_output: String,
    },
    Daemon {
        session: TargetSession,
    },
}

impl Target {
    pub(super) fn start(
        apply: bool,
        json: bool,
        probe: bool,
        withdrawal_preflight: bool,
        output: Output,
    ) -> io::Result<Self> {
        let mut command = Command::new("/usr/bin/sudo");
        if File::open("/dev/tty").is_err() {
            command.arg("-n");
        }
        command
            .args(["--", "/usr/bin/dotm", if apply { "apply" } else { "plan" }])
            .args(["--bundle", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .current_dir("/");
        if json {
            command.arg("--json");
        } else if output.color || output.terminal || output.verbose {
            // The child's stdout is a pipe. Apply the initiator's resolved
            // settings without relying on sudo's environment or terminal.
            command.args(["--color", if output.color { "always" } else { "never" }]);
            if output.verbose {
                command.arg("--verbose");
            }
            if output.terminal {
                command
                    .arg(OUTPUT_WIDTH)
                    .arg(output.width.max(1).to_string());
            }
        }
        if probe {
            command.arg(HOST_PROBE);
        }
        if withdrawal_preflight {
            command.arg(WITHDRAWAL_PREFLIGHT);
        }
        let mut child = command.spawn()?;
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Self::Sudo {
            child,
            output,
            initial_output: String::new(),
        })
    }

    pub(super) fn connect_daemon(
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
            host_probe: probe,
            withdrawal_preflight,
        })?;
        Ok(Some(Self::Daemon { session }))
    }

    pub(super) fn is_daemon(&self) -> bool {
        matches!(self, Self::Daemon { .. })
    }

    pub(super) fn binding(&mut self, stderr: &mut impl Write) -> io::Result<Option<HostProbe>> {
        match self {
            Self::Sudo {
                output,
                initial_output,
                ..
            } => {
                output.read_line(initial_output)?;
                match serde_json::from_str(initial_output) {
                    Ok(probe) => {
                        initial_output.clear();
                        Ok(Some(probe))
                    }
                    Err(_) => Ok(None),
                }
            }
            Self::Daemon { session } => {
                let Some(line) = session.read_stdout_line(stderr)? else {
                    return Ok(None);
                };
                match serde_json::from_str(&line) {
                    Ok(probe) => Ok(Some(probe)),
                    Err(_) => {
                        session.put_back_stdout(line.as_bytes());
                        Ok(None)
                    }
                }
            }
        }
    }

    pub(super) fn confirm(
        &mut self,
        package: &LocatedBundle,
        terminal: &mut Terminal,
        stderr: &mut impl Write,
    ) -> io::Result<Option<Decisions>> {
        match self {
            Self::Sudo {
                child,
                output,
                initial_output,
            } => {
                let input = child.stdin.as_mut().expect("piped stdin");
                let sent = transport::send_withdrawal_preflight(
                    input,
                    &package.bytes,
                    &package.info.sha256,
                );
                output.read_line(initial_output)?;
                let Ok(preview) =
                    serde_json::from_str::<WithdrawalPreview<Vec<Candidate>>>(initial_output)
                else {
                    return Ok(None);
                };
                sent?;
                if preview.host != package.verified.manifest.host
                    || preview.bundle_sha256 != package.info.sha256
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "sudo withdrawal preflight does not match the request",
                    ));
                }
                initial_output.clear();
                terminal
                    .confirm(
                        &preview.host,
                        &preview.bundle_sha256,
                        &preview.delete_candidates,
                    )
                    .map(Some)
            }
            Self::Daemon { session } => {
                let mut payload = Vec::new();
                transport::send_withdrawal_preflight(
                    &mut payload,
                    &package.bytes,
                    &package.info.sha256,
                )?;
                let sent = session.write_stdin(&payload);
                let Some(line) = session.read_stdout_line(stderr)? else {
                    return Ok(None);
                };
                let Ok(preview) = serde_json::from_str::<WithdrawalPreview<Vec<Candidate>>>(&line)
                else {
                    session.put_back_stdout(line.as_bytes());
                    return Ok(None);
                };
                sent?;
                if preview.host != package.verified.manifest.host
                    || preview.bundle_sha256 != package.info.sha256
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "daemon withdrawal preflight does not match the request",
                    ));
                }
                terminal
                    .confirm(
                        &preview.host,
                        &preview.bundle_sha256,
                        &preview.delete_candidates,
                    )
                    .map(Some)
            }
        }
    }

    pub(super) fn finish(
        self,
        package: Option<&LocatedBundle>,
        decisions: Option<&Decisions>,
        stdout: &mut impl Write,
        stderr: &mut impl Write,
    ) -> io::Result<(u8, bool)> {
        match self {
            Self::Sudo {
                mut child,
                mut output,
                initial_output,
            } => {
                let input = child.stdin.take().expect("piped stdin");
                // Closing the pipe marks the end of this request. Auth refusal can close it first.
                let sent = package.map_or(Ok(()), |package| {
                    transport::send_with_decisions(
                        input,
                        &package.bytes,
                        &package.info.sha256,
                        false,
                        decisions,
                    )
                });
                stdout.write_all(initial_output.as_bytes())?;
                let forwarded = io::copy(&mut output, stdout)?;
                stdout.flush()?;
                let status = child.wait()?;
                if status.success() {
                    sent?;
                }
                Ok((
                    status
                        .code()
                        .filter(|code| (0..=4).contains(code))
                        .unwrap_or(1) as u8,
                    forwarded != 0 || !initial_output.is_empty(),
                ))
            }
            Self::Daemon { session } => {
                let payload = package
                    .map(|package| {
                        let mut bytes = Vec::new();
                        transport::send_with_decisions(
                            &mut bytes,
                            &package.bytes,
                            &package.info.sha256,
                            false,
                            decisions,
                        )?;
                        Ok::<_, io::Error>(bytes)
                    })
                    .transpose()?;
                session.finish(payload, stdout, stderr)
            }
        }
    }
}
