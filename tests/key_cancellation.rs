#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
#[allow(dead_code)]
#[path = "support/terminal.rs"]
mod terminal;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use age::secrecy::ExposeSecret;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::unistd::mkfifo;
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

#[test]
fn interrupted_edit_cleans_copy_and_stops_editor_processes() {
    let directory = tempfile::tempdir().unwrap();
    let worktree = directory.path().join("repo");
    let root = worktree.as_path();
    fs::create_dir_all(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), "# empty test host\n").unwrap();
    age_fixture::workspace_identity(root, &root.join("keys.txt"));
    let encrypted = age_fixture::seal(root, "token", b"synthetic plaintext");
    let mut import = dotm(root);
    import.args(["key", "import", "keys.txt"]);
    let result = terminal::run(import, &[terminal::PASSPHRASE, terminal::PASSPHRASE]);
    assert!(result.status.success(), "{result:?}");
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
    command
        .env("VISUAL", "sh editor.sh")
        .args(["secret", "edit", "token"]);
    let mut dotm = terminal::Terminal::spawn(command);
    dotm.prompt();
    dotm.send(terminal::PASSPHRASE);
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
        "file '/tmp/token', content: secret('token')",
    )
    .unwrap();
    age_fixture::workspace_identity(root, &root.join("keys.txt"));
    age_fixture::seal(root, "token", b"synthetic plaintext");
    let mut import = dotm(root);
    import.args(["key", "import", "keys.txt"]);
    let output = terminal::run(import, &[terminal::PASSPHRASE, terminal::PASSPHRASE]);
    assert!(output.status.success(), "{output:?}");
    let paths = [
        "keys/dotm.pub",
        "secrets/token.age",
        "secrets/metadata.json",
        "../data/dotm/identity.age",
    ];
    let saved = paths.map(|path| fs::read(root.join(path)).unwrap());
    for interrupt in [Signal::SIGINT, Signal::SIGHUP, Signal::SIGTERM] {
        let mut rotate = dotm(root);
        rotate.args(["key", "rotate"]);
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
