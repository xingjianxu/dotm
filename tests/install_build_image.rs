use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};
use tempfile::TempDir;

fn build_image_py() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/install_cli/build_image.py")
}

fn installer_py() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/install_cli/installer.py")
}

fn find_program(name: &str) -> PathBuf {
    let path_var = env::var_os("PATH").expect("PATH must be set");
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && meta.permissions().mode() & 0o111 != 0
        {
            return candidate;
        }
    }
    panic!("required executable {name:?} not found in PATH");
}

fn write_json(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn write_executable(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn run_plan(dir: &Path, name: &str, layout: Value) -> Output {
    let case_dir = dir.join(name);
    fs::create_dir_all(&case_dir).unwrap();
    write_json(&case_dir.join("layout.json"), &layout);
    write_json(
        &case_dir.join("install.json"),
        &json!({
            "schema": 1,
            "host": "lab",
            "kernels": ["linux"],
            "kernel_params": [],
        }),
    );
    Command::new("python3")
        .arg("-I")
        .arg(build_image_py())
        .arg("plan")
        .arg(&case_dir)
        .output()
        .unwrap()
}

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let ws = Self(tempfile::tempdir().unwrap());
        ws.put(
            "repo/hosts/lab.rb",
            "disks do\n  disk :system, device: :runtime, preset: :gpt_btrfs\nend\n",
        );
        fs::create_dir_all(ws.path("repo/subdir")).unwrap();
        fs::create_dir_all(ws.path("home")).unwrap();
        ws
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.path().join(relative)
    }

    fn put(&self, relative: &str, data: impl AsRef<[u8]>) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn dotm(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dotm"))
            .current_dir(self.path("repo/subdir"))
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_STATE_HOME", self.path("state"))
            .args(args)
            .output()
            .unwrap()
    }
}

#[test]
fn run_install_apply_isolates_stdout_and_emits_summary_to_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let description = tmp.path().join("description");
    let root = tmp.path().join("root");
    let state_dir = tmp.path().join("state");
    let bundle = tmp.path().join("bundle.tar.zst");
    fs::create_dir_all(&description).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    fs::write(&bundle, b"stub-bundle").unwrap();

    write_json(&description.join("install.json"), &json!({"host": "lab"}));
    fs::copy(installer_py(), description.join("installer.py")).unwrap();
    fs::write(
        description.join("install_state.py"),
        "import sys\nassert sys.argv[1] in ('begin', 'capture')\n",
    )
    .unwrap();
    fs::write(
        description.join("apply.sh"),
        r#"install_apply() {
  local install_id="$2"
  printf '%s\n' "{\"schema_version\":1,\"command\":\"install-apply\",\"install_id\":\"${install_id}\",\"hosts\":[{\"exit_code\":0,\"actions\":[{\"name\":\"demo-action\",\"status\":\"succeeded\",\"sources\":[{\"path\":\"hosts/lab.rb\",\"line\":12}]}],\"systemd_units\":[{\"name\":\"sshd.service\",\"enablement_status\":\"on_boot\",\"enabled\":{\"after\":true}}]}]}"
}
"#,
    )
    .unwrap();

    let script = r#"
import importlib.util
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("build_image", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.run_install_apply(
    Path(sys.argv[2]),
    Path(sys.argv[3]),
    "0123456789abcdef0123456789abcdef",
    Path(sys.argv[4]),
    "a" * 64,
    Path(sys.argv[5]),
)
"#;

    let output = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(script)
        .arg(build_image_py())
        .arg(&description)
        .arg(&root)
        .arg(&bundle)
        .arg(&state_dir)
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "unexpected failure: {stderr}");
    assert!(
        output.stdout.is_empty(),
        "stdout must stay empty to avoid polluting JSON summary, got: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(stderr.contains("demo-action"), "{stderr}");
    assert!(stderr.contains("成功"), "{stderr}");
    assert!(stderr.contains("sshd.service"), "{stderr}");
    assert!(stderr.contains("重启后生效"), "{stderr}");

    let summary: Value =
        serde_json::from_slice(&fs::read(state_dir.join("configuration.json")).unwrap()).unwrap();
    assert_eq!(summary["succeeded"], true);
    assert!(!state_dir.join("configuration.raw").exists());
    assert!(!state_dir.join("configuration.err").exists());
}

