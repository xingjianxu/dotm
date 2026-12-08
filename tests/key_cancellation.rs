use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use age::secrecy::ExposeSecret;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::sys::stat::Mode;
use nix::unistd::mkfifo;

fn dotm(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root)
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

#[test]
fn interrupted_edit_cleans_copy_and_stops_editor_processes() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let identity = age::pq::Identity::generate().to_string();
    fs::write(root.join("keys.txt"), identity.expose_secret()).unwrap();
    fs::write(
        root.join("editor.sh"),
        r#"set -eu
trap '' INT TERM
sleep 30 &
printf '%s\n' "$$" "$!" > starting
mv starting ready
wait
"#,
    )
    .unwrap();

    let mut command = dotm(root);
    command
        .env("VISUAL", "sh editor.sh")
        .args(["key", "edit", "-i", "keys.txt"]);
    let mut dotm = Process(command.spawn().unwrap());
    let pids = until("editor did not start", || {
        fs::read_to_string(root.join("ready")).ok()
    });
    let editors = EditorProcesses(pids.lines().map(str::to_owned).collect());
    assert!(staging_directory(root).unwrap().join("edit").is_file());

    signal(&dotm.0.id().to_string(), "INT");
    assert!(
        !until("dotm did not stop after SIGINT", || dotm
            .0
            .try_wait()
            .unwrap())
        .success()
    );
    assert!(fs::read(root.join("keys.txt")).unwrap() == identity.expose_secret().as_bytes());
    assert!(
        staging_directory(root).is_none(),
        "private editing copy remains"
    );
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
        fs::write(root.join("keys.txt"), identity.to_string().expose_secret()).unwrap();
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
