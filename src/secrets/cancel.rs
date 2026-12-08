use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::Command;

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, SigmaskHow, Signal, pthread_sigmask, sigprocmask};
use nix::sys::signalfd::{SfdFlags, SignalFd};

/// Scoped to a local CLI operation on its calling thread. Signal handling runs
/// in ordinary Rust control flow, so private files unwind on cancellation.
pub(super) struct Cancellation {
    signals: SignalFd,
    previous_mask: SigSet,
    cancelled: Cell<bool>,
}

impl Cancellation {
    pub(super) fn watch() -> io::Result<Self> {
        let mut signals = SigSet::empty();
        for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
            signals.add(signal);
        }
        let reader =
            SignalFd::with_flags(&signals, SfdFlags::SFD_CLOEXEC | SfdFlags::SFD_NONBLOCK)?;
        // tcsetpgrp can generate SIGTTOU when reclaiming a foreground editor's terminal.
        signals.add(Signal::SIGTTOU);
        let mut previous_mask = SigSet::empty();
        pthread_sigmask(
            SigmaskHow::SIG_BLOCK,
            Some(&signals),
            Some(&mut previous_mask),
        )?;
        Ok(Self {
            signals: reader,
            previous_mask,
            cancelled: Cell::new(false),
        })
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if self.cancelled.get() || self.signals.read_signal()?.is_some() {
            self.cancelled.set(true);
            return Err(io::Error::other("operation cancelled"));
        }
        Ok(())
    }

    pub(super) fn wait_briefly(&self) -> io::Result<()> {
        let mut descriptors = [PollFd::new(self.signals.as_fd(), PollFlags::POLLIN)];
        wait(&mut descriptors, 25u16.into())?;
        self.check()
    }

    pub(super) fn reader(&self, file: File) -> io::Result<impl Read + '_> {
        let flags = OFlag::from_bits_truncate(fcntl(&file, FcntlArg::F_GETFL)?);
        fcntl(&file, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        Ok(InterruptibleFile {
            file,
            cancellation: self,
        })
    }

    pub(super) fn restore_child_mask(&self, command: &mut Command) {
        let mask = self.previous_mask;
        // SAFETY: the post-fork callback only uses the async-signal-safe
        // sigprocmask syscall with a mask copied before the fork.
        unsafe {
            command.pre_exec(move || {
                sigprocmask(SigmaskHow::SIG_SETMASK, Some(&mask), None).map_err(Into::into)
            });
        }
    }
}

impl Drop for Cancellation {
    fn drop(&mut self) {
        // The operation has either unwound or passed its atomic commit point.
        // Consume queued cancellation signals before restoring normal delivery.
        while matches!(self.signals.read_signal(), Ok(Some(_))) {}
        let _ = pthread_sigmask(SigmaskHow::SIG_SETMASK, Some(&self.previous_mask), None);
    }
}

struct InterruptibleFile<'a> {
    file: File,
    cancellation: &'a Cancellation,
}

impl Read for InterruptibleFile<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let mut descriptors = [
                PollFd::new(self.cancellation.signals.as_fd(), PollFlags::POLLIN),
                PollFd::new(self.file.as_fd(), PollFlags::POLLIN),
            ];
            wait(&mut descriptors, PollTimeout::NONE)?;
            self.cancellation.check()?;
            match self.file.read(buffer) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}

fn wait(descriptors: &mut [PollFd<'_>], timeout: PollTimeout) -> io::Result<()> {
    loop {
        match poll(descriptors, timeout) {
            Ok(_) => return Ok(()),
            Err(Errno::EINTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}
