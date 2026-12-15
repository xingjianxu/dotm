use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

use dotm::bundle::LocatedBundle;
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

pub(super) struct Target {
    child: Child,
    output: BufReader<ChildStdout>,
    initial_output: String,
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
        Ok(Self {
            child,
            output,
            initial_output: String::new(),
        })
    }

    pub(super) fn binding(&mut self) -> io::Result<Option<HostProbe>> {
        self.output.read_line(&mut self.initial_output)?;
        match serde_json::from_str(&self.initial_output) {
            Ok(probe) => {
                self.initial_output.clear();
                Ok(Some(probe))
            }
            Err(_) => Ok(None),
        }
    }

    pub(super) fn confirm(
        &mut self,
        package: &LocatedBundle,
        terminal: &mut Terminal,
    ) -> io::Result<Option<Decisions>> {
        let input = self.child.stdin.as_mut().expect("piped stdin");
        let sent =
            transport::send_withdrawal_preflight(input, &package.bytes, &package.info.sha256);
        self.output.read_line(&mut self.initial_output)?;
        let Ok(preview) =
            serde_json::from_str::<WithdrawalPreview<Vec<Candidate>>>(&self.initial_output)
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
        self.initial_output.clear();
        terminal
            .confirm(
                &preview.host,
                &preview.bundle_sha256,
                &preview.delete_candidates,
            )
            .map(Some)
    }

    pub(super) fn finish(
        mut self,
        package: Option<&LocatedBundle>,
        decisions: Option<&Decisions>,
        stdout: &mut impl Write,
    ) -> io::Result<(u8, bool)> {
        let input = self.child.stdin.take().expect("piped stdin");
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
        stdout.write_all(self.initial_output.as_bytes())?;
        let forwarded = io::copy(&mut self.output, stdout)?;
        stdout.flush()?;
        let status = self.child.wait()?;
        if status.success() {
            sent?;
        }
        Ok((
            status
                .code()
                .filter(|code| (0..=4).contains(code))
                .unwrap_or(1) as u8,
            forwarded != 0 || !self.initial_output.is_empty(),
        ))
    }
}
