#![allow(dead_code)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use nix::libc;
use nix::poll::{PollFd, PollFlags, poll};
use nix::pty::openpty;
use nix::sys::termios::{LocalFlags, tcgetattr};
use nix::unistd::{Pid, setsid};

pub const PASSPHRASE: &str = "dotm-test-fixture-passphrase";

pub struct Terminal {
    child: Option<Child>,
    master: File,
    slave: File,
    transcript: Vec<u8>,
    replies: Vec<String>,
}

impl Terminal {
    pub fn spawn(mut command: Command) -> Self {
        let pty = openpty(None, None).unwrap();
        let slave = File::from(pty.slave);
        let controlling = slave.try_clone().unwrap();
        // The child needs a controlling terminal for /dev/tty; its streams stay separate.
        unsafe {
            command.pre_exec(move || {
                setsid()?;
                if libc::ioctl(controlling.as_raw_fd(), libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            child: Some(child),
            master: File::from(pty.master),
            slave,
            transcript: Vec::new(),
            replies: Vec::new(),
        }
    }

    pub fn pid(&self) -> Pid {
        Pid::from_raw(self.child.as_ref().unwrap().id().try_into().unwrap())
    }

    pub fn prompt(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut prompt = Vec::new();
        loop {
            while self.read_ready() {
                let mut chunk = [0; 256];
                let count = self.master.read(&mut chunk).unwrap();
                prompt.extend_from_slice(&chunk[..count]);
                self.transcript.extend_from_slice(&chunk[..count]);
            }
            let echo = tcgetattr(&self.slave)
                .unwrap()
                .local_flags
                .contains(LocalFlags::ECHO);
            if !echo && prompt.contains(&b':') {
                return;
            }
            assert!(
                self.child.as_mut().unwrap().try_wait().unwrap().is_none(),
                "dotm exited while waiting for a passphrase prompt"
            );
            assert!(
                Instant::now() < deadline,
                "passphrase prompt did not appear"
            );
        }
    }

    pub fn send(&mut self, reply: &str) {
        if !reply.is_empty() {
            self.replies.push(reply.to_owned());
        }
        writeln!(self.master, "{reply}").unwrap();
    }

    pub fn finish(mut self) -> Output {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.child.as_mut().unwrap().try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "dotm did not finish");
            std::thread::sleep(Duration::from_millis(15));
        }
        let output = self.child.take().unwrap().wait_with_output().unwrap();
        while self.read_ready() {
            let mut chunk = [0; 256];
            let count = self.master.read(&mut chunk).unwrap();
            self.transcript.extend_from_slice(&chunk[..count]);
        }
        for reply in &self.replies {
            assert!(
                !self
                    .transcript
                    .windows(reply.len())
                    .any(|window| window == reply.as_bytes()),
                "the test passphrase was echoed"
            );
        }
        output
    }

    fn read_ready(&self) -> bool {
        let mut ready = [PollFd::new(self.master.as_fd(), PollFlags::POLLIN)];
        poll(&mut ready, 15_u16).unwrap() != 0
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn run(command: Command, answers: &[&str]) -> Output {
    let mut terminal = Terminal::spawn(command);
    for answer in answers {
        terminal.prompt();
        terminal.send(answer);
    }
    terminal.finish()
}
