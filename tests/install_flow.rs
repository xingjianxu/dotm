#[path = "support/workspace.rs"]
mod test_workspace;

use std::env;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::bundle::read_verified;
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
        fs::create_dir_all(site.path().join("workspace/hosts")).unwrap();
        fs::create_dir(site.path().join("bin")).unwrap();
        fs::create_dir(site.path().join("home")).unwrap();
        fs::write(site.path().join("workspace/hosts/lab.rb"), HOST_DECLARATION).unwrap();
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
            "rmdir",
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

    fn dotm(&self, arguments: &[&str]) -> Output {
        test_workspace::dotm(&self.path().join("workspace"))
            .env("HOME", self.path().join("home"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("XDG_STATE_HOME", self.path().join("state"))
            .args(arguments)
            .output()
            .unwrap()
    }

    fn generate(&self) -> Output {
        self.dotm(&[
            "installer",
            "script",
            "--host",
            "lab",
            "--no-identities",
            "--output",
            "../install-lab.sh",
        ])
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
        self.unpack_host_preflight(&format!("{HOST_DECLARATION}{declarations}"))
    }

    fn unpack_host_preflight(&self, host: &str) -> PathBuf {
        fs::write(self.path().join("workspace/hosts/lab.rb"), host).unwrap();
        checked(self.generate());
        let script = fs::read_to_string(self.path().join(SCRIPT)).unwrap();
        let inputs = self.path().join("preflight");
        fs::create_dir(&inputs).unwrap();
        let bundle = payload(&script, "bundle.tar.zst");
        fs::write(inputs.join("bundle.tar.zst"), &bundle).unwrap();
        for name in [
            "install.json",
            "installer.py",
            "layout.json",
            "network.json",
            "network.py",
            "repo.tar.zst",
            "repository.py",
            "runtime.sh",
        ] {
            fs::write(inputs.join(name), payload(&script, name)).unwrap();
        }
        let (bootstrap, _) = script.split_once("\ninstall_payload() {\n").unwrap();
        fs::write(inputs.join("preflight.sh"), bootstrap).unwrap();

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

    fn extract_payload(&self, directory: &Path, name: &str) -> PathBuf {
        let script = fs::read_to_string(self.path().join(SCRIPT)).unwrap();
        let path = directory.join(name);
        fs::write(&path, payload(&script, name)).unwrap();
        path
    }
}

#[test]
fn livecd_i1_contract() {
    let site = Workspace::new();
    checked(site.generate());
    let help = checked(site.livecd(&["--help"]));
    for option in [
        "--mirror",
        "--resume",
        "--state",
        "--work-dir",
        "--rebuild",
        "--keep",
    ] {
        assert!(help.contains(option), "missing {option} from {help}");
    }
    let preview = checked(site.livecd(&["plan", "--online"]));
    assert!(preview.contains("设备绑定待指定"), "{preview}");

    for (options, diagnostic) in [
        (&["--online", "--offline"][..], "模式"),
        (
            &["--online", "--resources", "bad.tar.zst"][..],
            "--resources",
        ),
        (
            &[
                "--offline",
                "--mirror",
                "https://mirrors.ustc.edu.cn/archlinux",
            ][..],
            "--mirror",
        ),
        (
            &[
                "--resources",
                "bad.tar.zst",
                "--mirror",
                "https://mirrors.ustc.edu.cn/archlinux",
            ][..],
            "--mirror",
        ),
        (
            &[
                "--resume",
                "--mirror",
                "https://mirrors.ustc.edu.cn/archlinux",
            ][..],
            "--mirror",
        ),
        (
            &[
                "plan",
                "--online",
                "--mirror",
                "https://a.example/archlinux",
                "--mirror",
                "https://b.example/archlinux",
            ][..],
            "--mirror",
        ),
        (
            &[
                "plan",
                "--online",
                "--mirror",
                "http://insecure.example/archlinux",
            ][..],
            "Arch 镜像源",
        ),
        (
            &["plan", "--online", "--mirror", "https://[:::]/archlinux"][..],
            "Arch 镜像源",
        ),
        (
            &[
                "plan",
                "--online",
                "--mirror",
                "https://[fe80::1%`id`]/archlinux",
            ][..],
            "Arch 镜像源",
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
        (&["plan", "--offline"][..], "资源"),
        (
            &["plan", "--online", "--identity", "wrong-key.txt"][..],
            "age 公钥",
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
        "内嵌文件 bundle.tar.zst 的 SHA-256 校验失败",
    );
}

#[test]
fn conflicting_declaration_cannot_publish_an_installer() {
    let site = Workspace::new();
    fs::write(
        site.path().join("workspace/hosts/lab.rb"),
        format!("{HOST_DECLARATION}\nfile '/etc/fstab', content: '# conflicting fixture'\n"),
    )
    .unwrap();
    let output = site.generate();
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    rejected(
        output,
        r#"hosts/lab.rb:1: disks conflicts with file "/etc/fstab" declared at hosts/lab.rb:5"#,
    );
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
            "/home/bob 的 UID 已被账号 alice 声明",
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
        "与本次安装的账号不匹配",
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
    let scanned = inputs.join("local-accounts.json");
    let output = site
        .preflight_command(&inputs, "local-accounts")
        .arg(&passwd)
        .arg(&scanned)
        .output()
        .unwrap();
    if fs::metadata(&passwd).unwrap().uid() == 0 {
        checked(output);
    } else {
        rejected(output, "恢复期间目标本地账号数据库不安全");
        assert!(!scanned.exists());
        fs::write(
            scanned,
            serde_json::to_vec(&serde_json::json!({
                "alice": {"uid": owner.uid(), "gid": owner.gid(), "home": "/home/alice"}
            }))
            .unwrap(),
        )
        .unwrap();
    }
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
    rejected(output, "临时网络尚未清理完成");
    assert_eq!(fs::read(&record).unwrap(), b"synthetic recovery record");
    assert_eq!(
        fs::read(site.path().join("network-cleanup.log")).unwrap(),
        b"network attempted\n"
    );
    assert!(!batch.exists());
}

#[test]
fn online_preflight_leaves_an_existing_unowned_network_directory_intact() {
    for (mode, diagnostic) in [
        (0o755, "安装目录权限必须为 0700"),
        (0o700, "已存在的临时网络目录缺少恢复记录"),
    ] {
        let site = Workspace::new();
        let inputs = site.unpack_preflight("");
        let network = site.path().join("dotm-live-network-lab");
        fs::create_dir(&network).unwrap();
        fs::set_permissions(&network, fs::Permissions::from_mode(mode)).unwrap();
        let original = fs::metadata(&network).unwrap();
        let output = Command::new(&site.bash)
            .current_dir(site.path())
            .env("PATH", site.path().join("bin"))
            .args([
                "-c",
                r#"
source "${1%/*}/preflight.sh"
source "$1"
HOST=lab
INSTALL_WORK_BASE=$PWD
INSTALL_STAGE=preflight
INSTALL_STATE_ACTIVE=0
INSTALL_STATE_CREATED=0
INSTALL_LEVEL=0
INSTALL_NETWORK_WORK=''
INSTALL_BATCH=''
INSTALL_ONLINE_CACHE=''
cleanup_disk_mounts() { return 0; }
install_metadata() {
    [[ $# == 3 && $1 == path && $2 == "$PWD/dotm-live-network-lab" && $3 == private ]] || return 2
    [[ $(stat -c '%a' -- "$2") == 700 ]] || install_error '安装目录权限必须为 0700'
}
live_network_cleanup() { printf 'unexpected cleanup\n' > network-cleanup.log; }
trap 'install_on_exit "$?"' EXIT
install_network_open
"#,
                "installer-network-directory-test",
            ])
            .arg(inputs.join("runtime.sh"))
            .output()
            .unwrap();
        rejected(output, diagnostic);
        let retained = fs::metadata(&network).unwrap();
        assert_eq!(retained.ino(), original.ino());
        assert_eq!(retained.mode() & 0o777, mode);
        assert!(fs::read_dir(&network).unwrap().next().is_none());
        assert!(!site.path().join("network-cleanup.log").exists());
    }
}

#[test]
fn install_preview_reports_the_disabled_target_connection() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight(
        r#"
use_module 'network/networkmanager', connections: {
  manual: { type: :ethernet, interface: 'enp1s0', autoconnect: false },
  automatic: { type: :ethernet, interface: 'enp2s0' }
}
"#,
    );
    let report = checked(site.livecd(&["plan", "--online"]));
    assert!(
        report.contains("目标连接 'manual' 已关闭自动连接"),
        "{report}"
    );
    assert!(
        !report.contains("目标连接 'automatic' 已关闭自动连接"),
        "{report}"
    );
    let network: Value =
        serde_json::from_slice(&fs::read(inputs.join("network.json")).unwrap()).unwrap();
    assert_eq!(network["connections"]["manual"]["autoconnect"], false);
    let skipped = checked(site.preflight(&inputs, "no-autoconnect", &[]));
    assert_eq!(
        serde_json::from_str::<Value>(&skipped).unwrap(),
        serde_json::json!(["manual"])
    );

    let package = fs::read(inputs.join("bundle.tar.zst")).unwrap();
    let bundle = read_verified(&package, &format!("{:x}", Sha256::digest(&package))).unwrap();
    assert!(bundle.blobs.values().any(|blob| {
        String::from_utf8_lossy(blob)
            .lines()
            .any(|line| line == "autoconnect=false")
    }));
    checked(
        Command::new(program("python3").unwrap())
            .args([
                "-I",
                "-B",
                "-c",
                r#"
import json
from pathlib import Path
import runpy
import sys

fixture = Path(sys.argv[1])
network = runpy.run_path(str(fixture / 'network.py'))
connections = json.loads((fixture / 'network.json').read_bytes())['connections']
profiles, controllers = network['plan_connections'](connections)
assert set(profiles) == {'manual', 'automatic'} and not controllers
"#,
            ])
            .arg(inputs)
            .output()
            .unwrap(),
    );
}

fn preview_decision(report: &str, object: &str, decision: &str) {
    assert!(
        report
            .lines()
            .any(|line| line.trim_start().starts_with(object) && line.contains(decision)),
        "expected {object:?} to show {decision:?}: {report}"
    );
}

#[test]
fn preview_keeps_disk_tables_and_only_rebuilds_selected_partitions() {
    let site = Workspace::new();
    fs::write(
        site.path().join("workspace/hosts/lab.rb"),
        r#"
disks do
  disk :system, device: :runtime, preset: :gpt_xfs
  disk :archive, device: :runtime do
    gpt do
      partition :saved, size: '1GiB' do
        filesystem :ext4, mountpoint: '/data/saved'
      end
      partition :replace, size: :remaining do
        filesystem :ext4, mountpoint: '/data/replace'
      end
    end
  end
end
"#,
    )
    .unwrap();
    checked(site.generate());
    let report = checked(site.livecd(&[
        "plan",
        "--online",
        "--keep",
        "system",
        "--format-data",
        "archive",
        "--rebuild",
        "archive/replace",
    ]));
    preview_decision(&report, "root:", "重建");
    preview_decision(&report, "esp:", "保留");
    preview_decision(&report, "saved:", "保留");
    preview_decision(&report, "replace:", "重建");
}

#[test]
fn preview_rebuilds_btrfs_root_subvolume_inside_a_retained_parent() {
    let site = Workspace::new();
    checked(site.generate());
    let report = checked(site.livecd(&[
        "plan",
        "--online",
        "--keep",
        "system",
        "--rebuild",
        "system/root/@cache",
    ]));
    preview_decision(&report, "root:", "保留");
    preview_decision(&report, "'/' '@root'", "重建");
    preview_decision(&report, "'/home' '@home'", "保留");
    preview_decision(&report, "'/var/cache' '@cache'", "重建");
    rejected(
        site.livecd(&[
            "plan",
            "--online",
            "--keep",
            "system",
            "--rebuild",
            "system/root",
        ]),
        "子卷",
    );
}

#[test]
fn resume_validates_the_private_key_before_writing_to_a_prepared_target() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight("");
    let identity = site.path().join("original-identity");
    let mount = site.path().join("target-root");
    let repo = mount.join("etc/dotm");
    let target = repo.join(".current/age.txt");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    for (path, mode) in [
        (repo.as_path(), 0o771),
        (target.parent().unwrap(), 0o755),
        (&mount.join("etc"), 0o755),
    ] {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    fs::write(&identity, b"synthetic immutable identity").unwrap();
    let ownership_fixture = inputs.join("fixture-ownership.py");
    fs::write(
        &ownership_fixture,
        r#"
import os
import runpy
import sys
from types import SimpleNamespace

script, *args = sys.argv[1:]
repo = os.stat(os.path.join(args[1], "etc/dotm"))
fstat = os.fstat

def fixture_stat(fd):
    stat = fstat(fd)
    gid = 34567 if (stat.st_dev, stat.st_ino) == (repo.st_dev, repo.st_ino) else 0
    return SimpleNamespace(st_uid=0, st_gid=gid, st_mode=stat.st_mode,
                           st_dev=stat.st_dev, st_size=stat.st_size, st_nlink=stat.st_nlink)

os.fstat = fixture_stat
sys.argv = [script, *args]
runpy.run_path(script, run_name="__main__")
"#,
    )
    .unwrap();

    let preflight = |level: &str, disks_complete: &str| {
        Command::new(&site.bash)
            .env("PATH", site.path().join("bin"))
            .args([
                "-c",
                r#"
INSTALL_DIR=${1%/*}
source "$INSTALL_DIR/preflight.sh"
source "$1"
INSTALL_LEVEL=$4
REINSTALL_COMPLETE=$5
INSTALL_IDENTITY=$2
CLEANUP_TEMP=$3
REINSTALL_MOUNT_ACTION=(rebuild)
assert_safe_path() { [[ -d $1 && ! -L $1 ]]; }
reinstall_path_mount() { printf '0\n'; }
reinstall_open_inspection() { return 0; }
reinstall_mount_relative() { printf '%s%s\n' "$CLEANUP_TEMP" "$2"; }
reinstall_close_inspection() { return 0; }
install_inspect_repository_group() { INSTALL_REPO_GID=34567; }
# Model root ownership on unprivileged hosts. Keep real modes, links and contents.
python3() {
    local isolation=$1
    shift
    command python3 "$isolation" "$INSTALL_DIR/fixture-ownership.py" "$@"
}
install_preflight_key
"#,
                "installer-resume-key-test",
            ])
            .arg(inputs.join("runtime.sh"))
            .arg(&identity)
            .arg(&mount)
            .arg(level)
            .arg(disks_complete)
            .output()
            .unwrap()
    };

    checked(preflight("2", "0"));
    checked(preflight("2", "1"));
    rejected(preflight("3", "1"), "工作区私钥");
    assert!(!target.exists());
    fs::write(&target, b"another synthetic identity").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    checked(preflight("2", "0"));
    rejected(preflight("2", "1"), "工作区私钥");
    rejected(preflight("3", "1"), "工作区私钥");
    assert_eq!(fs::read(&target).unwrap(), b"another synthetic identity");
    fs::write(&target, fs::read(&identity).unwrap()).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    rejected(preflight("3", "1"), "工作区私钥");
    assert_eq!(fs::metadata(&target).unwrap().mode() & 0o777, 0o644);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    checked(preflight("2", "1"));
    checked(preflight("3", "1"));
}

#[test]
fn install_rejects_incompatible_system_mount_options_but_disk_generate_accepts_them() {
    let noexec_root = r#"
disks do
  disk :system, device: :runtime, preset: :gpt_xfs, mount_options: ['noexec']
end
"#;
    let auxiliary = |mount: &str| {
        format!(
            r#"
disks do
  disk :system, device: :runtime, preset: :gpt_xfs
  disk :aux, device: :runtime do
    gpt do
      partition :system_files, size: '4GiB' do
        filesystem :ext4, mountpoint: '{mount}', mount_options: ['ro']
      end
    end
  end
end
"#
        )
    };
    let mut accepted = Vec::new();
    for (declaration, mount, option) in [
        (noexec_root.to_owned(), "/", "noexec"),
        (auxiliary("/usr"), "/usr", "ro"),
        (auxiliary("/var"), "/var", "ro"),
        (
            auxiliary("/var/cache/pacman/pkg"),
            "/var/cache/pacman/pkg",
            "ro",
        ),
        (
            auxiliary("/var/lib/pacman/local"),
            "/var/lib/pacman/local",
            "ro",
        ),
        (
            auxiliary("/etc/pacman.d/gnupg"),
            "/etc/pacman.d/gnupg",
            "ro",
        ),
        (auxiliary("/var/lib/dotm"), "/var/lib/dotm", "ro"),
        (
            auxiliary("/etc/systemd/system/sysinit.target.wants"),
            "/etc/systemd/system/sysinit.target.wants",
            "ro",
        ),
    ] {
        let site = Workspace::new();
        fs::write(site.path().join("workspace/hosts/lab.rb"), declaration).unwrap();
        checked(site.dotm(&[
            "disk",
            "script",
            "--host",
            "lab",
            "--output",
            "../disk-lab.sh",
        ]));
        assert!(site.path().join("disk-lab.sh").is_file());
        let output = site.generate();
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        if output.status.success() {
            accepted.push((mount, option));
            continue;
        }
        assert!(
            diagnostic.contains(mount) && diagnostic.contains(option),
            "{diagnostic}"
        );
        assert!(!site.path().join(SCRIPT).exists());
    }
    assert!(accepted.is_empty(), "installer accepted {accepted:?}");
}

#[test]
fn install_rejects_mounts_at_and_below_the_native_boot_binding_file() {
    for mount in [
        "/var/lib/dotm/boot-binding.json",
        "/var/lib/dotm/boot-binding.json/child",
        "/etc/systemd/system/sysinit.target.wants/systemd-boot-update.service",
    ] {
        let site = Workspace::new();
        fs::write(
            site.path().join("workspace/hosts/lab.rb"),
            format!(
                r#"
disks do
  disk :system, device: :runtime, preset: :gpt_xfs
  disk :aux, device: :runtime do
    gpt do
      partition :system_files, size: '4GiB' do
        filesystem :ext4, mountpoint: '{mount}'
      end
    end
  end
end
"#
            ),
        )
        .unwrap();
        checked(site.dotm(&[
            "disk",
            "script",
            "--host",
            "lab",
            "--output",
            "../disk-lab.sh",
        ]));
        rejected(site.generate(), mount);
        assert!(!site.path().join(SCRIPT).exists());
    }
}

#[test]
fn install_accepts_btrfs_home_and_restrictive_data_mount_options() {
    let site = Workspace::new();
    fs::write(
        site.path().join("workspace/hosts/lab.rb"),
        r#"
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, home: true,
       snapper: {root: true, home: true}
  disk :archive, device: :runtime do
    gpt do
      partition :data, size: '64MiB' do
        filesystem :ext4, mountpoint: '/archive', mount_options: ['ro', 'noexec', 'nodev']
      end
    end
  end
end
"#,
    )
    .unwrap();
    checked(site.generate());
    let report = checked(site.livecd(&["plan", "--online", "--preserve-data"]));
    preview_decision(&report, "'/home' '@home'", "保留");
    preview_decision(&report, "data:", "保留");
}

#[test]
fn install_rejects_declarations_that_replace_snapper_history_or_transaction_state() {
    for path in [
        "/var/lib/dotm/snapper/config.root",
        "/var/lib/dotm/state/state.db",
        "/var/lib/dotm/state/state.db-wal",
        "/var/lib/dotm/state/state.db-shm",
        "/var/lib/dotm/install.lock",
        "/var/lib/dotm/login-shells.db",
    ] {
        let site = Workspace::new();
        fs::write(
            site.path().join("workspace/hosts/lab.rb"),
            format!(
                r#"
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, snapper: {{root: true}}
end
file '{path}', content: 'fixture contents'
"#
            ),
        )
        .unwrap();
        let output = site.generate();
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "installer accepted a file at {path}"
        );
        assert!(
            diagnostic.contains(path) && diagnostic.contains("conflict"),
            "{diagnostic}"
        );
        assert!(!site.path().join(SCRIPT).exists());
    }
}

#[test]
fn install_preflight_rejects_an_unlocked_account_without_a_usable_password_hash() {
    for other_accounts in ["account 'root', locked: true\n", "account 'bob'\n"] {
        let site = Workspace::new();
        let inputs =
            site.unpack_preflight(&format!("{other_accounts}account 'alice', locked: false\n"));
        let output = site.preflight(&inputs, "accounts", &[]);
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "installation accepted an unlocked alice without a password hash"
        );
        assert!(
            diagnostic.contains("alice") && diagnostic.contains("password"),
            "{diagnostic}"
        );
    }
}

#[test]
fn install_preflight_accepts_direct_login_hash_without_secrets_and_rejects_non_login_hash() {
    let hash_out = Command::new("openssl")
        .args(["passwd", "-6", "-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(b"test-password\n")?;
            child.wait_with_output()
        })
        .unwrap();
    assert!(hash_out.status.success());
    let valid_hash = String::from_utf8(hash_out.stdout)
        .unwrap()
        .trim_end_matches(['\r', '\n'])
        .to_owned();

    let site = Workspace::new();
    let inputs = site.unpack_preflight(&format!(
        "account 'alice', password_hash: '{valid_hash}', locked: false\n"
    ));
    assert!(!inputs.join("secrets").exists());
    checked(site.preflight(&inputs, "accounts", &[]));
    let accounts: Value =
        serde_json::from_slice(&fs::read(inputs.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(accounts["alice"]["credential"], true);

    let bad_site = Workspace::new();
    let bad_inputs = bad_site
        .unpack_preflight("account 'alice', password_hash: '$123456789012', locked: false\n");
    let bad_output = bad_site.preflight(&bad_inputs, "accounts", &[]);
    assert!(!bad_output.status.success());
}

#[test]
fn install_capacity_counts_post_format_space_only_for_pending_formats() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight("");
    fs::write(inputs.join("target-space.tsv"), "0\t67108864\n").unwrap();
    let trace = site.path().join("space-check.log");
    for (mode, formatting_pending) in [
        ("partition", true),
        ("disk", true),
        ("keep", false),
        ("completed", false),
    ] {
        fs::write(&trace, "").unwrap();
        let result = Command::new(&site.bash)
            .current_dir(site.path())
            .env("PATH", site.path().join("bin"))
            .args([
                "-c",
                r#"
source "$1/preflight.sh"
source "$1/runtime.sh"
INSTALL_DIR=$1
M_PART=(0)
M_PATH=(/)
P_DISK=(0)
VERIFIED_UUID=(old-xfs-uuid)
VERIFIED_PATH=(/dev/fixture)
REINSTALL_PART_ACTION=(rebuild)
REINSTALL_STAGE_PART=()
REINSTALL_STAGE_DISK=()
REINSTALL_POSITION=0
case $2 in
    partition) REINSTALL_STAGE_PART[0]=0 ;;
    disk) REINSTALL_STAGE_DISK[0]=0 ;;
    keep) REINSTALL_PART_ACTION[0]=keep ;;
    completed) REINSTALL_STAGE_PART[0]=0; REINSTALL_POSITION=1 ;;
esac
compute_layout() {
    printf 'prospective capacity\n' >> space-check.log
    EXPECTED_SECTORS=(262144)
}

reinstall_open_partition() {
    printf 'existing capacity\n' >> space-check.log
    CLEANUP_TEMP=$PWD
}
reinstall_close_inspection() { return 0; }
df() { printf 'Available\n33554432\n'; }
install_check_space
"#,
                "installer-capacity-test",
            ])
            .arg(&inputs)
            .arg(mode)
            .output()
            .unwrap();
        if formatting_pending {
            checked(result);
            assert_eq!(
                fs::read_to_string(&trace).unwrap(),
                "prospective capacity\n"
            );
        } else {
            rejected(result, "挂载点 / 至少需要 64 MiB");
            assert_eq!(fs::read_to_string(&trace).unwrap(), "existing capacity\n");
        }
    }
}

#[test]
fn install_space_budget_charges_the_pacman_database_to_the_local_mount() {
    let site = Workspace::new();
    let inputs = site.unpack_host_preflight(
        r#"
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs
  disk :alpm, device: :runtime do
    gpt do
      partition :local, size: '128MiB' do
        filesystem :ext4, mountpoint: '/var/lib/pacman/local'
      end
    end
  end
end
"#,
    );
    let layout: Value =
        serde_json::from_slice(&fs::read(inputs.join("layout.json")).unwrap()).unwrap();
    let local = layout["mounts"]
        .as_array()
        .unwrap()
        .iter()
        .position(|entry| entry["path"] == "/var/lib/pacman/local")
        .unwrap();
    let resources = site.path().join("resources");
    let boot = site.path().join("boot");
    fs::create_dir(&resources).unwrap();
    fs::create_dir(&boot).unwrap();
    fs::write(
        resources.join("manifest.json"),
        br#"{"packages":[],"files":[],"rust":[]}"#,
    )
    .unwrap();
    fs::write(boot.join("boot.json"), br#"{"esp":{"mountpoint":"/boot","minimum_bytes":536870912},"kernels":["linux"],"strategy":"systemd-boot-native"}"#).unwrap();
    let result = checked(
        Command::new(program("python3").unwrap())
            .args(["-I", "-B"])
            .arg(site.extract_payload(&inputs, "mounts.py"))
            .arg("space")
            .arg(resources)
            .arg(&inputs)
            .arg(boot)
            .output()
            .unwrap(),
    );
    let allocation = result.lines().find_map(|line| {
        let (index, bytes) = line.split_once('\t')?;
        (index.parse::<usize>().ok()? == local).then(|| bytes.parse::<u64>().unwrap())
    });
    assert_eq!(allocation, Some(8 * 1024 * 1024), "{result}");
}

#[test]
fn resume_without_databases_only_accepts_a_genuinely_unstarted_configuration() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight("");
    let script = site.extract_payload(&inputs, "install_state.py");
    let target = site.path().join("target");
    let recovery = site.path().join("recovery");
    fs::create_dir(&target).unwrap();
    fs::create_dir(&recovery).unwrap();
    let configuration = recovery.join("configuration.json");
    let id = "a".repeat(32);
    let bundle = format!(
        "{:x}",
        Sha256::digest(fs::read(inputs.join("bundle.tar.zst")).unwrap())
    );
    let verify = || {
        Command::new(program("python3").unwrap())
            .args([
                "-I",
                "-B",
                "-c",
                r#"
import os
from pathlib import Path
import runpy
import stat
import sys

script, target, recovery, install_id, bundle = sys.argv[1:]
target = Path(target)
recovery = Path(recovery)
root_owned = {target, recovery, recovery / 'configuration.json'}

def trusted_fixture_metadata(read):
    def metadata(path, *args, **kwargs):
        value = read(path, *args, **kwargs)
        if path in root_owned:
            fields = list(value)
            fields[stat.ST_UID] = 0
            return os.stat_result(fields)
        return value
    return metadata

Path.stat = trusted_fixture_metadata(Path.stat)
Path.lstat = trusted_fixture_metadata(Path.lstat)
check = runpy.run_path(script)['check_progress']
try:
    check('precheck', target, recovery, 'lab', install_id, bundle,
          physical=target / 'var/lib/dotm/state/state.db')
except ValueError as error:
    raise SystemExit(str(error))
"#,
            ])
            .arg(&script)
            .arg(&target)
            .arg(&recovery)
            .arg(&id)
            .arg(&bundle)
            .output()
            .unwrap()
    };
    checked(verify());
    let recorded = serde_json::to_vec(&serde_json::json!({
        "schema": 1, "install_id": id, "succeeded": false,
        "actions": [{"name": "initialize", "status": "succeeded", "source": []}],
        "services": []
    }))
    .unwrap();
    fs::write(&configuration, &recorded).unwrap();
    fs::set_permissions(&configuration, fs::Permissions::from_mode(0o600)).unwrap();
    rejected(verify(), "缺少已报告成功动作的恢复凭证");
    assert_eq!(fs::read(configuration).unwrap(), recorded);
    assert!(!recovery.join("target-progress.json").exists());
    assert!(!target.join("var/lib/dotm/state/state.db").exists());
}

#[test]
fn installer_plan_and_stage_output_format_cleanly_and_respect_no_color() {
    let site = Workspace::new();
    checked(site.generate());

    let plain = checked(site.livecd(&["plan", "--online"]));
    for section in [
        "=== dotm 安装预览：lab ===",
        "[概览]",
        "[软件]",
        "[策略]",
        "[磁盘]",
        "[说明]",
    ] {
        assert!(plain.contains(section), "missing {section:?} in:\n{plain}");
    }
    assert!(
        !plain.contains('\x1b'),
        "unexpected ANSI escape in non-TTY plan output:\n{plain}"
    );

    let run_pty = |extra_env: &str| {
        let output = Command::new(program("python3").unwrap())
            .current_dir(site.path())
            .args([
                "-c",
                r#"
import errno, os, pty, sys
env = {
    "HOME": sys.argv[1],
    "PATH": sys.argv[2],
    "LC_ALL": "C",
    "TERM": "xterm-256color",
}
if sys.argv[4]:
    k, v = sys.argv[4].split("=", 1)
    env[k] = v
pid, fd = pty.fork()
if pid == 0:
    os.execve(sys.argv[3], [sys.argv[3], "install-lab.sh", "plan", "--online"], env)
chunks = []
while True:
    try:
        data = os.read(fd, 8192)
    except OSError as e:
        if e.errno == errno.EIO:
            break
        raise
    if not data:
        break
    chunks.append(data)
os.close(fd)
_, status = os.waitpid(pid, 0)
assert os.waitstatus_to_exitcode(status) == 0, chunks
sys.stdout.buffer.write(b"".join(chunks))
"#,
            ])
            .arg(site.path().join("home"))
            .arg(site.path().join("bin"))
            .arg(&site.bash)
            .arg(extra_env)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };

    let colored = run_pty("");
    assert!(
        colored.contains("\x1b["),
        "expected ANSI styling on TTY:\n{colored}"
    );
    assert!(
        colored.contains("=== dotm 安装预览：lab ==="),
        "expected contiguous title:\n{colored}"
    );

    let no_color = run_pty("NO_COLOR=1");
    assert!(
        !no_color.contains('\x1b'),
        "NO_COLOR=1 must disable ANSI styling on TTY:\n{no_color}"
    );
}

#[test]
fn console_login_confirmation_uses_chinese_yes_no_prompt() {
    let site = Workspace::new();
    let inputs = site.unpack_preflight("");
    let python = program("python3").unwrap();

    for (reply, expect_ok) in [
        ("y", true),
        ("Y", true),
        ("yes", true),
        ("", false),
        ("n", false),
        ("LOGIN root", false),
    ] {
        let output = Command::new(&python)
            .current_dir(site.path())
            .args([
                "-c",
                r#"
import errno, os, pty, select, sys

bash, runtime, reply = sys.argv[1:4]
script = """
source "${1%/*}/preflight.sh"
source "$1"
INSTALL_DIR=/tmp
INSTALL_LEVEL=0
INSTALL_RESUME_CONTEXT=''
install_metadata() {
    if [[ $1 == login ]]; then
        printf 'root initial\n'
        return 0
    fi
    if [[ $1 == password ]]; then
        printf 'PASSWORD_PROMPT_REACHED %s\n' "$3"
        return 0
    fi
    return 1
}
install_login_preflight
"""
pid, fd = pty.fork()
if pid == 0:
    os.execv(bash, [bash, "-c", script, "login-confirm-test", runtime])

chunks = bytearray()
answered = False
while True:
    if not select.select([fd], [], [], 5)[0]:
        raise SystemExit("timeout waiting for login prompt")
    try:
        data = os.read(fd, 4096)
    except OSError as error:
        if error.errno == errno.EIO:
            break
        raise
    if not data:
        break
    chunks.extend(data)
    if not answered and b"[y/N] " in chunks:
        os.write(fd, (reply + "\n").encode())
        answered = True
os.close(fd)
_, status = os.waitpid(pid, 0)
sys.stdout.buffer.write(bytes(chunks))
sys.exit(os.waitstatus_to_exitcode(status))
"#,
            ])
            .arg(&site.bash)
            .arg(inputs.join("runtime.sh"))
            .arg(reply)
            .output()
            .unwrap();
        let transcript = String::from_utf8_lossy(&output.stdout);
        assert!(
            transcript.contains("确认本地控制台登录账号：root（设置初始密码）。是否继续？[y/N] "),
            "reply={reply:?}: {transcript}"
        );
        assert!(
            !transcript.contains("Type exactly:"),
            "reply={reply:?}: unexpected legacy prompt in {transcript}"
        );
        if expect_ok {
            assert!(
                output.status.success(),
                "reply={reply:?} failed: {transcript}"
            );
            assert!(
                transcript.contains("PASSWORD_PROMPT_REACHED root"),
                "reply={reply:?}: {transcript}"
            );
        } else {
            assert!(
                !output.status.success(),
                "reply={reply:?} unexpectedly succeeded: {transcript}"
            );
            assert!(
                transcript.contains("已取消本地登录确认")
                    && !transcript.contains("PASSWORD_PROMPT_REACHED"),
                "reply={reply:?}: {transcript}"
            );
        }
    }
}
