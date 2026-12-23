#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
#[allow(dead_code)]
#[path = "support/terminal.rs"]
mod terminal;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use age::secrecy::ExposeSecret;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::libc;
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::unistd::{Pid, mkfifo, pipe2};
use std::os::unix::fs::PermissionsExt;

fn dotm(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join("../data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct EditorProcesses(Vec<String>);
impl Drop for EditorProcesses {
    fn drop(&mut self) {
        for pid in &self.0 {
            if !no_live_process(pid) {
                signal(pid, "KILL");
            }
        }
    }
}

fn signal(pid: &str, name: &str) {
    Command::new("kill")
        .args(["-s", name, pid])
        .stderr(Stdio::null())
        .status()
        .unwrap();
}

fn until<T>(message: &str, mut observe: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(value) = observe() {
            return value;
        }
        assert!(Instant::now() < end, "{message}");
        thread::sleep(Duration::from_millis(15));
    }
}

fn staging_directory(root: &Path) -> Option<PathBuf> {
    fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b".dotm-")
        })
}

fn no_live_process(pid: &str) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat.rsplit_once(") ").unwrap().1.starts_with('Z'),
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => panic!("{error}"),
    }
}

fn new_workspace(directory: &Path) -> PathBuf {
    let root = directory.join("repo");
    fs::create_dir_all(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), "# cancellation fixture\n").unwrap();
    root
}

fn workspace_bytes(root: &Path) -> [Vec<u8>; 2] {
    ["keys/dotm.pub", "secrets/token.age"].map(|name| fs::read(root.join(name)).unwrap())
}

fn wait_until_interruptible_wait(process: &mut Process, signal: Signal) {
    let status_path = format!("/proc/{}/status", process.0.id());
    let signal_bit = 1 << (signal as u32 - 1);
    // Wait until the CLI has installed signal handling and actually blocked.
    until("dotm did not reach an interruptible wait", || {
        assert!(
            process.0.try_wait().unwrap().is_none(),
            "dotm exited before cancellation"
        );
        let status = fs::read_to_string(&status_path).unwrap();
        let blocked = status
            .lines()
            .find_map(|line| line.strip_prefix("SigBlk:"))?;
        let sleeping = status.lines().any(|line| line.starts_with("State:\tS"));
        let handles_signal = u64::from_str_radix(blocked.trim(), 16).unwrap() & signal_bit != 0;
        (sleeping && handles_signal).then_some(())
    });
}

fn cancel_waiting_child(process: &mut Process, signal: Signal, message: &str) {
    let pid = Pid::from_raw(process.0.id().try_into().unwrap());
    kill(pid, signal).unwrap();
    let status = until(message, || process.0.try_wait().unwrap());
    assert_eq!(status.code(), Some(1), "{status:?}");
}

#[test]
fn secret_set_cancels_fifo_open_without_a_writer() {
    let directory = tempfile::tempdir().unwrap();
    let root = new_workspace(directory.path());
    age_fixture::workspace_identity(&root, &root.join("synthetic.key"));
    age_fixture::seal(&root, "token", b"original bytes");
    let before = workspace_bytes(&root);
    mkfifo(&root.join("input"), Mode::S_IRUSR | Mode::S_IWUSR).unwrap();

    for signal in [Signal::SIGINT, Signal::SIGTERM] {
        let mut child = Process(
            dotm(&root)
                .args([
                    "secret",
                    "encrypt",
                    "secrets/token.age",
                    "--from-file",
                    "input",
                ])
                .spawn()
                .unwrap(),
        );
        wait_until_interruptible_wait(&mut child, signal);
        cancel_waiting_child(
            &mut child,
            signal,
            "age encrypt hung waiting for a FIFO writer",
        );
        assert_eq!(workspace_bytes(&root), before);
        assert!(staging_directory(&root).is_none());
        assert!(
            dotm(&root)
                .args(["secret", "key", "public"])
                .status()
                .unwrap()
                .success()
        );
    }
}