#[test]
fn run_install_apply_preserves_stderr_and_json_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let runner = r#"
import importlib.util
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("build_image", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
try:
    mod.run_install_apply(
        Path(sys.argv[2]),
        Path(sys.argv[3]),
        "0123456789abcdef0123456789abcdef",
        Path(sys.argv[4]),
        "b" * 64,
        Path(sys.argv[5]),
    )
except mod.ImageError as err:
    print(str(err), file=sys.stderr)
    sys.exit(42)
sys.exit(0)
"#;

    // Case 1: apply.sh exits non-zero with empty stdout and diagnostic on stderr.
    // install_state.py capture must not run or mask the stderr diagnostic.
    {
        let case = tmp.path().join("stderr-only");
        let description = case.join("description");
        let root = case.join("root");
        let state_dir = case.join("state");
        let bundle = case.join("bundle.tar.zst");
        let state_log = case.join("install_state.log");
        fs::create_dir_all(&description).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(&bundle, b"stub-bundle").unwrap();

        write_json(&description.join("install.json"), &json!({"host": "lab"}));
        fs::copy(installer_py(), description.join("installer.py")).unwrap();
        fs::write(
            description.join("install_state.py"),
            format!(
                "from pathlib import Path\nimport sys\nwith Path({:?}).open('a') as f:\n    f.write(sys.argv[1] + '\\n')\nif sys.argv[1] == 'capture':\n    print('MASKED_CAPTURE_ERROR', file=sys.stderr)\n    sys.exit(99)\n",
                state_log
            ),
        )
        .unwrap();
        fs::write(
            description.join("apply.sh"),
            "install_apply() {\n  echo 'apply boom: missing decryption key' >&2\n  return 1\n}\n",
        )
        .unwrap();

        let output = Command::new("python3")
            .arg("-I")
            .arg("-c")
            .arg(runner)
            .arg(build_image_py())
            .arg(&description)
            .arg(&root)
            .arg(&bundle)
            .arg(&state_dir)
            .output()
            .unwrap();

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(42), "{stderr}");
        assert!(stderr.contains("镜像内配置应用失败"), "{stderr}");
        assert!(
            stderr.contains("apply boom: missing decryption key"),
            "{stderr}"
        );
        assert!(!stderr.contains("MASKED_CAPTURE_ERROR"), "{stderr}");
        assert_eq!(fs::read_to_string(&state_log).unwrap(), "begin\n");
    }

    // Case 2: apply.sh outputs JSON with hosts[0].errors and empty stderr.
    {
        let case = tmp.path().join("json-errors");
        let description = case.join("description");
        let root = case.join("root");
        let state_dir = case.join("state");
        let bundle = case.join("bundle.tar.zst");
        fs::create_dir_all(&description).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(&bundle, b"stub-bundle").unwrap();

        write_json(&description.join("install.json"), &json!({"host": "lab"}));
        fs::copy(installer_py(), description.join("installer.py")).unwrap();
        fs::write(
            description.join("install_state.py"),
            "import sys\nassert sys.argv[1] in ('begin', 'capture')\n",
        )
        .unwrap();
        fs::write(
            description.join("apply.sh"),
            r#"install_apply() {
  local install_id="$2"
  printf '%s\n' "{\"schema_version\":1,\"command\":\"install-apply\",\"install_id\":\"${install_id}\",\"hosts\":[{\"exit_code\":1,\"errors\":[\"failed to write /etc/foo: permission denied\"],\"actions\":[],\"systemd_units\":[]}]}"
  return 1
}
"#,
        )
        .unwrap();

        let output = Command::new("python3")
            .arg("-I")
            .arg("-c")
            .arg(runner)
            .arg(build_image_py())
            .arg(&description)
            .arg(&root)
            .arg(&bundle)
            .arg(&state_dir)
            .output()
            .unwrap();

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(42), "{stderr}");
        assert!(stderr.contains("镜像内配置应用失败"), "{stderr}");
        assert!(
            stderr.contains("failed to write /etc/foo: permission denied"),
            "{stderr}"
        );
    }
}

#[test]
fn check_required_tools_succeeds_without_snapper_or_systemd_repart() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();

    for tool in [
        "sfdisk",
        "losetup",
        "partx",
        "mkfs.fat",
        "blkid",
        "findmnt",
        "mount",
        "umount",
        "mountpoint",
        "arch-chroot",
        "pacman",
        "pacman-key",
        "bootctl",
        "jq",
        "bsdtar",
        "openssl",
        "chpasswd",
        "unshare",
        "flock",
        "sync",
        "zstd",
        "btrfs",
        "mkfs.btrfs",
    ] {
        write_executable(&bin.join(tool), "#!/bin/sh\nexit 0\n");
    }
    assert!(!bin.join("snapper").exists());
    assert!(!bin.join("systemd-repart").exists());

    let python3 = find_program("python3");
    let script = r#"
import importlib.util
import shutil
import sys

assert shutil.which("snapper") is None
assert shutil.which("systemd-repart") is None
spec = importlib.util.spec_from_file_location("build_image", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.check_required_tools({"root_fs": "btrfs", "has_snapshots": True})
"#;

    let output = Command::new(&python3)
        .env("PATH", &bin)
        .arg("-I")
        .arg("-c")
        .arg(script)
        .arg(build_image_py())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "expected check_required_tools to pass without snapper/systemd-repart: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn image_disk_metadata_keeps_deferred_partuuid_and_root_growfs() {
    if !nix::unistd::geteuid().is_root() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("etc")).unwrap();
    fs::create_dir_all(tmp.path().join("var/lib")).unwrap();
    let script = r#"
