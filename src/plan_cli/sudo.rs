use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

use dotm::bundle::LocatedBundle;
use dotm::transport;

pub(super) const HOST_PROBE: &str = "--local-host-probe";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostProbe {
    pub binding: Option<String>,
}

pub(super) struct Target {
    child: Child,
    output: BufReader<ChildStdout>,
    initial_output: String,
}

impl Target {
    pub(super) fn start(apply: bool, json: bool, probe: bool) -> io::Result<Self> {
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
        }
        if probe {
            command.arg(HOST_PROBE);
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

    pub(super) fn finish(
        mut self,
        package: Option<&LocatedBundle>,
        stdout: &mut impl Write,
    ) -> io::Result<(u8, bool)> {
        let input = self.child.stdin.take().expect("piped stdin");
        // Closing the pipe marks the end of this request. Auth refusal can close it first.
        let sent = package.map_or(Ok(()), |package| {
            transport::send(input, &package.bytes, &package.info.sha256)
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
