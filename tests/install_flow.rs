use std::env;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const HOST_DECLARATION: &str =
    "disks do\n  disk :system, device: :runtime, preset: :gpt_btrfs\nend\n";
const SCRIPT: &str = "install-lab.sh";
const SENTINEL: &[u8] = b"unchanged test disk";

struct Workspace {
    dir: TempDir,
    bash: PathBuf,
}

fn program(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap())
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

fn checked(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn rejected(output: Output, diagnostic: &str) {
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(diagnostic),
        "expected {diagnostic:?}: {stderr}"
    );
}

fn payload(script: &str, name: &str) -> Vec<u8> {
    let heading = format!("install_payload_file '{name}' '");
    let mut lines = script.lines();
    let header = lines
        .find_map(|line| line.trim().strip_prefix(&heading))
        .unwrap_or_else(|| panic!("missing {name} in the generated script"));
    let encoded: String = lines
        .take_while(|line| *line != "DOTM_INSTALL_FILE")
        .collect();
    let bytes = STANDARD.decode(encoded).unwrap();
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        header.split_once('\'').unwrap().0,
        "generated payload {name}"
    );
    bytes
}

impl Workspace {
    fn new() -> Self {
        let site = Self {
            dir: tempfile::tempdir().unwrap(),
            bash: program("bash").unwrap(),
        };
        fs::create_dir(site.path().join("hosts")).unwrap();
        fs::create_dir(site.path().join("bin")).unwrap();
        fs::create_dir(site.path().join("home")).unwrap();
        fs::write(site.path().join("hosts/lab.rb"), HOST_DECLARATION).unwrap();
        fs::write(site.path().join("test-disk"), SENTINEL).unwrap();

        // The public script runs with only the tools needed by preflight.
        for name in [
            "awk",
            "base64",
            "bash",
            "cat",
            "chmod",
            "cmp",
            "cp",
            "cut",
            "date",
            "df",
            "dirname",
            "find",
            "grep",
            "head",
            "id",
            "jq",
            "mkdir",
            "mktemp",
            "mv",
            "python3",
            "readlink",
            "realpath",
            "rm",
            "sed",
            "sha256sum",
            "sort",
            "stat",
            "sync",
            "tail",
            "tar",
            "tr",
            "uname",
            "wc",
            "zstd",
        ] {
            if let Some(target) = program(name) {
                symlink(target, site.path().join("bin").join(name)).unwrap();
            }
        }
        for name in [
            "arch-chroot",
            "btrfs",
            "curl",
            "efibootmgr",
            "ip",
            "iwctl",
            "mkfs.btrfs",
            "mkfs.ext4",
            "mkfs.fat",
            "mkfs.xfs",
            "mount",
            "nmcli",
            "pacman",
            "pacstrap",
            "parted",
            "sfdisk",
            "snapper",
            "sudo",
            "systemctl",
            "umount",
            "wget",
            "wipefs",
        ] {
            let path = site.path().join("bin").join(name);
            fs::write(
                &path,
                format!(
                    "#!{}\nprintf '%s\\n' \"${{0##*/}}\" >>\"${{DOTM_TEST_MUTATIONS}}\"\nprintf mutation >>\"${{DOTM_TEST_DISK}}\"\nexit 97\n",
                    site.bash.display(),
                ),
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        site
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn generate(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dotm"))
            .current_dir(self.path())
            .env("HOME", self.path().join("home"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("XDG_STATE_HOME", self.path().join("state"))
            .args(["install", "generate", "--host", "lab", "--no-identities"])
            .output()
            .unwrap()
    }

    fn livecd(&self, options: &[&str]) -> Output {
        let output = Command::new(&self.bash)
            .current_dir(self.path())
            .env_clear()
            .env("HOME", self.path().join("home"))
            .env("PATH", self.path().join("bin"))
            .env("LC_ALL", "C")
            .env("DOTM_TEST_MUTATIONS", self.path().join("mutation.log"))
            .env("DOTM_TEST_DISK", self.path().join("test-disk"))
            .arg(SCRIPT)
            .args(options)
            .output()
            .unwrap();
        assert_eq!(fs::read(self.path().join("test-disk")).unwrap(), SENTINEL);
        assert!(!self.path().join("mutation.log").exists(), "{output:?}");
        output
    }

    fn unpack_preflight(&self, declarations: &str) -> PathBuf {
        fs::write(
            self.path().join("hosts/lab.rb"),
            format!("{HOST_DECLARATION}{declarations}"),
        )
        .unwrap();
        checked(self.generate());
        let script = fs::read_to_string(self.path().join(SCRIPT)).unwrap();
        let inputs = self.path().join("preflight");
        fs::create_dir(&inputs).unwrap();
        let bundle = payload(&script, "bundle.tar.zst");
        fs::write(inputs.join("bundle.tar.zst"), &bundle).unwrap();
        for name in ["installer.py", "layout.json", "preflight.sh", "runtime.sh"] {
            fs::write(inputs.join(name), payload(&script, name)).unwrap();
        }

        // The same archive bytes feed the helper on hosts without Arch's bsdtar.
        let bsdtar = self.path().join("bin/bsdtar");
        if let Some(program) = program("bsdtar") {
            symlink(program, bsdtar).unwrap();
        } else {
            fs::write(
                inputs.join("bundle.tar.zst.uncompressed"),
                zstd::stream::decode_all(bundle.as_slice()).unwrap(),
            )
            .unwrap();
            fs::write(
                &bsdtar,
                format!(
                    "#!{}\n[[ $# == 3 && $1 == -xOf ]] || exit 2\nexec tar -xOf \"$2.uncompressed\" \"$3\"\n",
                    self.bash.display()
                ),
            )
            .unwrap();
            fs::set_permissions(bsdtar, fs::Permissions::from_mode(0o700)).unwrap();
        }
        inputs
    }

    fn preflight_command(&self, inputs: &Path, operation: &str) -> Command {
        let mut command = Command::new(program("python3").unwrap());
        command
            .env("PATH", self.path().join("bin"))
            .args(["-I", "-B"])
            .arg(inputs.join("installer.py"))
            .arg(operation);
        command
    }

    fn preflight(&self, inputs: &Path, command: &str, args: &[&Path]) -> Output {
        self.preflight_command(inputs, command)
            .arg(inputs)
            .args(args)
            .output()
            .unwrap()
    }
}

#[test]
fn livecd_i1_contract() {
    let site = Workspace::new();
    checked(site.generate());
    let help = checked(site.livecd(&["--help"]));
    for option in ["--resume", "--state", "--work-dir", "--rebuild", "--keep"] {
        assert!(help.contains(option), "missing {option} from {help}");
    }
    let preview = checked(site.livecd(&["plan", "--online"]));
    assert!(preview.contains("Device binding pending"), "{preview}");

    for (options, diagnostic) in [
        (&["--online", "--offline"][..], "mode"),
        (
            &["--online", "--resources", "bad.tar.zst"][..],
            "--resources",
        ),
        (
            &["--preserve-data", "--format-data", "archive"][..],
            "--preserve-data",
        ),
        (
            &["--keep", "system/root", "--rebuild", "system/root"][..],
            "system/root",
        ),
        (&["--resume", "--format-data", "archive"][..], "--resume"),
        (&["plan", "--offline"][..], "resource"),
        (
            &["plan", "--online", "--identity", "wrong-key.txt"][..],
            "key",
        ),
    ] {
        rejected(site.livecd(options), diagnostic);
    }
}

#[test]
fn corrupt_embedded_configuration_is_rejected_before_execution() {
    let site = Workspace::new();
    checked(site.generate());
    // Corrupt the configuration payload while keeping the entry point executable.
    let path = site.path().join(SCRIPT);
    let text = fs::read_to_string(&path).unwrap();
    let (prefix, payload) = text
        .split_once("install_payload_file 'bundle.tar.zst' ")
        .unwrap();
    let (header, body) = payload.split_once('\n').unwrap();
    let replacement = if body.starts_with('A') { "B" } else { "A" };
    fs::write(
        path,
        format!(
            "{prefix}install_payload_file 'bundle.tar.zst' {header}\n{replacement}{}",
            &body[1..]
        ),
    )
    .unwrap();
    rejected(
        site.livecd(&["--online"]),
        "embedded bundle.tar.zst SHA-256 differs",
    );
}

#[test]
fn conflicting_declaration_cannot_publish_an_installer() {
    let site = Workspace::new();
    fs::write(
        site.path().join("hosts/lab.rb"),
        format!("{HOST_DECLARATION}\nfile '/etc/fstab', content: '# conflicting fixture'\n"),
    )
    .unwrap();
    rejected(site.generate(), "installation path conflict");
    assert!(!site.path().join(SCRIPT).exists());
}

#[test]
fn login_preflight_resolves_shell_declarations_from_the_generated_bundle() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight(
        r#"
account 'root', locked: true
account 'bare'
account 'defaulted'
account 'forced'
account 'removed', nologin: true
for_user 'bare' do
  login_shell '/usr/bin/bash', on_withdrawal: '/usr/bin/sh'
end
for_user 'defaulted' do
  login_shell default('/usr/bin/sh')
end
for_user 'forced' do
  login_shell default('/usr/bin/sh')
  login_shell '/usr/bin/bash'
  login_shell force('/usr/bin/zsh')
end
for_user 'removed' do
  login_shell default('/usr/bin/zsh')
  login_shell force(nil)
end
for_user 'a-shell-only' do
  login_shell '/usr/bin/bash'
end
"#,
    );
    checked(site.preflight(&inputs, "accounts", &[]));
    let accounts: Value =
        serde_json::from_slice(&fs::read(inputs.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(accounts["root"]["locked"], true);
    assert_eq!(accounts["bare"]["shell"], "/usr/bin/bash");
    assert_eq!(accounts["defaulted"]["shell"], "/usr/bin/sh");
    assert_eq!(accounts["forced"]["shell"], "/usr/bin/zsh");
    assert!(accounts["removed"].get("shell").is_none(), "{accounts}");
    assert!(accounts.get("a-shell-only").is_none(), "{accounts}");
    assert_eq!(
        checked(site.preflight(&inputs, "login", &[])),
        "bare initial\n"
    );
}

#[test]
fn retained_home_rejects_another_accounts_uid_with_an_implicit_or_named_gid() {
    for group in ["", ", primary_group: 'users'"] {
        let site = Workspace::new();
        let mount = site.path().join("home");
        let retained = mount.join("bob");
        fs::create_dir(&retained).unwrap();
        let mut uid = fs::metadata(&retained).unwrap().uid();
        if uid == 0 {
            uid = 1000;
            chown(&retained, Some(uid), None).unwrap();
        }
        let inputs = site.unpack_preflight(&format!("account 'alice', uid: {uid}{group}\n"));
        checked(site.preflight(&inputs, "accounts", &[]));
        let before = fs::metadata(&retained).unwrap();
        rejected(
            site.preflight(
                &inputs,
                "home-check",
                &[&mount, Path::new("/home"), Path::new("")],
            ),
            "/home/bob: UID requested by alice",
        );
        assert!(!mount.join("alice").exists());
        let after = fs::metadata(&retained).unwrap();
        assert_eq!(
            (before.uid(), before.gid(), before.ino()),
            (after.uid(), after.gid(), after.ino())
        );
    }
}

#[test]
fn resume_accepts_an_automatically_allocated_home_verified_by_target_passwd() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight("account 'alice'\n");
    checked(site.preflight(&inputs, "accounts", &[]));
    let mount = site.path().join("home");
    let initial = checked(site.preflight(
        &inputs,
        "home-check",
        &[&mount, Path::new("/home"), Path::new("")],
    ));
    let entry: Value = serde_json::from_str(initial.trim()).unwrap();
    assert_eq!(entry["key"], "/home/alice");
    assert!(entry["value"].is_null(), "{entry}");
    let record = site.path().join("homes.json");
    fs::write(
        &record,
        serde_json::to_vec(&serde_json::json!({"/home/alice": null})).unwrap(),
    )
    .unwrap();

    let created = mount.join("alice");
    fs::create_dir(&created).unwrap();
    let mut owner = fs::metadata(&created).unwrap();
    if owner.uid() == 0 {
        chown(&created, Some(1000), Some(1000)).unwrap();
        owner = fs::metadata(&created).unwrap();
    }
    let resume: [&Path; 3] = [&mount, Path::new("/home"), &record];
    rejected(
        site.preflight(&inputs, "home-check", &resume),
        "does not match an account",
    );
    let passwd = site.path().join("passwd");
    fs::write(
        &passwd,
        format!(
            "alice:x:{}:{}::/home/alice:/usr/bin/bash\n",
            owner.uid(),
            owner.gid()
        ),
    )
    .unwrap();
    checked(
        site.preflight_command(&inputs, "local-accounts")
            .arg(passwd)
            .arg(inputs.join("local-accounts.json"))
            .output()
            .unwrap(),
    );
    checked(site.preflight(&inputs, "home-check", &resume));
}

#[test]
fn failed_live_network_cleanup_retains_its_recovery_record() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight("");
    let network = site.path().join("dotm-live-network-lab");
    let batch = site.path().join("dotm-stage.test");
    fs::create_dir(&network).unwrap();
    fs::create_dir(&batch).unwrap();
    let record = network.join("live-network.json");
    fs::write(&record, b"synthetic recovery record").unwrap();
    let output = Command::new(&site.bash)
        .current_dir(site.path())
        .env("PATH", site.path().join("bin"))
        .args([
            "-c",
            r#"
source "${1%/*}/preflight.sh"
source "$1"
INSTALL_STAGE=preflight
INSTALL_STATE_ACTIVE=0
INSTALL_STATE_CREATED=0
INSTALL_LEVEL=0
INSTALL_NETWORK_WORK=$2
INSTALL_BATCH=$3
INSTALL_ONLINE_CACHE=''
cleanup_disk_mounts() { return 0; }
live_network_cleanup() {
    [[ $1 == "$INSTALL_NETWORK_WORK" ]] || return 2
    printf 'network attempted\n' > network-cleanup.log
    return 1
}
install_on_exit 1
"#,
            "installer-cleanup-test",
        ])
        .arg(inputs.join("runtime.sh"))
        .arg(&network)
        .arg(&batch)
        .output()
        .unwrap();
    rejected(output, "temporary network cleanup still needed");
    assert_eq!(fs::read(&record).unwrap(), b"synthetic recovery record");
    assert_eq!(
        fs::read(site.path().join("network-cleanup.log")).unwrap(),
        b"network attempted\n"
    );
    assert!(!batch.exists());
}