import importlib.util
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("build_image", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
layout = {
    "partitions": [
        {"name": "esp", "fs": "vfat"},
        {"name": "root", "fs": "ext4"},
        {"name": "swap", "fs": "swap"},
    ],
    "mounts": [
        {"part": 1, "path": "/", "options": "defaults", "subvol": ""},
        {"part": 0, "path": "/boot", "options": "umask=0077", "subvol": ""},
        {"part": 2, "path": "none", "options": "defaults", "subvol": ""},
    ],
}
plan = {
    "disk": "system",
    "esp_index": 0,
    "root_index": 1,
    "extras": [{"index": 2, "partuuid": "33333333-3333-3333-3333-333333333333"}],
}
mod.publish_image_disks(
    Path(sys.argv[2]), Path(sys.argv[3]), "lab", layout, plan,
    ("1111-2222", "11111111-1111-1111-1111-111111111111"),
    ("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "22222222-2222-2222-2222-222222222222"),
)
"#;
    let output = Command::new("python3")
        .args(["-I", "-B", "-c", script])
        .arg(build_image_py())
        .arg(installer_py())
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let contents = fs::read_to_string(tmp.path().join("etc/fstab")).unwrap();
    assert_eq!(
        contents,
        concat!(
            "# BEGIN dotm managed disks\n",
            "UUID=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\t/\text4\tdefaults,x-systemd.growfs\t0\t1\n",
            "UUID=1111-2222\t/boot\tvfat\tumask=0077\t0\t2\n",
            "PARTUUID=33333333-3333-3333-3333-333333333333\tnone\tswap\tsw\t0\t0\n",
            "# END dotm managed disks\n"
        )
    );
    let path = tmp.path().join("var/lib/dotm/disk-binding.json");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    let binding: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        binding,
        json!({
            "schema": 1,
            "host": "lab",
            "partitions": [
                {"disk": "system", "partition": "esp", "fs": "vfat", "uuid": "1111-2222",
                 "partuuid": "11111111-1111-1111-1111-111111111111"},
                {"disk": "system", "partition": "root", "fs": "ext4",
                 "uuid": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
                 "partuuid": "22222222-2222-2222-2222-222222222222"},
                {"disk": "system", "partition": "swap", "fs": "swap", "uuid": "",
                 "partuuid": "33333333-3333-3333-3333-333333333333"},
            ],
        })
    );
}