#[test]
fn secret_set_does_not_change_the_callers_stdin_flags() {
    let directory = tempfile::tempdir().unwrap();
    let root = new_workspace(directory.path());
    age_fixture::workspace_identity(&root, &root.join("synthetic.key"));
    age_fixture::seal(&root, "token", b"original bytes");
    let before = workspace_bytes(&root);
    for cancel in [true, false] {
        let (read, write) = pipe2(OFlag::O_CLOEXEC).unwrap();
        let reader = File::from(read);
        let mut writer = File::from(write);
        let flags = fcntl(&reader, FcntlArg::F_GETFL).unwrap();
        writer.write_all(b"synthetic stdin fixture").unwrap();
        let mut child = Process(
            dotm(&root)
                .args(["secret", "encrypt", "secrets/token.age"])
                .stdin(Stdio::from(reader.try_clone().unwrap()))
                .spawn()
                .unwrap(),
        );
        if cancel {
            until("age encrypt did not consume stdin", || {
                let mut bytes_queued: libc::c_int = -1;
                // FIONREAD writes the count without consuming any of the caller's input.
                let result =
                    unsafe { libc::ioctl(reader.as_raw_fd(), libc::FIONREAD, &mut bytes_queued) };
                assert_eq!(result, 0, "{}", io::Error::last_os_error());
                (bytes_queued == 0).then_some(())
            });
            cancel_waiting_child(
                &mut child,
                Signal::SIGINT,
                "age encrypt hung on inherited stdin",
            );
            assert_eq!(workspace_bytes(&root), before);
        } else {
            drop(writer);
            assert!(
                until("age encrypt did not finish after EOF", || child
                    .0
                    .try_wait()
                    .unwrap())
                .success()
            );
            assert_ne!(workspace_bytes(&root)[1], before[1]);
        }
        assert_eq!(
            fcntl(&reader, FcntlArg::F_GETFL).unwrap(),
            flags,
            "stdin flags changed after cancel={cancel}"
        );
    }
}

#[test]
fn key_commands_can_be_cancelled_while_waiting_for_the_workspace_lock() {
    let directory = tempfile::tempdir().unwrap();
    let root = new_workspace(directory.path());
    age_fixture::workspace_identity(&root, &root.join("synthetic.key"));
    age_fixture::seal(&root, "token", b"original bytes");
    let before = workspace_bytes(&root);
    let lock = File::open(&root).unwrap();
    lock.lock().unwrap();
    for arguments in [
        ["secret", "key", "init", "--identity", "../keys.txt"].as_slice(),
        &["secret", "key", "rotate", "--identity", "../keys.txt"],
        &[
            "secret",
            "key",
            "import",
            "synthetic.key",
            "--identity",
            "../keys.txt",
        ],
        &[
            "secret",
            "key",
            "export",
            "../export.age",
            "--identity",
            "../keys.txt",
        ],
    ] {
        let mut child = Process(dotm(&root).args(arguments).spawn().unwrap());
        wait_until_interruptible_wait(&mut child, Signal::SIGTERM);
        cancel_waiting_child(
            &mut child,
            Signal::SIGTERM,
            "key command hung waiting for the workspace lock",
        );
    }
    drop(lock);
    assert_eq!(workspace_bytes(&root), before);
    assert!(!directory.path().join("keys.txt").exists());
    assert!(!directory.path().join("export.age").exists());
}

#[test]
fn key_commands_can_be_cancelled_while_waiting_for_the_identity_directory_lock() {
    let directory = tempfile::tempdir().unwrap();
    let root = new_workspace(directory.path());
    let identity_directory = directory.path().join("private");
    fs::create_dir(&identity_directory).unwrap();
    let identity = identity_directory.join("keys.txt");
    age_fixture::workspace_identity(&root, &identity);
    age_fixture::seal(&root, "token", b"original bytes");
    let before = workspace_bytes(&root);
    let saved = fs::read(&identity).unwrap();
    let lock = File::open(&identity_directory).unwrap();
    lock.lock().unwrap();
    for arguments in [
        [
            "secret",
            "key",
            "rotate",
            "--identity",
            "../private/keys.txt",
        ]
        .as_slice(),
        &[
            "secret",
            "key",
            "export",
            "../export.age",
            "--identity",
            "../private/keys.txt",
        ],
    ] {
        let mut child = Process(dotm(&root).args(arguments).spawn().unwrap());
        wait_until_interruptible_wait(&mut child, Signal::SIGINT);
        cancel_waiting_child(
            &mut child,
            Signal::SIGINT,
            "key command hung waiting for the identity directory lock",
        );
    }
    drop(lock);
    assert_eq!(workspace_bytes(&root), before);
    assert_eq!(fs::read(identity).unwrap(), saved);
    assert_eq!(fs::read_dir(identity_directory).unwrap().count(), 1);
    assert!(!directory.path().join("export.age").exists());
}

