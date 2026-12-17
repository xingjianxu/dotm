use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};

use dotm::target::withdrawal::{Candidate, Decision, Decisions};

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
            loop {
                write!(
                    self.0.get_mut(),
                    "{host}: 已撤回 {:?}{note}。[K]保留(默认), [d]删除, [s]暂跳过? ",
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
                    "s" | "skip" | "defer" => Decision::Defer,
                    _ => continue,
                };
                decisions.push(candidate.confirm(decision));
                break;
            }
        }
        Decisions::for_bundle(sha256, decisions).map_err(io::Error::other)
    }
}

pub(super) fn candidate_note(candidate: &Candidate) -> &'static str {
    match candidate.locally_modified {
        Some(true) => " (本地已修改)",
        Some(false) => "",
        None => " (原有文件状态未知)",
    }
}