#[test]
fn image_prepares_copy_sources_after_configuration_without_following_symlinks() {
    let fixture = tempfile::tempdir().unwrap();
    let script = r#"
import importlib.util
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("build_image", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

root = Path(sys.argv[2]) / "root"
root.mkdir()
external = root.parent / "external"
external.mkdir()
existing = root / "existing" / "library"
existing.mkdir(parents=True)
existing.chmod(0o750)
payload = existing / "entry.txt"
payload.write_text("declared contents", encoding="utf-8")
def plan(path, fs="ext4"):
    return {"extras": [{"fs": fs, "mounts": [{"path": path}]}]}

mod.prepare_repart_copy_sources(root, plan("/archive/data"))
assert (root / "archive/data").is_dir()
assert (root / "archive/data").stat().st_mode & 0o777 == 0o755
mod.prepare_repart_copy_sources(root, plan("/existing/library"))
assert existing.stat().st_mode & 0o777 == 0o750
assert payload.read_text(encoding="utf-8") == "declared contents"
mod.prepare_repart_copy_sources(root, plan("none", "swap"))
assert not (root / "none").exists()

(root / "link").symlink_to(external, target_is_directory=True)
(root / "file").write_text("preserve", encoding="utf-8")
for path in ("/link", "/link/nested", "/file"):
    try:
        mod.prepare_repart_copy_sources(root, plan(path))
    except mod.ImageError as err:
        assert path in str(err), str(err)
    else:
        raise AssertionError(f"accepted unsafe CopyFiles source {path}")
assert list(external.iterdir()) == []
assert (root / "file").read_text(encoding="utf-8") == "preserve"
"#;
    let output = Command::new("python3")
        .args(["-I", "-B", "-c", script])
        .arg(build_image_py())
        .arg(fixture.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn validate_plan_and_render_repart_configs_edge_cases() {
    let tmp = tempfile::tempdir().unwrap();

    // Non-(1, 2) ESP/root partition numbers must be rejected.
    let bad_nums = run_plan(
        tmp.path(),
        "non-canonical-nums",
        json!({
            "schema": 1,
            "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
            "partitions": [
                {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                {"disk": 0, "num": 3, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "ext4", "fslabel": "ROOT"},
            ],
            "mounts": [
                {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
            ],
            "snapshots": [],
        }),
    );
    assert!(!bad_nums.status.success());
    assert!(
        String::from_utf8_lossy(&bad_nums.stderr).contains("ESP 为 1 号分区且根分区为 2 号分区")
    );

    // Deferred extra partitions on critical system paths (/var, /usr, /etc) must be rejected.
    for (case_name, mount_path) in [("var", "/var"), ("usr", "/usr"), ("etc", "/etc")] {
        let output = run_plan(
            tmp.path(),
            case_name,
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                    {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                    {"disk": 0, "num": 3, "name": case_name, "size": "4096", "type": "linux", "label": "SYS", "fs": "xfs", "fslabel": "SYS"},
                ],
                "mounts": [
                    {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                    {"part": 2, "path": mount_path, "subvol": "", "options": "defaults", "store": 0},
                ],
                "snapshots": [],
            }),
        );
        assert!(
            !output.status.success(),
            "expected deferred {mount_path} to be rejected"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("系统关键路径"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Oversized XFS label and invalid vfat labels must be rejected.
    let xfs_overlong = run_plan(
        tmp.path(),
        "xfs-overlong",
        json!({
            "schema": 1,
            "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
            "partitions": [
                {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                {"disk": 0, "num": 3, "name": "data", "size": "4096", "type": "linux", "label": "XFS_LABEL_123", "fs": "xfs", "fslabel": ""},
            ],
            "mounts": [
                {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                {"part": 2, "path": "/data", "subvol": "", "options": "defaults", "store": 0},
            ],
            "snapshots": [],
        }),
    );
    assert!(!xfs_overlong.status.success());
    assert!(
        String::from_utf8_lossy(&xfs_overlong.stderr).contains("超过 xfs 文件系统上限 12 字节")
    );

    let vfat_invalid = run_plan(
        tmp.path(),
        "vfat-invalid",
        json!({
            "schema": 1,
            "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
            "partitions": [
                {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                {"disk": 0, "num": 3, "name": "share", "size": "4096", "type": "linux", "label": "SHARE", "fs": "vfat", "fslabel": "bad_lower"},
            ],
            "mounts": [
                {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                {"part": 2, "path": "/share", "subvol": "", "options": "defaults", "store": 0},
            ],
            "snapshots": [],
        }),
    );
    assert!(!vfat_invalid.status.success());
    assert!(String::from_utf8_lossy(&vfat_invalid.stderr).contains("vfat 标签不合法"));

    // Deferred /home emits CopyFiles=/home:/ while deferred swap does not emit CopyFiles=.
    let home_and_swap = run_plan(
        tmp.path(),
        "home-and-swap",
        json!({
            "schema": 1,
            "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
            "partitions": [
                {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                {"disk": 0, "num": 3, "name": "home", "size": "8192", "type": "linux", "label": "HOME", "fs": "xfs", "fslabel": "HOME"},
                {"disk": 0, "num": 4, "name": "swap", "size": "4096", "type": "swap", "label": "SWAP", "fs": "swap", "fslabel": "SWAP"},
            ],
            "mounts": [
                {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                {"part": 2, "path": "/home", "subvol": "", "options": "defaults", "store": 0},
                {"part": 3, "path": "none", "subvol": "", "options": "sw", "store": 0},
            ],
            "snapshots": [],
        }),
    );
    assert!(
        home_and_swap.status.success(),
        "{}",
        String::from_utf8_lossy(&home_and_swap.stderr)
    );
    let parsed: Value = serde_json::from_slice(&home_and_swap.stdout).unwrap();
    let home_conf = parsed["repart_files"]["30-home.conf"].as_str().unwrap();
    assert!(home_conf.contains("Type=home\n"), "{home_conf}");
    assert!(home_conf.contains("CopyFiles=/home:/\n"), "{home_conf}");
    let swap_conf = parsed["repart_files"]["31-swap.conf"].as_str().unwrap();
    assert!(swap_conf.contains("Type=swap\n"), "{swap_conf}");
    assert!(swap_conf.contains("Format=swap\n"), "{swap_conf}");
    assert!(!swap_conf.contains("CopyFiles="), "{swap_conf}");
}

#[test]
fn build_image_sigterm_triggers_finally_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let description = tmp.path().join("description");
    let resources = tmp.path().join("resources");
    let work_root = tmp.path().join("tmpdir");
    let output_img = tmp.path().join("out.raw");
    let ready_file = tmp.path().join("ready");
    let initial_password = description.join("initial-password");
    fs::create_dir_all(&description).unwrap();
    fs::create_dir_all(&resources).unwrap();
    fs::create_dir_all(&work_root).unwrap();
    fs::write(&initial_password, b"root:$6$stub$hash\n").unwrap();

    write_json(
        &description.join("layout.json"),
        &json!({
            "schema": 1,
            "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
            "partitions": [
                {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "ext4", "fslabel": "ROOT"},
            ],
            "mounts": [
                {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
            ],
            "snapshots": [],
        }),
    );
    write_json(
        &description.join("install.json"),
        &json!({
            "schema": 1,
            "host": "lab",
            "kernels": ["linux"],
            "kernel_params": [],
        }),
    );
    fs::write(
        description.join("boot.py"),
        format!(
            "from pathlib import Path\nimport time\nPath({:?}).write_text('ready', encoding='utf-8')\ntime.sleep(30)\n",
            ready_file
        ),
    )
    .unwrap();

    let runner = r#"
import importlib.util
import os
import sys
from types import SimpleNamespace

spec = importlib.util.spec_from_file_location("build_image", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
os.geteuid = lambda: 0
mod.check_required_tools = lambda plan: None
mod.build_image(SimpleNamespace(
    description=sys.argv[2],
    resources=sys.argv[3],
    output=sys.argv[4],
))
"#;

    let child = Command::new("python3")
        .env("TMPDIR", &work_root)
        .arg("-I")
        .arg("-c")
        .arg(runner)
        .arg(build_image_py())
        .arg(&description)
        .arg(&resources)
        .arg(&output_img)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready_file.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for build_image child to enter try block"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let work_entries_before: Vec<_> = fs::read_dir(&work_root)
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(
        work_entries_before.iter().any(|entry| entry
            .file_name()
            .to_string_lossy()
            .starts_with("dotm-image-")),
        "expected build_image to create temporary work directory in TMPDIR"
    );
    assert!(initial_password.exists());

    kill(Pid::from_raw(child.id() as i32), Signal::SIGTERM).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(143),
        "expected SIGTERM handler to raise SystemExit(143), stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !initial_password.exists(),
        "expected finally block to delete initial-password"
    );
    let work_entries_after: Vec<_> = fs::read_dir(&work_root)
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(
        work_entries_after.is_empty(),
        "expected finally block to remove temporary work directory, remaining: {work_entries_after:?}"
    );
}

#[test]
fn cli_build_image_preflight_validation() {
    let ws = Workspace::new();

    // Invalid host name -> exit code 2.
    let bad_host = ws.dotm(&["installer", "image", "build", "-H", "../bad"]);
    assert_eq!(
        bad_host.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&bad_host.stderr)
    );
    assert!(String::from_utf8_lossy(&bad_host.stderr).contains("无效"));

    // Invalid --mirror -> exit code 2.
    let bad_mirror = ws.dotm(&[
        "installer",
        "image",
        "build",
        "-H",
        "lab",
        "--mirror",
        "ftp://example.com",
    ]);
    assert_eq!(
        bad_mirror.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&bad_mirror.stderr)
    );

    // --identity and --no-identities are mutually exclusive -> exit code 2.
    let conflicting_identity = ws.dotm(&[
        "installer",
        "image",
        "build",
        "-H",
        "lab",
        "-i",
        "key.txt",
        "--no-identities",
    ]);
    assert_eq!(
        conflicting_identity.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&conflicting_identity.stderr)
    );

    // Trailing slash output path rejected without leaving any artifact.
    let trailing_slash = ws.dotm(&[
        "installer",
        "image",
        "build",
        "--host",
        "lab",
        "-o",
        "nonexistent/",
    ]);
    assert!(!trailing_slash.status.success());
    assert!(
        String::from_utf8_lossy(&trailing_slash.stderr)
            .contains("输出路径必须是常规文件或符号链接"),
        "{}",
        String::from_utf8_lossy(&trailing_slash.stderr)
    );
    assert!(!ws.path("repo/subdir/nonexistent").exists());
}

#[test]
fn installer_login_plan_without_secrets_and_validate_password() {
    let tmp = tempfile::tempdir().unwrap();
    let stub_bin = tmp.path().join("bin");
    fs::create_dir_all(&stub_bin).unwrap();
    write_executable(
        &stub_bin.join("bsdtar"),
        "#!/usr/bin/env bash\nexec tar --zstd \"$@\"\n",
    );
    let path_with_stub = format!(
        "{}:{}",
        stub_bin.display(),
        env::var("PATH").unwrap_or_default()
    );
    let write_bundle = |dir: &Path, declarations: Value| {
        fs::create_dir_all(dir).unwrap();
        let manifest = serde_json::to_vec(&json!({ "declarations": declarations })).unwrap();
        let manifest_path = dir.join("manifest.json");
        fs::write(&manifest_path, &manifest).unwrap();
        let status = Command::new("tar")
            .args(["--zstd", "-cf"])
            .arg(dir.join("bundle.tar.zst"))
            .args(["-C"])
            .arg(dir)
            .arg("manifest.json")
            .status()
            .unwrap();
        assert!(status.success(), "tar failed to build test bundle");
        fs::remove_file(&manifest_path).unwrap();
    };

    // Case 1: no password_hash -> root initial (no secrets directory needed).
    let initial_dir = tmp.path().join("initial");
    write_bundle(&initial_dir, json!([]));
    let out = Command::new("python3")
        .env("PATH", &path_with_stub)
        .arg("-I")
        .arg(installer_py())
        .arg("login-plan")
        .arg(&initial_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "root initial");

    // Case 2: declared user with plain password_hash blob -> configured without reading secrets/.
    let configured_dir = tmp.path().join("configured");
    let digest = "a".repeat(64);
    write_bundle(
        &configured_dir,
        json!([
            {
                "kind": "ensure_user",
                "arguments": ["alice"],
                "attributes": {"locked": false},
                "content": {
                    "priority": "normal",
                    "blob": digest,
                    "origin": {"kind": "literal"}
                }
            }
        ]),
    );
    let out = Command::new("python3")
        .env("PATH", &path_with_stub)
        .arg("-I")
        .arg(installer_py())
        .arg("login-plan")
        .arg(&configured_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "alice configured"
    );

    // Case 2b: installer.py accounts reads plain hash blobs from bundle.tar.zst and rejects bad ones.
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
    let valid_hash = String::from_utf8(hash_out.stdout).unwrap();
    let trimmed_hash = valid_hash.trim_end_matches(['\r', '\n']);
    let write_bundle_with_blob = |dir: &Path, declarations: Value, blob: &[u8]| {
        use sha2::{Digest, Sha256};
        let blob_digest = format!("{:x}", Sha256::digest(blob));
        fs::create_dir_all(dir.join("blobs")).unwrap();
        let manifest = serde_json::to_vec(&json!({ "declarations": declarations })).unwrap();
        fs::write(dir.join("manifest.json"), &manifest).unwrap();
        fs::write(dir.join("blobs").join(&blob_digest), blob).unwrap();
        let status = Command::new("tar")
            .args(["--zstd", "-cf"])
            .arg(dir.join("bundle.tar.zst"))
            .args(["-C"])
            .arg(dir)
            .args(["manifest.json", &format!("blobs/{blob_digest}")])
            .status()
            .unwrap();
        assert!(status.success(), "tar failed to build test bundle");
        fs::remove_file(dir.join("manifest.json")).unwrap();
        fs::remove_dir_all(dir.join("blobs")).unwrap();
    };
    let blob_digest = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(trimmed_hash.as_bytes()))
    };
    let accounts_ok_dir = tmp.path().join("accounts-ok");
    write_bundle_with_blob(
        &accounts_ok_dir,
        json!([{
            "kind": "ensure_user",
            "arguments": ["alice"],
            "attributes": {"locked": false},
            "content": {"priority": "normal", "blob": blob_digest, "origin": {"kind": "literal"}}
        }]),
        trimmed_hash.as_bytes(),
    );
    let ok_accounts = Command::new("python3")
        .env("PATH", &path_with_stub)
        .arg("-I")
        .arg(installer_py())
        .arg("accounts")
        .arg(&accounts_ok_dir)
        .output()
        .unwrap();
    assert!(
        ok_accounts.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_accounts.stderr)
    );
    let accounts_json: Value =
        serde_json::from_slice(&fs::read(accounts_ok_dir.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(accounts_json["alice"]["credential"], true);

    let bad_blob = b"invalid-hash";
    let bad_digest = {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(bad_blob))
    };
    let accounts_bad_dir = tmp.path().join("accounts-bad");
    write_bundle_with_blob(
        &accounts_bad_dir,
        json!([{
            "kind": "ensure_user",
            "arguments": ["alice"],
            "attributes": {"locked": false},
            "content": {"priority": "normal", "blob": bad_digest, "origin": {"kind": "literal"}}
        }]),
        bad_blob,
    );
    let bad_accounts = Command::new("python3")
        .env("PATH", &path_with_stub)
        .arg("-I")
        .arg(installer_py())
        .arg("accounts")
        .arg(&accounts_bad_dir)
        .output()
        .unwrap();
    assert!(!bad_accounts.status.success());

    let legacy_dir = tmp.path().join("accounts-legacy");
    write_bundle(
        &legacy_dir,
        json!([{
            "kind": "ensure_user",
            "arguments": ["alice"],
            "attributes": {"locked": false},
            "content": {
                "priority": "normal",
                "secret_parts": [{"blob": digest, "item": {"name": "alice-pw"}}]
            }
        }]),
    );
    let legacy_accounts = Command::new("python3")
        .env("PATH", &path_with_stub)
        .arg("-I")
        .arg(installer_py())
        .arg("accounts")
        .arg(&legacy_dir)
        .output()
        .unwrap();
    assert!(!legacy_accounts.status.success());

    // Case 3: validate-password checks mode, account name, and crypt format.
    let pw_dir = tmp.path().join("pw");
    fs::create_dir_all(&pw_dir).unwrap();
    let pw_file = pw_dir.join("initial-password");
    fs::write(&pw_file, format!("root:{valid_hash}")).unwrap();
    fs::set_permissions(&pw_file, fs::Permissions::from_mode(0o600)).unwrap();

    // Non-root test runs validator with st_uid == 0 check; verify via python wrapper.
    let check_py = r#"
import importlib.util, os, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location("installer", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
orig_lstat = Path.lstat
class FakeStat:
    def __init__(self, real):
        self._r = real
        self.st_mode = real.st_mode
        self.st_uid = 0
        self.st_nlink = real.st_nlink
        self.st_size = real.st_size
Path.lstat = lambda self: FakeStat(orig_lstat(self))
mod.validate_initial_password(Path(sys.argv[2]), sys.argv[3])
"#;
    let ok = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(check_py)
        .arg(installer_py())
        .arg(&pw_dir)
        .arg("root")
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    // Wrong account must fail.
    let wrong_user = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(check_py)
        .arg(installer_py())
        .arg(&pw_dir)
        .arg("alice")
        .output()
        .unwrap();
    assert!(!wrong_user.status.success());

    // Loose permissions must fail.
    fs::set_permissions(&pw_file, fs::Permissions::from_mode(0o644)).unwrap();
    let loose_mode = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(check_py)
        .arg(installer_py())
        .arg(&pw_dir)
        .arg("root")
        .output()
        .unwrap();
    assert!(!loose_mode.status.success());

    // Invalid crypt hash must fail.
    fs::set_permissions(&pw_file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&pw_file, "root:plaintext\n").unwrap();
    let bad_hash = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(check_py)
        .arg(installer_py())
        .arg(&pw_dir)
        .arg("root")
        .output()
        .unwrap();
    assert!(!bad_hash.status.success());
}

fn write_image_fixture(root: &Path, ssh: &str) -> (Command, Vec<u8>) {
    let mut image = vec![0_u8; 6 * 512];
    // The CLI validates the protective MBR and paired GPT headers before SSH.
    image[450] = 0xee;
    image[454..458].copy_from_slice(&1_u32.to_le_bytes());
    image[510..512].copy_from_slice(&[0x55, 0xaa]);
    for (current, alternate) in [(1_u64, 5_u64), (5, 1)] {
        let start = current as usize * 512;
        let header = &mut image[start..start + 512];
        header[..8].copy_from_slice(b"EFI PART");
        header[12..16].copy_from_slice(&92_u32.to_le_bytes());
        header[24..32].copy_from_slice(&current.to_le_bytes());
        header[32..40].copy_from_slice(&alternate.to_le_bytes());
    }
    let image_path = root.join("fixture.raw");
    fs::write(&image_path, &image).unwrap();
    write_executable(&root.join("ssh"), ssh);
    let path = env::join_paths(
        std::iter::once(root.to_owned()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
    command
        .current_dir(root)
        .env("PATH", path)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env_remove("DOTM_WORKSPACE")
        .args(["installer", "image", "write"])
        .arg(image_path)
        .args([
            "--ssh",
            "rescue",
            "--device",
            "/dev/fixture",
            "--compression",
            "none",
        ]);
    (command, image)
}

#[test]
fn write_image_dry_run_only_sends_the_probe_frame() {
    let area = tempfile::tempdir().unwrap();
    let (mut command, image) = write_image_fixture(
        area.path(),
        r#"#!/usr/bin/env python3
import json
import sys

request = json.loads(sys.stdin.buffer.readline())
assert request == {
    "version": 1, "device": "/dev/fixture", "size": 3072, "compression": "none", "plan": True,
}
print(json.dumps({"path": "/dev/fixture", "capacity": 4096, "serial": "fixture-only"}), flush=True)
assert sys.stdin.buffer.read(1) == b"", "a dry run must not send a write authorization or image"
"#,
    );
    let output = command.arg("--dry-run").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("fixture-only"),
        "{output:?}"
    );
    assert_eq!(fs::read(area.path().join("fixture.raw")).unwrap(), image);
}

const PROGRESS_FIRST: &str = "镜像进度: 已写入 1024/3072 字节（未压缩），33%，写入速度 1.00 MiB/s";
const PROGRESS_NEXT: &str = "镜像进度: 已写入 2048/3072 字节（未压缩），66%，写入速度 0.50 MiB/s";
const PROGRESS_DONE: &str =
    "镜像接收完成: 已写入 3072/3072 字节（未压缩），100%，平均写入速度 0.75 MiB/s，正在同步落盘";

fn write_image_progress_fixture(root: &Path) -> Command {
    let (mut command, _) = write_image_fixture(
        root,
        r#"#!/usr/bin/env python3
import json
import os
from pathlib import Path
import subprocess
import sys
import time

request = json.loads(sys.stdin.buffer.readline())
assert request["size"] == 3072 and not request["plan"]
print(json.dumps({"path": "/dev/fixture", "capacity": 4096}), flush=True)
assert sys.stdin.buffer.readline() == b"start\n"
print("ready", flush=True)
assert len(sys.stdin.buffer.read()) == request["size"]
print(os.environ["PROGRESS_FIRST"], file=sys.stderr, flush=True)
if "PROGRESS_GATE" in os.environ:
    deadline = time.monotonic() + 8
    while not Path(os.environ["PROGRESS_GATE"]).exists():
        assert time.monotonic() < deadline, "progress was buffered until SSH exited"
        time.sleep(0.01)
    # Like an OpenSSH helper, this child inherits stderr and outlives SSH.
    subprocess.Popen([sys.executable, "-c", """
from pathlib import Path
import time
for _ in range(800):
    if Path("release-helper").exists():
        break
    time.sleep(0.01)
else:
    Path("helper-expired").touch()
"""], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
print(os.environ["PROGRESS_NEXT"], file=sys.stderr, flush=True)
failure = os.environ.get("PROGRESS_FAILURE")
if failure:
    if failure == "diagnostic":
        print("fixture write failed", file=sys.stderr, flush=True)
    sys.exit(1)
print(os.environ["PROGRESS_DONE"], file=sys.stderr, flush=True)
print("synced", flush=True)
"#,
    );
    command
        .arg("--yes")
        .env("TERM", "xterm")
        .env_remove("PROGRESS_FAILURE")
        .env_remove("PROGRESS_GATE")
        .env("PROGRESS_FIRST", PROGRESS_FIRST)
        .env("PROGRESS_NEXT", PROGRESS_NEXT)
        .env("PROGRESS_DONE", PROGRESS_DONE);
    command
}

fn with_progress_terminal(mut command: Command, width: u16, gate: Option<PathBuf>) -> Output {
    let pty = openpty(
        Some(&Winsize {
            ws_row: 24,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }),
        None,
    )
    .unwrap();
    let mut master = File::from(pty.master);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(File::from(pty.slave))
        .spawn()
        .unwrap();
    drop(command);
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(gate) = gate {
            let first_update = format!("\r{PROGRESS_FIRST}\x1b[K");
            let mut buffer = [0; 256];
            while !bytes
                .windows(first_update.len())
                .any(|window| window == first_update.as_bytes())
            {
                let read = master
                    .read(&mut buffer)
                    .expect("first live progress update");
                assert_ne!(read, 0, "terminal closed before the first progress update");
                bytes.extend_from_slice(&buffer[..read]);
            }
            fs::write(gate, []).unwrap();
        }
        if let Err(error) = master.read_to_end(&mut bytes) {
            assert_eq!(error.raw_os_error(), Some(Errno::EIO as i32));
        }
        bytes
    });
    let mut output = child.wait_with_output().unwrap();
    output.stderr = reader.join().unwrap();
    output
}

#[test]
fn write_image_progress_refreshes_in_place_and_cleans_up() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let refreshes = format!("\r{PROGRESS_FIRST}\x1b[K\r{PROGRESS_NEXT}\x1b[K\r\x1b[2K");

    let gate = root.join("allow-second-update");
    let mut command = write_image_progress_fixture(root);
    command.env("PROGRESS_GATE", &gate);
    let output = with_progress_terminal(command, 120, Some(gate));
    fs::write(root.join("release-helper"), []).unwrap();
    assert!(
        !root.join("helper-expired").exists(),
        "waited for SSH helper's stderr"
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::str::from_utf8(&output.stderr).unwrap(),
        format!("{refreshes}{PROGRESS_DONE}\r\n")
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("镜像写入完成，远端已同步落盘"));

    for (failure, diagnostic) in [("diagnostic", "fixture write failed\r\n"), ("eof", "")] {
        let mut command = write_image_progress_fixture(root);
        command.env("PROGRESS_FAILURE", failure);
        let output = with_progress_terminal(command, 120, None);
        assert!(!output.status.success(), "{output:?}");
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        let error = stderr
            .strip_prefix(&format!("{refreshes}{diagnostic}"))
            .unwrap();
        assert!(
            error.contains("写入未完成，远端磁盘可能已部分写入"),
            "{error:?}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("镜像写入完成"));
    }
}

#[test]
fn write_image_progress_respects_the_terminal_width_and_plain_logs() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let output = with_progress_terminal(write_image_progress_fixture(root), 20, None);
    assert!(output.status.success(), "{output:?}");
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    let (progress, summary) = stderr.split_once("\r\x1b[2K").unwrap();
    let updates: Vec<_> = progress.split_terminator("\x1b[K").collect();
    assert_eq!(updates.len(), 2, "{stderr:?}");
    for update in updates {
        assert!(update.starts_with("\r镜像进度: 已写入 "), "{update:?}");
        assert!(console::measure_text_width(&update[1..]) < 20, "{update:?}");
    }
    assert_eq!(summary, format!("{PROGRESS_DONE}\r\n"));

    let output = write_image_progress_fixture(root).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::str::from_utf8(&output.stderr).unwrap(),
        format!("{PROGRESS_FIRST}\n{PROGRESS_NEXT}\n{PROGRESS_DONE}\n")
    );

    let mut command = write_image_progress_fixture(root);
    command.env("TERM", "dumb");
    let output = with_progress_terminal(command, 120, None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::str::from_utf8(&output.stderr).unwrap(),
        format!("{PROGRESS_FIRST}\r\n{PROGRESS_NEXT}\r\n{PROGRESS_DONE}\r\n")
    );
}