#[test]
fn interrupted_edit_cleans_copy_and_stops_editor_processes() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    let root = worktree.as_path();
    fs::create_dir_all(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), "# empty test host\n").unwrap();
    age_fixture::workspace_identity(root, &directory.path().join("keys.txt"));
    let encrypted = age_fixture::seal(root, "token", b"synthetic plaintext");
    fs::write(
        root.join("editor.sh"),
        r#"set -eu
trap '' INT TERM
sleep 30 &
printf '%s\n' "$$" "$!" "$1" > starting
mv starting ready
wait
"#,
    )
    .unwrap();

    let mut command = dotm(root);
    command.env("EDITOR", "sh editor.sh").args([
        "secret",
        "edit",
        "secrets/token.age",
        "--identity",
        "../keys.txt",
    ]);
    let dotm = terminal::Terminal::spawn(command);
    let pids = until("editor did not start", || {
        fs::read_to_string(root.join("ready")).ok()
    });
    let mut lines = pids.lines();
    let editors = EditorProcesses(lines.by_ref().take(2).map(str::to_owned).collect());
    let copy = PathBuf::from(lines.next().unwrap());
    let copy_dir = copy.parent().unwrap();
    assert!(copy.is_file(), "editing copy missing");
    assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(
        copy_dir.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );

    kill(dotm.pid(), Signal::SIGINT).unwrap();
    assert!(!dotm.finish().status.success());
    assert_eq!(fs::read(root.join("secrets/token.age")).unwrap(), encrypted);
    assert!(!copy_dir.exists(), "private editing copy remains");
    until("editor group still running", || {
        editors
            .0
            .iter()
            .all(|pid| no_live_process(pid))
            .then_some(())
    });
}

#[test]
fn interrupted_decrypt_cleans_partial_plaintext_while_waiting_on_fifo() {
    for signal_name in ["INT", "TERM", "HUP"] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let identity = age::pq::Identity::generate();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.join("keys.txt"))
            .unwrap()
            .write_all(identity.to_string().expose_secret().as_bytes())
            .unwrap();
        let recipient = identity.to_public();
        let mut ciphertext = Vec::new();
        let mut encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .unwrap()
                .wrap_output(&mut ciphertext)
                .unwrap();
        encryptor.write_all(&vec![0xA5; 200_000]).unwrap();
        encryptor.finish().unwrap();

        let fifo = root.join("transfer.age");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let mut dotm = Process(
            dotm(root)
                .args([
                    "secret",
                    "decrypt",
                    "transfer.age",
                    "-i",
                    "keys.txt",
                    "-o",
                    "restored",
                ])
                .spawn()
                .unwrap(),
        );
        let mut writer = until("dotm did not open the ciphertext FIFO", || {
            OpenOptions::new()
                .write(true)
                .custom_flags(OFlag::O_NONBLOCK.bits())
                .open(&fifo)
                .ok()
        });
        fcntl(&writer, FcntlArg::F_SETFL(OFlag::empty())).unwrap();
        writer.write_all(&ciphertext[..90_000]).unwrap();
        until(
            "plaintext staging did not reach the first authenticated chunk",
            || {
                let pending = staging_directory(root)?.join("pending");
                (pending.metadata().ok()?.len() >= 65_536).then_some(())
            },
        );

        signal(&dotm.0.id().to_string(), signal_name);
        assert!(
            !until("decrypt did not stop while FIFO stayed open", || dotm
                .0
                .try_wait()
                .unwrap())
            .success()
        );
        assert!(!root.join("restored").exists());
        assert!(
            staging_directory(root).is_none(),
            "private plaintext remains"
        );
        drop(writer);
    }
}

#[test]
fn livecd_k1_contract_rotate_interrupted_at_passphrase_preserves_the_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    let root = worktree.as_path();
    fs::create_dir_all(root.join("hosts")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "file '/tmp/token', content: secret('@/secrets/token.age')",
    )
    .unwrap();
    age_fixture::workspace_identity(root, &directory.path().join("keys.txt"));
    age_fixture::seal(root, "token", b"synthetic plaintext");
    let mut export = dotm(root);
    export.args([
        "secret",
        "key",
        "export",
        "../legacy.age",
        "--identity",
        "../keys.txt",
    ]);
    let output = terminal::run(export, &[terminal::PASSPHRASE, terminal::PASSPHRASE]);
    assert!(output.status.success(), "{output:?}");
    let paths = ["keys/dotm.pub", "secrets/token.age", "../legacy.age"];
    let saved = paths.map(|path| fs::read(root.join(path)).unwrap());
    for interrupt in [Signal::SIGINT, Signal::SIGHUP, Signal::SIGTERM] {
        let mut rotate = dotm(root);
        rotate.args(["secret", "key", "rotate", "--identity", "../legacy.age"]);
        let mut child = terminal::Terminal::spawn(rotate);
        child.prompt();
        kill(child.pid(), interrupt).unwrap();
        assert!(!child.finish().status.success());
        assert_eq!(paths.map(|path| fs::read(root.join(path)).unwrap()), saved);
    }
    assert!(
        dotm(root)
            .args(["build", "--host", "lab"])
            .status()
            .unwrap()
            .success()
    );
}
