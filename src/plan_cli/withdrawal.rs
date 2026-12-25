use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::os::fd::AsFd;

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, SigmaskHow, Signal, pthread_sigmask};
use nix::sys::signalfd::{SfdFlags, SignalFd};
use serde_json::Value;

use dotm::target::withdrawal::{Candidate, Decision, Decisions};
use dotm::target::{RemountCandidate, RemountPolicy};

pub(super) struct Terminal(BufReader<File>);

impl Terminal {
    pub(super) fn open() -> Option<Self> {
        if !io::stdin().is_terminal() {
            return None;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .ok()?;
        Some(Self(BufReader::new(file)))
    }

    fn approve(&mut self, summary: &ConfirmationSummary) -> io::Result<bool> {
        let interrupt = PromptInterrupt::watch()?;
        write!(
            self.0.get_mut(),
            "待变更主机 {}，资源变更 {}，待处理动作 {}，删除候选 {}。确认应用以上变更？[y/N] ",
            summary.hosts,
            summary.resources,
            summary.actions,
            summary.deletions
        )?;
        self.0.get_mut().flush()?;
        let ready = self
            .0
            .buffer()
            .is_empty()
            .then(|| interrupt.wait(self.0.get_ref()))
            .transpose()?;
        if ready == Some(false) {
            writeln!(self.0.get_mut())?;
            return Ok(false);
        }
        let mut response = String::new();
        let entered = self.0.read_line(&mut response)?;
        let interrupted = interrupt.signals.read_signal()?.is_some();
        Ok(entered != 0 && !interrupted && approves(&response))
    }

    pub(super) fn confirm(
        &mut self,
        host: &str,
        sha256: &str,
        candidates: &[Candidate],
    ) -> io::Result<Decisions> {
        let mut decisions = Vec::with_capacity(candidates.len());
        let mut response = String::new();
        for candidate in candidates {
            let note = candidate_note(candidate);
            let restore = candidate
                .original
                .as_ref()
                .is_some_and(|original| original.kind.is_some() && original.unavailable.is_none());
            let option = if restore {
                ", [r]恢复接管前的原件"
            } else {
                ""
            };
            loop {
                write!(
                    self.0.get_mut(),
                    "{host}: 已撤回 {:?}{note}。[K]保留(默认), [d]删除, [s]暂跳过{option}? ",
                    candidate.path,
                )?;
                self.0.get_mut().flush()?;
                response.clear();
                if self.0.read_line(&mut response)? == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "删除确认在作出决定前已结束",
                    ));
                }
                let decision = match response.trim().to_ascii_lowercase().as_str() {
                    "" | "k" | "keep" => Decision::Keep,
                    "d" | "delete" => Decision::Delete,
                    "r" | "restore" if restore => {
                        if candidate.locally_modified != Some(false) {
                            write!(
                                self.0.get_mut(),
                                "当前内容已修改或状态未知。确认覆盖？[y/N] "
                            )?;
                            self.0.get_mut().flush()?;
                            response.clear();
                            if self.0.read_line(&mut response)? == 0 {
                                return Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "撤回确认已结束",
                                ));
                            }
                            if !approves(&response) {
                                continue;
                            }
                        }
                        Decision::Restore
                    }
                    "s" | "skip" | "defer" => Decision::Defer,
                    _ => continue,
                };
                decisions.push(candidate.confirm(decision));
                break;
            }
        }
        Decisions::for_bundle(sha256, decisions).map_err(io::Error::other)
    }

    pub(super) fn confirm_remount(
        &mut self,
        host: &str,
        candidates: &[RemountCandidate],
    ) -> io::Result<RemountPolicy> {
        if candidates.is_empty() {
            return Ok(RemountPolicy::Never);
        }
        writeln!(
            self.0.get_mut(),
            "{host}: 以下已挂载文件系统的挂载选项将变更："
        )?;
        for candidate in candidates {
            writeln!(
                self.0.get_mut(),
                "  {}: {} → {}",
                candidate.mountpoint,
                format_options(&candidate.before),
                format_options(&candidate.after),
            )?;
        }
        write!(self.0.get_mut(), "写入 /etc/fstab 后是否重新挂载？[y/N] ")?;
        self.0.get_mut().flush()?;
        let mut response = String::new();
        if self.0.read_line(&mut response)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "重新挂载确认在作出决定前已结束",
            ));
        }
        if approves(&response) {
            Ok(RemountPolicy::Approved {
                mountpoints: candidates
                    .iter()
                    .map(|candidate| candidate.mountpoint.clone())
                    .collect(),
            })
        } else {
            Ok(RemountPolicy::Never)
        }
    }
}

