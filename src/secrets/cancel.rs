use std::cell::Cell;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::libc;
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

    pub(super) fn lock(&self, file: &File) -> io::Result<()> {
        loop {
            self.check()?;
            match file.try_lock() {
                Ok(()) => return Ok(()),
                Err(TryLockError::WouldBlock) => self.wait_briefly()?,
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }

    /// Open stream inputs without waiting for a FIFO writer inside open(2).
    pub(super) fn open_input(&self, path: &Path) -> io::Result<impl Read + '_> {
        let file = open_nonblocking(path)?;
        Ok(self.input(file, Input::File))
    }

    pub(super) fn stdin(&self) -> io::Result<impl Read + '_> {
        let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        let flags = OFlag::from_bits_truncate(fcntl(&file, FcntlArg::F_GETFL)?);
        if flags.intersects(OFlag::O_WRONLY | OFlag::O_PATH) {
            return Err(Errno::EBADF.into());
        }
        let kind = file.metadata()?.file_type();
        let input = if kind.is_fifo() || kind.is_char_device() {
            // A dup shares file status flags. Reopen streams for nonblocking
            // reads while polling the inherited descriptor, which also keeps
            // its existing FIFO EOF state when all writers have already left.
            let path = format!("/proc/self/fd/{}", file.as_raw_fd());
            match open_nonblocking(Path::new(&path)) {
                Ok(reader) => Input::Reopened(reader),
                // The inherited descriptor can be readable even when procfs
                // or the underlying inode cannot be opened by this account.
                Err(_) => Input::File,
            }
        } else if kind.is_socket() {
            Input::Socket
        } else {
            // Inherited regular files keep their current read position.
            Input::File
        };
        Ok(self.input(file, input))
    }

    /// The caller owns this file's open file description.
    pub(super) fn reader(&self, file: File) -> io::Result<impl Read + '_> {
        let flags = OFlag::from_bits_truncate(fcntl(&file, FcntlArg::F_GETFL)?);
        fcntl(&file, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        Ok(self.input(file, Input::File))
    }

    fn input(&self, file: File, input: Input) -> InterruptibleFile<'_> {
        InterruptibleFile {
            file,
            input,
            cancellation: self,
        }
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

fn open_nonblocking(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
        .open(path)
}

enum Input {
    File,
    Reopened(File),
    Socket,
}

struct InterruptibleFile<'a> {
    file: File,
    input: Input,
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
            let result = match &mut self.input {
                Input::File => self.file.read(buffer),
                Input::Reopened(reader) => reader.read(buffer),
                Input::Socket => receive(&self.file, buffer),
            };
            match result {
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

fn receive(socket: &File, buffer: &mut [u8]) -> io::Result<usize> {
    // SAFETY: the descriptor stays open and the buffer is writable for its length.
    let count = unsafe {
        libc::recv(
            socket.as_raw_fd(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            libc::MSG_DONTWAIT,
        )
    };
    usize::try_from(count).map_err(|_| io::Error::last_os_error())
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