pub(super) fn format_options(options: &[String]) -> String {
    if options.is_empty() {
        "defaults".to_owned()
    } else {
        options.join(", ")
    }
}

#[derive(Default)]
pub(super) struct ConfirmationSummary {
    hosts: usize,
    resources: usize,
    actions: usize,
    deletions: usize,
}

impl ConfirmationSummary {
    pub(super) fn record(&mut self, report: &Value, pending: bool) {
        if !pending {
            return;
        }
        let items = |field: &str| {
            report[field]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        self.hosts += 1;
        self.resources += items("changes")
            .iter()
            .filter(|item| item["change"] != "unchanged")
            .count();
        self.actions += items("actions")
            .iter()
            .filter(|item| item["status"] != "already_succeeded")
            .count();
        self.deletions += items("delete_candidates").len();
    }

    pub(super) fn confirm(
        &self,
        terminal: &mut Terminal,
        stdout: &mut impl Write,
    ) -> io::Result<bool> {
        if self.hosts == 0 {
            writeln!(stdout, "所有目标无变更，未执行应用")?;
            return Ok(false);
        }
        stdout.flush()?;
        if terminal.approve(self)? {
            return Ok(true);
        }
        writeln!(stdout, "已取消应用")?;
        Ok(false)
    }
}

fn approves(response: &str) -> bool {
    let response = response.trim();
    response.eq_ignore_ascii_case("y") || response.eq_ignore_ascii_case("yes")
}

/// Turn Ctrl-C during the foreground prompt into a voluntary cancellation.
/// The ordinary signal disposition is restored before starting any apply.
struct PromptInterrupt {
    signals: SignalFd,
    previous_mask: SigSet,
}

impl PromptInterrupt {
    fn watch() -> io::Result<Self> {
        let mut interested = SigSet::empty();
        interested.add(Signal::SIGINT);
        let signals =
            SignalFd::with_flags(&interested, SfdFlags::SFD_CLOEXEC | SfdFlags::SFD_NONBLOCK)?;
        let mut previous_mask = SigSet::empty();
        pthread_sigmask(
            SigmaskHow::SIG_BLOCK,
            Some(&interested),
            Some(&mut previous_mask),
        )?;
        Ok(Self {
            signals,
            previous_mask,
        })
    }

    fn wait(&self, terminal: &File) -> io::Result<bool> {
        let mut descriptors = [
            PollFd::new(self.signals.as_fd(), PollFlags::POLLIN),
            PollFd::new(terminal.as_fd(), PollFlags::POLLIN),
        ];
        loop {
            match poll(&mut descriptors, PollTimeout::NONE) {
                Ok(_) => return Ok(self.signals.read_signal()?.is_none()),
                Err(Errno::EINTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Drop for PromptInterrupt {
    fn drop(&mut self) {
        while matches!(self.signals.read_signal(), Ok(Some(_))) {}
        let _ = pthread_sigmask(SigmaskHow::SIG_SETMASK, Some(&self.previous_mask), None);
    }
}

pub(super) fn candidate_note(candidate: &Candidate) -> &'static str {
    match candidate.locally_modified {
        Some(true) => " (本地已修改)",
        Some(false) => "",
        None => " (原有文件状态未知)",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn approval_requires_an_affirmative_reply() {
        for answer in ["y", " YES\n", "Y\n"] {
            assert!(approves(answer));
        }
        for answer in ["", "n", "no", "y extra", "\u{3}"] {
            assert!(!approves(answer));
        }
    }

    #[test]
    fn summary_counts_pending_hosts_and_work() {
        let report = json!({
            "changes": [
                {"change": "add"},
                {"change": "update"},
                {"change": "unchanged"}
            ],
            "actions": [{"status": "pending"}, {"status": "already_succeeded"}],
            "delete_candidates": [{"path": "/tmp/retired"}]
        });
        let mut summary = ConfirmationSummary::default();
        summary.record(&report, false);
        assert_eq!(summary.hosts, 0);
        summary.record(&report, true);
        assert_eq!(
            (
                summary.hosts,
                summary.resources,
                summary.actions,
                summary.deletions
            ),
            (1, 2, 1, 1)
        );
    }
}
