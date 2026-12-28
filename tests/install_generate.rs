use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use age::armor::ArmoredReader;
use age::secrecy::SecretString;
use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::bundle::read_verified;
use nix::sys::signal::{Signal, kill};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

#[path = "support/age_fixture.rs"]
mod age_fixture;
#[path = "support/terminal.rs"]
mod terminal;

const INSTALL: &[&str] = &["installer", "script", "-H", "lab"];
const SCRIPT: &str = "install-lab.sh";
const RESOURCES: &str = "install-lab.tar.zst";
const DISK: &str = "disk :system, device: :runtime, preset: :gpt_btrfs";

const ARCH_AGE_CACHE: &str = "/var/cache/pacman/pkg/age-1.3.2-1-x86_64.pkg.tar.zst";

struct Workspace {
    root: TempDir,
    arch_age_package: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let site = Self {
            // Make the normal test run fail locally if generation needs the packaged age tools.
            arch_age_package: root.path().join("missing-arch-age.pkg.tar.zst"),
            root,
        };
        site.host("");
        fs::create_dir(site.path("repo/subdir")).unwrap();
        fs::create_dir(site.path("home")).unwrap();
        site
    }

    fn with_arch_age_package() -> Self {
        let mut site = Self::new();
        let package = env::var_os("DOTM_INSTALL_AGE_PACKAGE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(ARCH_AGE_CACHE));
        assert!(
            package.is_file(),
            "put the verified Arch age package in the pacman cache or set DOTM_INSTALL_AGE_PACKAGE (checked {})",
            package.display()
        );
        site.arch_age_package = fs::canonicalize(package).unwrap();
        site
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn put(&self, relative: &str, data: impl AsRef<[u8]>) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn host(&self, extra: &str) {
        self.put(
            "repo/hosts/lab.rb",
            format!("disks do\n  {DISK}\nend\n{extra}\n"),
        );
    }

    fn dotm(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dotm"));
        command
            .current_dir(self.path("repo/subdir"))
            .env_remove("DOTM_WORKSPACE")
            .env("DOTM_INSTALL_AGE_PACKAGE", &self.arch_age_package)
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_STATE_HOME", self.path("state"))
            .args(arguments);
        command
    }

    fn generate(&self, options: &[&str]) -> Output {
        self.dotm(INSTALL).args(options).output().unwrap()
    }

    fn bash(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(program("bash").unwrap());
        command
            .current_dir(self.path("repo/subdir"))
            .env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", self.path("bin"))
            .env("LC_ALL", "C")
            .env("DOTM_TEST_FORBIDDEN", self.path("forbidden.log"))
            .env("DOTM_TEST_TEMPORARIES", self.path("temporaries.log"))
            .env("DOTM_TEST_MKTEMP", program("mktemp").unwrap())
            .args(arguments);
        for variable in ["NIX_LD", "NIX_LD_LIBRARY_PATH"] {
            if let Some(value) = env::var_os(variable) {
                command.env(variable, value);
            }
        }
        command
    }

    fn executable(&self, name: &str, script: &str) {
        let file = format!("bin/{name}");
        self.put(
            &file,
            format!("#!{}\n{script}", program("bash").unwrap().display()),
        );
        fs::set_permissions(self.path(&file), fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn restrict_runtime(&self) {
        fs::create_dir(self.path("bin")).unwrap();
        for tool in [
            "awk",
            "base64",
            "bash",
            "blkid",
            "cat",
            "chmod",
            "cp",
            "cut",
            "df",
            "dirname",
            "find",
            "findmnt",
            "flock",
            "grep",
            "id",
            "jq",
            "lsblk",
            "mkdir",
            "mv",
            "python3",
            "readlink",
            "realpath",
            "rm",
            "sed",
            "sha256sum",
            "sort",
            "stat",
            "tar",
            "tr",
            "uname",
            "wc",
            "zstd",
        ] {
            if let Some(path) = program(tool) {
                symlink(path, self.path(&format!("bin/{tool}"))).unwrap();
            }
        }
        self.executable(
            "mktemp",
            r#"path=$("$DOTM_TEST_MKTEMP" "$@") || exit
printf '%s\n' "$path" >>"$DOTM_TEST_TEMPORARIES"
printf '%s\n' "$path"
"#,
        );
        // An accidental call would otherwise inspect or modify the test runner's host.
        for tool in [
            "arch-chroot",
            "blockdev",
            "curl",
            "dhcpcd",
            "gh",
            "ip",
            "iwctl",
            "mkfs.btrfs",
            "mkfs.xfs",
            "mount",
            "nmcli",
            "pacman",
            "pacstrap",
            "parted",
            "ping",
            "sfdisk",
            "systemctl",
            "umount",
            "wget",
            "wipefs",
        ] {
            self.executable(
                tool,
                r#"printf '%s\n' "${0##*/}" >>"$DOTM_TEST_FORBIDDEN"
exit 97
"#,
            );
        }
    }

    fn plan(&self, options: &[&str]) -> Output {
        let output = self.bash(&[SCRIPT, "plan"]).args(options).output().unwrap();
        assert!(
            !self.path("forbidden.log").exists(),
            "plan called forbidden commands: {:?}",
            fs::read_to_string(self.path("forbidden.log"))
        );
        self.assert_cleanup();
        output
    }

    fn assert_cleanup(&self) {
        let temporaries = fs::read_to_string(self.path("temporaries.log"))
            .expect("runtime should create private staging");
        for entry in temporaries.lines() {
            assert!(
                !Path::new(entry).exists(),
                "temporary path left behind: {entry}"
            );
        }
    }

    fn outputs(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.path("repo/subdir"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    }
}

fn program(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap())
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn failure(output: Output, diagnostic: &str) -> String {
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.to_ascii_lowercase().contains(diagnostic),
        "expected {diagnostic:?} in stderr: {stderr}"
    );
    stderr
}

#[test]
fn overwrites_default_and_explicit_outputs() {
    let site = Workspace::new();
    site.put("repo/hosts/other.rb", "raise 'unselected host ran'\n");
    let renamed = "custom name.sh";
    for (name, options) in [(SCRIPT, &[][..]), (renamed, &["--output", renamed][..])] {
        let relative = format!("repo/subdir/{name}");
        site.put(&relative, "old installer\n");
        let report = success(site.generate(options));
        assert!(report.contains(name), "{report}");
        let path = site.path(&relative);
        assert!(
            fs::read(&path)
                .unwrap()
                .starts_with(b"#!/usr/bin/env bash\n")
        );
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        success(site.bash(&["-n", name]).output().unwrap());
    }
    assert_eq!(site.outputs(), [renamed, SCRIPT]);
    assert!(!site.path("repo/install-lab.sh").exists());
}

#[test]
fn overwrites_outputs_in_the_workspace_root() {
    let site = Workspace::new();
    let script = "repo/install-lab.sh";
    for (directory, options) in [
        ("repo", &[][..]),
        ("repo/subdir", &["--output", "../install-lab.sh"][..]),
    ] {
        site.put(script, "old installer\n");
        let mut command = site.dotm(INSTALL);
        command.current_dir(site.path(directory)).args(options);
        success(terminal::run(command, &[]));
        assert!(
            fs::read(site.path(script))
                .unwrap()
                .starts_with(b"#!/usr/bin/env bash\n")
        );
    }
    assert!(site.outputs().is_empty());
}

#[test]
fn output_replaces_symlink_without_writing_its_target() {
    let site = Workspace::new();
    site.put("untouched", "keep this file\n");
    let target = site.path("untouched");
    let link = site.path("repo/subdir/linked.sh");
    symlink(&target, &link).unwrap();

    success(site.generate(&["--output", "linked.sh"]));
    assert!(fs::symlink_metadata(link).unwrap().is_file());
    assert_eq!(fs::read_to_string(target).unwrap(), "keep this file\n");
    success(site.bash(&["-n", "linked.sh"]).output().unwrap());
}

#[test]
fn failed_generation_preserves_existing_outputs() {
    let site = Workspace::new();
    site.put(
        "repo/subdir/directory.sh/untouched",
        "keep directory contents\n",
    );
    let output = site.generate(&["--output", "directory.sh"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(site.path("repo/subdir/directory.sh/untouched")).unwrap(),
        "keep directory contents\n"
    );

    let script = "repo/subdir/install-lab.sh";
    site.put(script, "old installer\n");
    site.host("file '/etc/fstab', content: 'conflicting fixture'");
    failure(site.generate(&[]), "/etc/fstab");
    assert_eq!(
        fs::read_to_string(site.path(script)).unwrap(),
        "old installer\n"
    );
    assert_eq!(site.outputs(), ["directory.sh", SCRIPT]);
}

#[test]
fn abbreviated_installer_does_not_restore_the_removed_generate_command() {
    let site = Workspace::new();
    for command in ["install", "installer"] {
        let output = site
            .dotm(&[command, "generate", "--host", "lab", "--no-identities"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("未知命令 \"generate\""), "{error}");
        assert!(site.outputs().is_empty());
    }
    assert_eq!(
        success(site.dotm(&["install", "sc", "--help"]).output().unwrap()),
        success(
            site.dotm(&["installer", "script", "--help"])
                .output()
                .unwrap()
        )
    );
}

#[test]
fn normal_build_skips_install_and_generation_evaluates_it() {
    let site = Workspace::new();
    site.host(
        r#"packages 'git'
install do
  raise 'install block ran'
end"#,
    );
    success(site.dotm(&["build", "--host", "lab"]).output().unwrap());
    failure(site.generate(&[]), "install block ran");
    assert!(site.outputs().is_empty());
}

#[test]
fn changed_installation_inputs_leave_no_output() {
    let site = Workspace::new();
    site.put("repo/hosts/channel", "latest");
    site.host(
        r#"install do
  selection = File.join(__dir__, 'channel')
  dotm_channel File.read(selection).strip.to_sym
  File.write(selection, 'stable')
end"#,
    );
    failure(site.generate(&[]), "changed");
    assert_eq!(
        fs::read_to_string(site.path("repo/hosts/channel")).unwrap(),
        "stable"
    );
    assert!(site.outputs().is_empty());
}

#[test]
fn rejects_incomplete_layout_and_conflicting_configuration_before_publish() {
    let site = Workspace::new();
    site.put("repo/hosts/lab.rb", "packages 'git'\n");
    assert!(!site.generate(&[]).status.success());
    assert!(site.outputs().is_empty());

    for (declaration, diagnostic) in [
        ("install do\n  bootloader :impossible\nend", "bootloader"),
        ("install do\n  kernel :not_an_arch_kernel\nend", "kernel"),
        (
            "file '/etc/fstab', content: '# already managed'",
            "/etc/fstab",
        ),
        (
            "file '/var/lib/dotm/disk-binding.json', content: '{}'",
            "/var/lib/dotm/disk-binding.json",
        ),
        (
            "file '/etc/dotm/hosts/other.rb', content: '# already managed'",
            "/etc/dotm/hosts/other.rb",
        ),
        ("symlink '/etc/dotm', to: '/var/lib/other'", "/etc/dotm"),
        (
            "file '/etc/dotm/.current/config.toml', content: 'host = \"other\"'",
            "/etc/dotm/.current/config.toml",
        ),
        (
            "file '/boot/loader/loader.conf', content: 'default other'",
            "/boot/loader/loader.conf",
        ),
        (
            r#"systemd.mount '/home' do
  what '/existing/home'
  type 'none'
  options 'bind'
end"#,
            "/home",
        ),
    ] {
        site.host(declaration);
        let error = failure(site.generate(&[]), diagnostic);
        assert!(error.contains("lab"), "{error}");
        assert!(site.outputs().is_empty());
    }
}

#[test]
fn installer_rejects_a_mount_over_the_disk_binding() {
    let site = Workspace::new();
    site.put(
        "repo/hosts/lab.rb",
        format!(
            r#"disks do
  {DISK}
  disk :data, device: :runtime do
    gpt do
      partition :binding, size: '1GiB' do
        filesystem :ext4, mountpoint: '/var/lib/dotm/disk-binding.json'
      end
    end
  end
end
"#
        ),
    );
    failure(site.generate(&[]), "/var/lib/dotm/disk-binding.json");
    assert!(site.outputs().is_empty());
}

#[test]
fn rejects_configuration_below_an_installer_owned_file() {
    let site = Workspace::new();
    site.host("directory '/etc/fstab/child'");
    success(site.dotm(&["build", "--host", "lab"]).output().unwrap());
    let error = failure(site.generate(&[]), "/etc/fstab/child");
    assert!(error.contains("installation path conflict"), "{error}");
    assert!(site.outputs().is_empty());
}

#[test]
fn catches_case_aliases_on_the_system_esp_with_an_earlier_sorting_data_esp() {
    let site = Workspace::new();
    let layout = format!(
        r#"disks do
  disk :archive, device: :runtime do
    gpt do
      partition :backup_esp, type: :esp, size: '1GiB', label: 'BACKUPESP' do
        filesystem :vfat, mountpoint: '/backup'
      end
    end
  end
  {DISK}
end
"#
    );
    let host = "repo/hosts/lab.rb";
    site.put(host, &layout);
    success(site.generate(&["--output", "compatible.sh"]));
    let declaration = "file '/boot/LOADER/LOADER.CONF', content: 'default other'";
    site.put(host, format!("{layout}{declaration}\n"));
    let error = failure(site.generate(&[]), "/boot/loader/loader.conf");
    assert!(error.contains("installation path conflict"), "{error}");
    assert!(error.contains("/boot/LOADER/LOADER.CONF"), "{error}");
    assert_eq!(site.outputs(), ["compatible.sh"]);
}

#[test]
fn generated_plan_is_read_only_and_rejects_unpaired_resources() {
    let site = Workspace::new();
    site.host("packages 'git'\nboot bootloader: :systemd_boot, kernels: [:linux, :linux_lts]");
    success(site.generate(&[]));
    site.restrict_runtime();

    let report = success(site.plan(&[]));
    for part in ["lab", "system", "在线"] {
        assert!(report.contains(part), "{report}");
    }
    assert_eq!(site.outputs(), [SCRIPT]);
    failure(site.plan(&["--offline"]), "资源");
    failure(site.plan(&["--online", "--offline"]), "模式");

    site.put(&format!("repo/subdir/{RESOURCES}"), unrelated_archive());
    let script = fs::read(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let error = failure(site.plan(&[]), "资源");
    assert!(!error.contains("foreign-host"), "{error}");
    failure(site.plan(&["--resources", RESOURCES]), "资源");
    success(site.plan(&["--online"]));
    assert_eq!(
        fs::read(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap(),
        script
    );
    assert_eq!(site.outputs(), [SCRIPT, RESOURCES]);
}

fn unrelated_archive() -> Vec<u8> {
    let manifest = br#"{"schema":1,"host":"foreign-host","packages":[]}"#;
    let mut archive = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_size(manifest.len().try_into().unwrap());
    header.set_mode(0o600);
    archive
        .append_data(&mut header, "manifest.json", &manifest[..])
        .unwrap();
    zstd::stream::encode_all(archive.into_inner().unwrap().as_slice(), 1).unwrap()
}

fn payload(script: &str, entry: &str) -> Option<Vec<u8>> {
    let prefix = format!("install_payload_file '{entry}' '");
    let mut lines = script.lines();
    let heading = lines.find_map(|line| line.trim().strip_prefix(&prefix))?;
    let (digest, _) = heading.split_once('\'').unwrap();
    let encoded: String = lines
        .take_while(|line| *line != "DOTM_INSTALL_FILE")
        .collect();
    let bytes = STANDARD.decode(encoded).unwrap();
    assert_eq!(format!("{:x}", Sha256::digest(&bytes)), digest, "{entry}");
    Some(bytes)
}

fn json_payload(script: &str, entry: &str) -> Value {
    serde_json::from_slice(&payload(script, entry).unwrap()).unwrap()
}

fn git(directory: &Path, args: &[&str]) -> String {
    success(
        Command::new("git")
            .current_dir(directory)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("LC_ALL", "C")
            .args([
                "-c",
                "user.name=Installer Test",
                "-c",
                "user.email=installer@example.test",
            ])
            .args(args)
            .output()
            .unwrap(),
    )
}

fn unpack_repository(script: &str, destination: &Path) {
    let compressed = payload(script, "repo.tar.zst").expect("embedded repository");
    let archive = zstd::stream::read::Decoder::new(compressed.as_slice()).unwrap();
    tar::Archive::new(archive).unpack(destination).unwrap();
}

#[test]
fn generated_installer_embeds_independent_git_repository_and_linked_worktree() {
    let site = Workspace::new();
    let repo = site.path("repo");
    git(&repo, &["init", "-b", "main"]);
    site.put("repo/.gitignore", "ignored\n");
    site.put("repo/tracked", "first revision\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "first"]);
    git(&repo, &["tag", "-am", "release", "release"]);
    site.put("repo/tracked", "second revision\n");
    git(&repo, &["commit", "-am", "second"]);
    git(&repo, &["branch", "maintenance", "release"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://example.test/fetch.git"],
    );
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "ssh://example.test/push.git",
        ],
    );
    git(
        &repo,
        &[
            "config",
            "--add",
            "remote.origin.fetch",
            "+refs/tags/*:refs/tags/*",
        ],
    );
    git(
        &repo,
        &[
            "config",
            "remote.origin.push",
            "refs/heads/main:refs/heads/publish",
        ],
    );
    git(&repo, &["config", "branch.main.remote", "origin"]);
    git(&repo, &["config", "branch.main.merge", "refs/heads/main"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "upstream",
            "https://example.test/upstream.git",
        ],
    );
    git(
        &repo,
        &["config", "credential.helper", "source-only-helper"],
    );
    git(
        &repo,
        &["config", "http.extraHeader", "X-Test: source-only-header"],
    );
    git(&repo, &["config", "core.hooksPath", "/build-host/hooks"]);
    // Use a harmless hook. Its presence is enough to verify exclusion.
    site.put("repo/.git/hooks/post-checkout", "#!/bin/sh\nexit 0\n");

    let linked = site.path("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "release",
        ],
    );
    // Both worktrees need history objects physically stored outside the workspace.
    let borrowed = site.path("borrowed-objects");
    fs::rename(repo.join(".git/objects"), &borrowed).unwrap();
    site.put(
        "repo/.git/objects/info/alternates",
        format!("{}\n", borrowed.display()),
    );
    for source in [&repo, &linked] {
        fs::write(source.join("tracked"), "staged\n").unwrap();
        git(source, &["add", "tracked"]);
        fs::write(source.join("tracked"), "unstaged\n").unwrap();
        fs::write(source.join("untracked"), "untracked\n").unwrap();
        fs::write(source.join("ignored"), "ignored\n").unwrap();
        fs::create_dir(source.join(".current")).unwrap();
        fs::write(source.join(".current/config.toml"), "host = 'unrelated'\n").unwrap();
        // Both outputs are inside the source. The staged script must exclude
        // itself and the previous output script.
        let script_path = source.join(SCRIPT);
        fs::write(&script_path, "old script").unwrap();
        let before = git(
            source,
            &["status", "--porcelain=v1", "--untracked-files=all"],
        );
        success(site.dotm(INSTALL).current_dir(source).output().unwrap());
        let script = fs::read_to_string(script_path).unwrap();
        let destination = tempfile::tempdir().unwrap();
        let target = destination.path();
        unpack_repository(&script, target);
        assert!(target.join(".git").is_dir());
        for path in [
            SCRIPT,
            "ignored",
            ".current",
            ".git/hooks/post-checkout",
            ".git/objects/info/alternates",
            ".git/worktrees",
        ] {
            assert!(!target.join(path).exists(), "{path}");
        }
        let configuration = fs::read_to_string(target.join(".git/config")).unwrap();
        for forbidden in [
            "source-only-helper",
            "source-only-header",
            "/build-host/hooks",
        ] {
            assert!(!configuration.contains(forbidden), "{configuration}");
        }
        git(target, &["fsck", "--full"]);
        for args in [
            &["log", "--all", "--format=%H %s"][..],
            &["for-each-ref", "--format=%(objectname) %(refname)"],
            &["rev-parse", "HEAD"],
            &["rev-parse", "--abbrev-ref", "HEAD"],
            &["show", ":tracked"],
            &["diff"],
            &["diff", "--cached"],
            &["remote", "-v"],
            &["config", "--get-all", "remote.origin.fetch"],
            &["config", "--get", "remote.origin.push"],
            &["config", "--get", "branch.main.remote"],
            &["config", "--get", "branch.main.merge"],
        ] {
            assert_eq!(git(target, args), git(source, args), "{args:?}");
        }
        assert_eq!(
            git(
                target,
                &["status", "--porcelain=v1", "--untracked-files=all"]
            ),
            before
                .split_inclusive('\n')
                .filter(|line| line.trim() != format!("?? {SCRIPT}")
                    && !line.starts_with("?? .current/"))
                .collect::<String>(),
        );
        assert_eq!(fs::read(target.join("untracked")).unwrap(), b"untracked\n");
        assert!(
            json_payload(&script, "requirements.json")["packages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry == "git")
        );
    }
}

#[test]
fn generated_installer_embeds_plain_file_tree_and_rejects_corrupt_repository_payload() {
    let site = Workspace::new();
    site.put("repo/.settings", b"plain\0bytes");
    site.put("repo/.current/config.toml", "host = 'never copy'\n");
    site.put("repo/.current/environment/exec.json", "{}");
    site.put("repo/subdir/run", b"#!/bin/sh\n");
    fs::set_permissions(
        site.path("repo/subdir/run"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink("../.settings", site.path("repo/subdir/settings")).unwrap();
    success(site.generate(&[]));
    let script_path = site.path(&format!("repo/subdir/{SCRIPT}"));
    let script = fs::read_to_string(&script_path).unwrap();
    let destination = tempfile::tempdir().unwrap();
    let target = destination.path();
    unpack_repository(&script, target);
    assert_eq!(fs::read(target.join(".settings")).unwrap(), b"plain\0bytes");
    assert_eq!(
        fs::read_link(target.join("subdir/settings")).unwrap(),
        Path::new("../.settings")
    );
    assert_eq!(
        fs::metadata(target.join("subdir/run"))
            .unwrap()
            .permissions()
            .mode()
            & 0o700,
        0o700
    );
    assert!(!target.join(format!("subdir/{SCRIPT}")).exists());
    assert!(!target.join(".git").exists());
    assert!(!target.join(".current").exists());
    let requirements = json_payload(&script, "requirements.json");
    assert!(
        !requirements["packages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry == "git")
    );
    assert!(
        requirements["required_capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry == "installed-workspace")
    );

    let heading = "install_payload_file 'repo.tar.zst' ";
    let start = script.find(heading).unwrap();
    let first_byte = start + script[start..].find('\n').unwrap() + 1;
    let replacement = if &script[first_byte..first_byte + 1] == "A" {
        "B"
    } else {
        "A"
    };
    let mut damaged = script;
    damaged.replace_range(first_byte..first_byte + 1, replacement);
    fs::write(script_path, damaged).unwrap();
    site.restrict_runtime();
    failure(site.plan(&[]), "repo.tar.zst");
}

#[test]
fn installer_never_publishes_a_workspace_with_a_missing_dependency() {
    let site = Workspace::new();
    site.put("outside", "outside the workspace");
    symlink("../outside", site.path("repo/external-input")).unwrap();
    let failure_output = site.generate(&[]);
    assert!(!failure_output.status.success(), "{failure_output:?}");
    assert!(String::from_utf8_lossy(&failure_output.stderr).contains("external-input"));
    assert!(site.outputs().is_empty());
    fs::remove_file(site.path("repo/external-input")).unwrap();

    let repo = site.path("repo");
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "test"]);
    let object = git(&repo, &["rev-parse", "HEAD:hosts/lab.rb"]);
    let (prefix, tail) = object.trim().split_at(2);
    fs::remove_file(repo.join(".git/objects").join(prefix).join(tail)).unwrap();
    assert!(!site.generate(&[]).status.success());
    assert!(site.outputs().is_empty());
}

#[test]
fn installer_rejects_an_ignored_required_host_entry() {
    let site = Workspace::new();
    let repo = site.path("repo");
    git(&repo, &["init", "-b", "main"]);
    site.put("repo/.gitignore", "hosts/lab.rb\n");
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-m", "test"]);
    let output = site.generate(&[]);
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("hosts/lab.rb"));
    assert!(site.outputs().is_empty());
}

#[test]
fn installer_refuses_runtime_files_in_git_index_or_history() {
    let site = Workspace::new();
    let repo = site.path("repo");
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["add", "hosts"]);
    git(&repo, &["commit", "-m", "host"]);
    site.put("repo/.current/marker", "synthetic runtime state");
    git(&repo, &["add", ".current"]);
    let error = failure(site.generate(&[]), ".current");
    assert!(error.contains("index"), "{error}");
    assert!(site.outputs().is_empty());

    git(&repo, &["commit", "-m", "runtime marker"]);
    git(&repo, &["rm", "-r", ".current"]);
    git(&repo, &["commit", "-m", "remove runtime marker"]);
    let error = failure(site.generate(&[]), ".current");
    assert!(error.contains("history"), "{error}");
    assert!(site.outputs().is_empty());
}

#[test]
#[ignore = "requires the pinned Arch age package and a compatible runtime loader"]
fn livecd_age_excludes_the_selected_identity_from_the_repository_payload() {
    let site = Workspace::with_arch_age_package();
    let identity = site.path("repo/build-identity.txt");
    age_fixture::workspace_identity(&site.path("repo"), &identity);
    site.host("file '/tmp/install-private-fixture', content: secret('@/secrets/fixture.age')");
    age_fixture::seal(&site.path("repo"), "fixture", b"synthetic-378-fixture");
    let mut command = site.dotm(INSTALL);
    command.arg("--identity").arg(&identity);
    success(terminal::run(command, &[terminal::PASSPHRASE; 2]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let destination = tempfile::tempdir().unwrap();
    unpack_repository(&script, destination.path());
    assert!(payload(&script, "identity.age").is_some());
    assert!(!destination.path().join("build-identity.txt").exists());
    assert!(destination.path().join("secrets/fixture.age").is_file());
    assert!(identity.is_file());
}

#[test]
fn installer_refuses_a_selected_identity_in_the_git_index_or_history() {
    let site = Workspace::new();
    let repo = site.path("repo");
    let identity = site.path("repo/build-identity.txt");
    age_fixture::workspace_identity(&repo, &identity);
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["add", "hosts", "keys"]);
    git(&repo, &["commit", "-m", "workspace"]);
    git(&repo, &["add", "build-identity.txt"]);
    let error = failure(
        site.generate(&["--identity", identity.to_str().unwrap()]),
        "build-identity.txt",
    );
    assert!(error.contains("index"), "{error}");
    assert!(site.outputs().is_empty());

    git(&repo, &["commit", "-m", "synthetic identity"]);
    git(&repo, &["rm", "--cached", "build-identity.txt"]);
    git(&repo, &["commit", "-m", "remove identity"]);
    let error = failure(
        site.generate(&["--identity", identity.to_str().unwrap()]),
        "build-identity.txt",
    );
    assert!(error.contains("history"), "{error}");
    assert!(site.outputs().is_empty());
}

#[test]
fn installer_refuses_a_repository_alias_of_the_selected_identity() {
    let site = Workspace::new();
    let identity = site.path("identity.txt");
    age_fixture::workspace_identity(&site.path("repo"), &identity);
    fs::hard_link(&identity, site.path("repo/identity-alias.txt")).unwrap();
    let error = failure(
        site.generate(&["--identity", identity.to_str().unwrap()]),
        "identity-alias.txt",
    );
    assert!(error.contains("selected installer identity"), "{error}");
    assert!(site.outputs().is_empty());
}

#[test]
#[ignore = "requires the pinned Arch age package and a compatible runtime loader"]
fn livecd_age_rejects_repository_changes_while_authorizing_the_build() {
    let site = Workspace::with_arch_age_package();
    let identity = site.path("identity.txt");
    age_fixture::workspace_identity(&site.path("repo"), &identity);
    site.host("file '/tmp/install-private-fixture', content: secret('@/secrets/fixture.age')");
    age_fixture::seal(&site.path("repo"), "fixture", b"synthetic-378-fixture");
    site.put("repo/unrelated", "original");
    let output = format!("repo/subdir/{SCRIPT}");
    site.put(&output, "previous script");
    let mut command = site.dotm(INSTALL);
    command.arg("--identity").arg(identity);
    let mut terminal = terminal::Terminal::spawn(command);
    terminal.prompt();
    site.put("repo/unrelated", "changed during build");
    terminal.send(terminal::PASSPHRASE);
    terminal.prompt();
    terminal.send(terminal::PASSPHRASE);
    failure(
        terminal.finish(),
        "workspace repository changed during installer generation",
    );
    assert_eq!(fs::read(site.path(&output)).unwrap(), b"previous script");
    assert_eq!(site.outputs(), [SCRIPT]);
}

fn plan_embedded_boot(site: &Workspace, script: &str, firmware: &str) -> Output {
    for entry in ["boot.py", "layout.json", "install.json"] {
        site.put(
            &format!("boot-plan/{entry}"),
            payload(script, entry).unwrap(),
        );
    }
    Command::new(program("python3").unwrap())
        .current_dir(site.path("boot-plan"))
        .args([
            "-I",
            "-B",
            "boot.py",
            "plan",
            ".",
            ".",
            firmware,
            "GenuineIntel",
        ])
        .output()
        .unwrap()
}

#[test]
fn installer_fstab_adopts_verified_rows_without_rewriting_external_bytes() {
    let site = Workspace::new();
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    site.put("installer.py", payload(&script, "installer.py").unwrap());
    let target = site.path("target");
    let fstab = "target/etc/fstab";
    site.put(
        fstab,
        "# manual comment\r\nUUID=abcd  / ext4 defaults 0 1  # original root\n\n/dev/keep\t/archive\text4\tdefaults\t0\t2\n",
    );
    site.put(
        "expected",
        "UUID=abcd\t/\text4\tdefaults\t0\t1\nUUID=1111-2222\t/boot\tvfat\tumask=0077\t0\t2\n",
    );
    let run = |mode: &str| {
        Command::new(program("python3").unwrap())
            .arg("-I")
            .arg(site.path("installer.py"))
            .arg("fstab")
            .arg(&target)
            .arg(site.path("expected"))
            .arg(mode)
            .output()
            .unwrap()
    };
    success(run("write"));
    let contents = fs::read_to_string(site.path(fstab)).unwrap();
    assert_eq!(
        contents,
        concat!(
            "# manual comment\r\n\n/dev/keep\t/archive\text4\tdefaults\t0\t2\n",
            "# BEGIN dotm managed disks\n",
            "UUID=abcd  / ext4 defaults 0 1  # original root\n",
            "UUID=1111-2222\t/boot\tvfat\tumask=0077\t0\t2\n",
            "# END dotm managed disks\n"
        )
    );
    success(run("verify"));
    success(run("write"));
    assert_eq!(fs::read_to_string(site.path(fstab)).unwrap(), contents);

    let corrupted = contents.replace("UUID=abcd", "UUID=ffff");
    site.put(fstab, &corrupted);
    assert!(!run("verify").status.success());
    assert!(!run("write").status.success());
    assert_eq!(fs::read_to_string(site.path(fstab)).unwrap(), corrupted);
}

#[test]
fn installer_binding_is_root_private_and_rejects_changed_or_symlinked_state() {
    if !nix::unistd::geteuid().is_root() {
        return;
    }
    let site = Workspace::new();
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    for entry in ["installer.py", "recovery.sh", "runtime.sh"] {
        site.put(entry, payload(&script, entry).unwrap());
    }
    fs::create_dir_all(site.path("target/var/lib")).unwrap();
    let esp_partuuid = "0f3b61d9-cc31-4f26-92d0-55bb59e0e366";
    let run = |mode: &str, partuuid: &str| {
        Command::new(program("bash").unwrap())
            .current_dir(site.root.path())
            .args([
                "-euo",
                "pipefail",
                "-c",
                r#"
source ./recovery.sh
source ./runtime.sh
INSTALL_ROOT="$PWD/target"
INSTALL_DIR="$PWD"
HOST=lab
D_NAME=(sys data)
P_NAME=(esp root archive)
P_DISK=(0 0 1)
P_FS=(vfat btrfs xfs)
VERIFIED_PATH=(/dev/dotm-test-esp /dev/dotm-test-root /dev/dotm-test-data)
VERIFIED_UUID=(1111-2222 aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee 87654321-abcd-1234-1234-123456789abc)
blkid() {
    local node="${!#}" index partuuid
    [[ "$*" == "-p -s TYPE -s UUID -s PART_ENTRY_UUID -o export -- $node" ]] || return 98
    case "$node" in
        /dev/dotm-test-esp) index=0; partuuid=$esp_expected ;;
        /dev/dotm-test-root) index=1; partuuid=6796765a-df3a-418e-9723-54b8efbb422f ;;
        /dev/dotm-test-data) index=2; partuuid=4a73b845-01 ;;
        *) return 99 ;;
    esac
    printf 'TYPE=%s\nUUID=%s\nPART_ENTRY_UUID=%s\n' "${P_FS[index]}" "${VERIFIED_UUID[index]}" "$partuuid"
}
esp_expected=$2
install_disk_binding "$1"
"#,
                "write-disk-binding",
                mode,
                partuuid,
            ])
            .output()
            .unwrap()
    };
    success(run("write", esp_partuuid));
    let dir = site.path("target/var/lib/dotm");
    let path = dir.join("disk-binding.json");
    let bytes = fs::read(&path).unwrap();
    let record: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record["schema"], 1);
    assert_eq!(record["host"], "lab");
    assert_eq!(record["partitions"][1]["partition"], "root");
    assert_eq!(record["partitions"][2]["partuuid"], "4a73b845-01");
    use std::os::unix::fs::MetadataExt;
    for (path, mode) in [(&dir, 0o755), (&path, 0o600)] {
        let info = fs::metadata(path).unwrap();
        assert_eq!((info.uid(), info.gid(), info.mode() & 0o7777), (0, 0, mode));
    }
    success(run("verify", esp_partuuid));
    assert!(
        !run("verify", "11111111-2222-3333-4444-555555555555")
            .status
            .success()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);

    fs::remove_file(&path).unwrap();
    site.put("referent", &bytes);
    symlink(site.path("referent"), path).unwrap();
    assert!(!run("verify", esp_partuuid).status.success());
    assert!(!run("write", esp_partuuid).status.success());
    assert_eq!(fs::read(site.path("referent")).unwrap(), bytes);
}

#[test]
fn native_boot_uses_default_kernel_and_packages_on_the_default_system_esp() {
    let site = Workspace::new();
    site.host("");
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install = json_payload(&script, "install.json");
    let layout = json_payload(&script, "layout.json");
    let requirements = json_payload(&script, "requirements.json");
    assert!(install.get("bootloader").is_none());
    assert_eq!(install["kernels"], serde_json::json!(["linux"]));
    assert_eq!(install["kernel_params"], serde_json::json!([]));
    assert!(install.get("native_boot").is_none());
    let configuration = read_verified(
        &payload(&script, "bundle.tar.zst").unwrap(),
        install["bundle_sha256"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        configuration
            .manifest
            .declarations
            .iter()
            .filter(|item| item.kind == "boot")
            .count(),
        1
    );
    let disks = configuration.manifest.disks_config().unwrap().unwrap();
    assert_eq!(disks.source.path, "hosts/lab.rb");
    let system = disks.disks.iter().find(|disk| disk.is_system_disk).unwrap();
    assert!(system.partitions.iter().any(|partition| {
        partition.fs == "btrfs"
            && partition.mounts.iter().any(|mount| {
                mount.path.as_deref() == Some("/") && mount.subvol.as_deref() == Some("@root")
            })
    }));
    assert!(
        requirements["required_capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "disks_fstab")
    );
    let mounts = layout["mounts"].as_array().unwrap();
    let esp = mounts
        .iter()
        .find(|mount| mount["path"] == "/boot")
        .unwrap();
    assert!(
        esp["options"]
            .as_str()
            .unwrap()
            .split(',')
            .any(|option| option == "umask=0077")
    );
    assert!(!mounts.iter().any(|mount| mount["path"] == "/efi"));
    let packages = requirements["packages"].as_array().unwrap();
    for package in [
        "linux",
        "linux-firmware",
        "systemd",
        "mkinitcpio",
        "intel-ucode",
        "amd-ucode",
    ] {
        assert!(
            packages.iter().any(|value| value == package),
            "{requirements}"
        );
    }
    assert!(!packages.iter().any(|value| value == "systemd-ukify"));
    assert!(
        requirements["required_capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "boot_systemd"),
        "{requirements}"
    );

    let plan: Value =
        serde_json::from_str(&success(plan_embedded_boot(&site, &script, "uefi"))).unwrap();
    assert_eq!(plan["strategy"], "systemd-boot-native");
    assert_eq!(plan["esp"]["mountpoint"], "/boot");
    assert_eq!(plan["kernels"], serde_json::json!(["linux"]));
    failure(plan_embedded_boot(&site, &script, "bios"), "uefi");
}

#[test]
fn installer_requires_a_release_that_can_apply_account_sudo_rules() {
    for (source, enabled) in [
        ("default_user 'alice'", true),
        ("default_user 'alice', nopasswd: false", false),
    ] {
        let site = Workspace::new();
        site.host(source);
        success(site.generate(&[]));
        let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
        let requirements = json_payload(&script, "requirements.json");
        assert_eq!(
            requirements["required_capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|capability| capability == "account_sudoers"),
            enabled,
            "{requirements}"
        );
        let install = json_payload(&script, "install.json");
        let bundle = read_verified(
            &payload(&script, "bundle.tar.zst").unwrap(),
            install["bundle_sha256"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(
            bundle.manifest.declarations.iter().any(|item| {
                item.kind == "account_sudoers" && item.arguments == [serde_json::json!("alice")]
            }),
            enabled
        );
        assert!(bundle.manifest.declarations.iter().any(|item| {
            item.kind == "ensure_user" && item.arguments == [serde_json::json!("alice")]
        }));
    }
}

#[test]
fn native_boot_reuses_the_ordered_host_declaration_in_the_install_payload() {
    let site = Workspace::new();
    site.host(
        r#"boot bootloader: :systemd_boot, kernels: [:linux_lts, :linux, :linux_zen],
     kernel_params: %w[quiet console=tty0 console=ttyS0,115200n8 quiet]
install do
  dotm_channel :stable
end"#,
    );
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install = json_payload(&script, "install.json");
    let configuration = read_verified(
        &payload(&script, "bundle.tar.zst").unwrap(),
        install["bundle_sha256"].as_str().unwrap(),
    )
    .unwrap();
    let declarations: Vec<_> = configuration
        .manifest
        .declarations
        .iter()
        .filter(|item| item.kind == "boot")
        .collect();
    assert_eq!(declarations.len(), 1);
    assert_eq!(install["dotm_channel"], "stable");
    assert_eq!(
        install["kernels"],
        serde_json::json!(["linux-lts", "linux", "linux-zen"])
    );
    assert_eq!(
        install["kernel_params"],
        serde_json::json!(["quiet", "console=tty0", "console=ttyS0,115200n8", "quiet"])
    );
    assert_eq!(declarations[0].attributes["bootloader"], "systemd_boot");
    for key in ["kernels", "kernel_params"] {
        assert_eq!(declarations[0].attributes[key], install[key]);
    }
    assert!(
        configuration
            .manifest
            .required_capabilities
            .iter()
            .any(|capability| capability == "boot_systemd")
    );
}

#[test]
fn native_boot_rejects_invalid_or_conflicting_declarations() {
    let site = Workspace::new();
    for declaration in [
        "boot bootloader: :grub",
        "boot bootloader: :systemd_boot, kernels: []",
        "boot bootloader: :systemd_boot, kernels: [:linux, :linux]",
        "boot bootloader: :systemd_boot, kernel_params: ['root=UUID=wrong']",
        "boot bootloader: :systemd_boot, kernel_params: ['rw']",
        "boot bootloader: :systemd_boot, kernel_params: ['console=tty0 quiet']",
        "boot bootloader: :systemd_boot, kernel_params: ['loglevel=4;quiet']",
        "boot bootloader: :systemd_boot, kernel_params: ['p=' + 'x' * 1533, 'q']",
        "boot bootloader: :systemd_boot\nboot bootloader: :systemd_boot",
    ] {
        site.host(declaration);
        let error = failure(
            site.dotm(&["build", "--host", "lab"]).output().unwrap(),
            "boot",
        );
        assert!(error.contains("hosts/lab.rb"), "{error}");
    }
    for (old, diagnostic) in [
        ("bootloader :systemd_boot", "bootloader"),
        ("kernel :linux", "kernel"),
    ] {
        site.host(&format!("install do\n  {old}\nend"));
        failure(site.generate(&[]), diagnostic);
        assert!(site.outputs().is_empty());
    }
}

#[test]
fn native_boot_reserves_other_supported_kernel_entries_but_allows_ancestor_directories() {
    let site = Workspace::new();
    site.host("boot bootloader: :systemd_boot\ndirectory '/etc'");
    success(site.generate(&[]));
    site.host(
        "boot bootloader: :systemd_boot\n\
         file '/boot/loader/entries/arch-linux-lts.conf', content: 'title separate configuration'",
    );
    failure(
        site.generate(&["--output", "conflict.sh"]),
        "/boot/loader/entries/arch-linux-lts.conf",
    );
    assert_eq!(site.outputs(), [SCRIPT]);
}

#[test]
fn system_esp_at_efi_is_rejected_during_generation() {
    let site = Workspace::new();
    site.put(
        "repo/hosts/lab.rb",
        format!("disks do\n  {DISK}, esp: {{ mountpoint: '/efi' }}\nend\n"),
    );
    failure(site.generate(&[]), "/boot");
    assert!(site.outputs().is_empty());
}

#[test]
fn generated_installer_rejects_a_writable_system_esp() {
    let site = Workspace::new();
    let declaration = |options: &str| {
        format!(
            r#"disks do
  disk :system, device: :runtime do
    gpt do
      partition :esp, type: :esp, size: '1GiB' do
        filesystem :vfat, mountpoint: '/boot', mount_options: [{options}]
      end
      partition :root, size: :remaining do
        filesystem :ext4, mountpoint: '/'
      end
    end
  end
end
"#
        )
    };
    for options in ["'fmask=0000'", "'umask=0000'", "'dmask=0002'"] {
        site.put("repo/hosts/lab.rb", declaration(options));
        failure(site.generate(&[]), "/boot");
        assert!(site.outputs().is_empty());
    }
    site.put(
        "repo/hosts/lab.rb",
        declaration("'fmask=0133', 'dmask=0022'"),
    );
    success(site.generate(&[]));
}

#[test]
fn generated_manifests_describe_the_selected_host_and_its_effective_packages() {
    let site = Workspace::new();
    site.put("repo/hosts/other.rb", "packages 'g1-other-host-package'\n");
    site.host(
        r#"packages 'git'
boot bootloader: :systemd_boot, kernels: [:linux_lts, :linux]
install do
  dotm_channel :stable
end
use_module 'network/networkmanager', connections: {
  labwired: { type: :ethernet, interface: 'enp1s0' }
}"#,
    );
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let manifest: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    assert_eq!(manifest["schema"], 1);
    assert_eq!(manifest["host"], "lab");
    assert!(manifest.get("bootloader").is_none());
    assert_eq!(
        manifest["kernels"],
        serde_json::json!(["linux-lts", "linux"])
    );
    assert_eq!(manifest["dotm_channel"], "stable");
    assert!(payload(&script, "identity.age").is_none());
    assert!(payload(&script, "age").is_none());

    let network: Value =
        serde_json::from_slice(&payload(&script, "network.json").unwrap()).unwrap();
    assert_eq!(network["schema"], 1);
    assert_eq!(network["connections"]["labwired"]["type"], "ethernet");
    assert_eq!(network["connections"]["labwired"]["interface"], "enp1s0");

    let requirements: Value =
        serde_json::from_slice(&payload(&script, "requirements.json").unwrap()).unwrap();
    assert_eq!(requirements["schema"], 1);
    assert_eq!(requirements["host"], "lab");
    let packages = requirements["packages"].as_array().unwrap();
    for package in ["git", "networkmanager", "linux", "linux-lts", "btrfs-progs"] {
        assert!(
            packages.iter().any(|entry| entry == package),
            "{requirements}"
        );
    }
    assert!(
        !packages
            .iter()
            .any(|entry| entry == "g1-other-host-package"),
        "{requirements}"
    );

    let configuration = read_verified(
        &payload(&script, "bundle.tar.zst").unwrap(),
        manifest["bundle_sha256"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(configuration.manifest.host, "lab");
}

#[test]
fn generated_device_preview_keeps_existing_partitions_under_their_disk() {
    let site = Workspace::new();
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    site.put(
        "repo/subdir/preflight.py",
        payload(&script, "preflight.py").unwrap(),
    );
    site.restrict_runtime();
    let lsblk = site.path("bin/lsblk");
    if lsblk.is_symlink() {
        fs::remove_file(lsblk).unwrap();
    }
    // lsblk --json emits children only for tree output or when NAME is requested.
    // The fixture drives the packaged preview without binding any host block device.
    site.executable(
        "lsblk",
        r#"for argument; do
  case $argument in
    --tree|--tree=*|-T|NAME|NAME,*|*,NAME|*,NAME,*)
      printf '%s\n' '{"blockdevices":[{"path":"/dev/fixture","type":"disk","children":[{"path":"/dev/fixture1","type":"part","partlabel":"FIXTURE_ROOT"}]}]}'
      exit 0
      ;;
  esac
done
printf '%s\n' '{"blockdevices":[{"path":"/dev/fixture","type":"disk"},{"path":"/dev/fixture1","type":"part","partlabel":"FIXTURE_ROOT"}]}'
"#,
    );
    let view = success(
        site.bash(&[
            "-c",
            r#"python3 -I -c 'import json, runpy; module = runpy.run_path("preflight.py"); print(json.dumps(module["device_view"]("/dev/fixture")))'"#,
        ])
        .output()
        .unwrap(),
    );
    let disk: Value = serde_json::from_str(&view).unwrap();
    assert_eq!(disk["path"], "/dev/fixture");
    assert_eq!(disk["children"][0]["path"], "/dev/fixture1");
    assert_eq!(disk["children"][0]["partlabel"], "FIXTURE_ROOT");
}

const WIFI_PSK: &[u8] = b"synthetic-test-wireless-key-213";
const INSTALL_PASSPHRASE: &str = "synthetic-test-install-key-213";

fn generation_umask(command: &mut Command) {
    // Limit the umask change to the generator child, even when tests run in parallel.
    unsafe {
        command.pre_exec(|| {
            nix::libc::umask(0o022);
            Ok(())
        });
    }
}

#[test]
fn generation_keeps_staged_inputs_private_while_waiting_for_the_installation_passphrase() {
    let site = Workspace::new();
    let identity = site.path("identity.txt");
    age_fixture::workspace_identity(&site.path("repo"), &identity);
    site.host("file '/tmp/install-private-fixture', content: secret('@/secrets/fixture.age')");
    age_fixture::seal(
        &site.path("repo"),
        "fixture",
        b"synthetic-private-fixture-213",
    );
    let shared = site.path("shared");
    fs::create_dir(&shared).unwrap();
    for path in [site.root.path(), shared.as_path()] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let output = shared.join(SCRIPT);
    let mut command = site.dotm(INSTALL);
    command
        .arg("--identity")
        .arg(&identity)
        .arg("--output")
        .arg(&output);
    generation_umask(&mut command);

    let mut terminal = terminal::Terminal::spawn(command);
    terminal.prompt();
    let staging = fs::read_dir(&shared)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let metadata = entry.metadata().unwrap();
            (metadata.is_dir(), metadata.permissions().mode() & 0o7777)
        })
        .collect::<Vec<_>>();
    kill(terminal.pid(), Signal::SIGTERM).unwrap();
    assert!(!terminal.finish().status.success());
    assert!(!output.exists());
    assert_eq!(
        fs::read_dir(shared).unwrap().count(),
        0,
        "staging leaked after cancellation"
    );
    assert_eq!(staging.len(), 1, "expected one isolated staging directory");
    let (directory, mode) = staging[0];
    assert!(
        directory,
        "only staging directories may exist before setting the installation passphrase"
    );
    assert_eq!(
        mode, 0o700,
        "staging mode while waiting for the key was {mode:04o}"
    );
}

#[test]
fn rejects_conflicting_or_mismatched_installer_identity_options() {
    let site = Workspace::new();
    let identity = site.path("identity.txt");
    age_fixture::workspace_identity(&site.path("repo"), &identity);
    let wrong = site.path("wrong.txt");
    age_fixture::native_identity(&wrong);
    failure(
        site.generate(&["--identity", identity.to_str().unwrap(), "--no-identities"]),
        "--no-identities",
    );
    let error = failure(
        site.generate(&["--identity", wrong.to_str().unwrap()]),
        "不匹配",
    );
    assert!(!error.contains("AGE-SECRET-KEY-"));
    assert!(site.outputs().is_empty());
}

#[test]
#[ignore = "requires the pinned Arch age package and a compatible runtime loader"]
fn livecd_age_verifies_secrets_without_installed_age_or_dotm() {
    let site = Workspace::with_arch_age_package();
    site.host("disable_cache!\ninclude_file 'hosts/lab/network/wifi.rb'");
    site.put(
        "repo/hosts/lab/network/wifi.rb",
        r#"use_feature 'wifi', connections: {
  labwireless: { type: :wifi, ssid: 'test-213', psk_secret: './wifi.lab.age' }
}"#,
    );
    site.put(
        "repo/features/wifi.rb",
        r#"param :connections, required: true
use_module 'network/networkmanager', connections: params[:connections]
"#,
    );
    site.put(
        "repo/hosts/other.rb",
        "file '/tmp/sensitive', content: secret('@/secrets/other.age')\n",
    );
    let identity = site.path("identity.txt");
    age_fixture::workspace_identity(&site.path("repo"), &identity);
    let wifi_path = "hosts/lab/network/wifi.lab.age";
    let selected = age_fixture::seal_path(&site.path("repo"), wifi_path, WIFI_PSK);
    let decoy = age_fixture::seal_path(&site.path("repo"), "features/wifi.lab.age", b"wrong-psk");
    let other = age_fixture::seal(&site.path("repo"), "other", b"synthetic-other-secret");
    let unused = age_fixture::seal(
        &site.path("repo"),
        "unreferenced",
        b"synthetic-unused-secret",
    );

    let missing = site.generate(&[]);
    let error = failure(missing, "--no-identities");
    assert!(!error.contains("AGE-SECRET-KEY-"));
    assert!(site.outputs().is_empty());

    success(site.generate(&["--no-identities"]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let manifest: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    let configuration = read_verified(
        &payload(&script, "bundle.tar.zst").unwrap(),
        manifest["bundle_sha256"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(configuration.manifest.host, "lab");
    assert!(configuration.blobs.values().any(|bytes| bytes == &selected));
    assert!(
        configuration
            .blobs
            .values()
            .all(|bytes| bytes != &other && bytes != &unused && bytes != &decoy)
    );
    assert_eq!(
        manifest["secret_blobs"],
        serde_json::json!({ (wifi_path): format!("{:x}", Sha256::digest(&selected)) })
    );
    let requirements: Value =
        serde_json::from_slice(&payload(&script, "requirements.json").unwrap()).unwrap();
    assert!(
        requirements["required_capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "secret-paths"),
        "{requirements}"
    );
    assert!(payload(&script, "identity.age").is_none());
    let network: Value =
        serde_json::from_slice(&payload(&script, "network.json").unwrap()).unwrap();
    assert_eq!(
        network["connections"]["labwireless"]["psk_secret"],
        format!("{:x}", Sha256::digest(&selected))
    );
    assert!(!script.contains(std::str::from_utf8(WIFI_PSK).unwrap()));
    assert_eq!(
        format!("{:x}", Sha256::digest(payload(&script, "age").unwrap())),
        "5b019ea75c470967c39a3cacb4035e8ae2bdfe94c7f3ff9ff3655459122c06c1"
    );

    site.restrict_runtime();
    let wrong = site.path("wrong.txt");
    age_fixture::native_identity(&wrong);
    failure(site.plan(&["--identity", wrong.to_str().unwrap()]), "私钥");
    let multiple = site.path("multiple.txt");
    let expected = fs::read_to_string(&identity).unwrap();
    site.put(
        "multiple.txt",
        format!(
            "{}\n{}\n",
            expected.trim_end(),
            fs::read_to_string(wrong).unwrap().trim_end()
        ),
    );
    fs::set_permissions(&multiple, fs::Permissions::from_mode(0o600)).unwrap();
    failure(
        site.plan(&["--identity", multiple.to_str().unwrap()]),
        "需要且仅需要一把原生 age 私钥",
    );
    let identity_path = identity.to_str().unwrap();
    let report = success(site.plan(&["--identity", identity_path]));
    assert!(report.contains("工作区私钥与引用密文: 已验证"), "{report}");

    let embedded = "with-identity.sh";
    let mut generate = site.dotm(INSTALL);
    generate.args(["--output", embedded, "--identity", identity_path]);
    generation_umask(&mut generate);
    success(terminal::run(
        generate,
        &[INSTALL_PASSPHRASE, INSTALL_PASSPHRASE],
    ));
    let embedded_path = site.path(&format!("repo/subdir/{embedded}"));
    assert_eq!(
        fs::metadata(&embedded_path).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    let script = fs::read_to_string(embedded_path).unwrap();
    let sealed = payload(&script, "identity.age").unwrap();
    let decryptor = age::Decryptor::new_buffered(ArmoredReader::new(sealed.as_slice())).unwrap();
    assert!(decryptor.is_scrypt());
    let key = age::scrypt::Identity::new(SecretString::from(INSTALL_PASSPHRASE.to_owned()));
    let mut plaintext = Vec::new();
    decryptor
        .decrypt([&key as &dyn age::Identity].into_iter())
        .unwrap()
        .read_to_end(&mut plaintext)
        .unwrap();
    assert!(
        std::str::from_utf8(&plaintext)
            .unwrap()
            .lines()
            .any(|line| line == expected.trim())
    );

    failure(
        terminal::run(
            site.bash(&[embedded, "plan", "--unlock"]),
            &["wrong-test-passphrase"],
        ),
        "解锁",
    );
    site.assert_cleanup();

    let trial = site.bash(&[embedded, "plan", "--unlock"]);
    let report = success(terminal::run(trial, &[INSTALL_PASSPHRASE]));
    assert!(report.contains("工作区私钥与引用密文: 已验证"), "{report}");
    assert!(!report.contains(INSTALL_PASSPHRASE));
    assert!(!report.contains(std::str::from_utf8(WIFI_PSK).unwrap()));
    assert!(!site.path("forbidden.log").exists());
    site.assert_cleanup();

    let legacy = site.path("data/dotm/identity.age");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let legacy = legacy.to_str().unwrap();
    success(terminal::run(
        site.dotm(&[
            "secret",
            "key",
            "export",
            legacy,
            "--identity",
            identity_path,
        ]),
        &[terminal::PASSPHRASE, terminal::PASSPHRASE],
    ));
    let embedded = "with-legacy-identity.sh";
    let mut generate = site.dotm(INSTALL);
    generate.args(["--output", embedded, "--identity", legacy]);
    success(terminal::run(
        generate,
        &[terminal::PASSPHRASE, INSTALL_PASSPHRASE, INSTALL_PASSPHRASE],
    ));
    let report = success(terminal::run(
        site.bash(&[embedded, "plan", "--unlock"]),
        &[INSTALL_PASSPHRASE],
    ));
    assert!(report.contains("工作区私钥与引用密文: 已验证"), "{report}");
    site.assert_cleanup();
}

#[test]
fn installer_uses_tuna_pacman_mirror_by_default_and_supports_overrides() {
    let site = Workspace::new();
    let tuna = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch";
    let tuna_db = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db";

    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    assert_eq!(install["arch_mirror"], tuna);
    let network: Value =
        serde_json::from_slice(&payload(&script, "network.json").unwrap()).unwrap();
    assert_eq!(network["arch_mirror"], tuna);
    let sources = network["sources"].as_array().unwrap();
    assert!(
        sources.iter().any(|entry| entry == tuna_db),
        "expected default TUNA core.db in {network}"
    );
    assert!(
        !sources.iter().any(|entry| entry
            .as_str()
            .is_some_and(|s| s.contains("archive.archlinux.org"))),
        "unexpected archive snapshot source in {network}"
    );

    site.restrict_runtime();
    let default_plan = success(site.plan(&["--online"]));
    assert!(
        default_plan.contains(&format!("Arch 镜像源: {tuna}")),
        "{default_plan}"
    );
    assert!(default_plan.contains(tuna_db), "{default_plan}");
    assert!(!default_plan.contains("Arch snapshot"), "{default_plan}");

    let ustc_root = "https://mirrors.ustc.edu.cn/archlinux/";
    let ustc = "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch";
    let ustc_db = "https://mirrors.ustc.edu.cn/archlinux/core/os/x86_64/core.db";
    let env_plan = success(
        site.bash(&[SCRIPT, "plan", "--online"])
            .env("DOTM_ARCH_MIRROR", ustc_root)
            .output()
            .unwrap(),
    );
    assert!(
        env_plan.contains(&format!("Arch 镜像源: {ustc}")),
        "{env_plan}"
    );
    assert!(env_plan.contains(ustc_db), "{env_plan}");
    assert!(!env_plan.contains(tuna_db), "{env_plan}");

    let custom_template = "https://mirror.example.test/arch/$repo/$arch";
    let custom_db = "https://mirror.example.test/arch/core/x86_64/core.db";
    let flag_plan = success(
        site.bash(&[SCRIPT, "plan", "--online", "--mirror", custom_template])
            .env("DOTM_ARCH_MIRROR", ustc_root)
            .output()
            .unwrap(),
    );
    assert!(
        flag_plan.contains(&format!("Arch 镜像源: {custom_template}")),
        "{flag_plan}"
    );
    assert!(flag_plan.contains(custom_db), "{flag_plan}");
    assert!(!flag_plan.contains(ustc_db), "{flag_plan}");

    site.host(&format!(
        r#"
install do
  mirror "{ustc_root}"
end
"#
    ));
    success(site.generate(&[]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    assert_eq!(install["arch_mirror"], ustc);
    let network: Value =
        serde_json::from_slice(&payload(&script, "network.json").unwrap()).unwrap();
    assert_eq!(network["arch_mirror"], ustc);
    assert!(
        network["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry == ustc_db),
        "{network}"
    );

    success(site.generate(&["--mirror", custom_template]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    assert_eq!(install["arch_mirror"], custom_template);
    let network: Value =
        serde_json::from_slice(&payload(&script, "network.json").unwrap()).unwrap();
    assert_eq!(network["arch_mirror"], custom_template);
    assert!(
        network["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry == custom_db),
        "{network}"
    );

    let local_mirror = "file:///srv/local-arch";
    success(site.generate(&["--mirror", local_mirror]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let network: Value =
        serde_json::from_slice(&payload(&script, "network.json").unwrap()).unwrap();
    assert_eq!(
        network["arch_mirror"],
        "file:///srv/local-arch/$repo/os/$arch"
    );
    assert!(
        network["sources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| !entry.as_str().unwrap_or_default().starts_with("file://")),
        "{network}"
    );
    let local_plan = success(site.plan(&["--online"]));
    assert!(
        local_plan.contains("Arch 镜像源: file:///srv/local-arch/$repo/os/$arch"),
        "{local_plan}"
    );

    let ipv6_mirror = "https://[::1]:8443/archlinux";
    success(site.generate(&["--mirror", ipv6_mirror]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    assert_eq!(
        install["arch_mirror"],
        "https://[::1]:8443/archlinux/$repo/os/$arch"
    );
    let ipv6_plan = success(site.plan(&["--online"]));
    assert!(
        ipv6_plan.contains("Arch 镜像源: https://[::1]:8443/archlinux/$repo/os/$arch"),
        "{ipv6_plan}"
    );

    for bad in [
        "http://mirrors.tuna.tsinghua.edu.cn/archlinux",
        "https://user:pass@mirrors.tuna.tsinghua.edu.cn/archlinux",
        "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$arch",
        "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/$machine",
        "https://mirrors.tuna.tsinghua.edu.cn/archlinux?x=1",
        "https://mirrors.tuna.tsinghua.edu.cn:00080/archlinux",
        "https://[:::]/archlinux",
        "https://[fe80::1%eth0]/archlinux",
        "https://[fe80::1%`id`]/archlinux",
        "file://other-host/archlinux",
        "file:///",
        "file:////",
    ] {
        failure(site.generate(&["--mirror", bad]), "镜像源");
    }

    for bad in [
        "http://insecure.example/archlinux",
        "https://[:::]/archlinux",
        "https://[fe80::1%eth0]/archlinux",
        "https://mirror.example:00080/archlinux",
        "file:////",
    ] {
        site.host(&format!(
            r#"
install do
  mirror "{bad}"
end
"#
        ));
        failure(site.generate(&[]), "mirror");
    }

    site.host("");
    success(site.generate(&[]));
    site.put(&format!("repo/subdir/{RESOURCES}"), unrelated_archive());
    failure(
        site.plan(&["--mirror", "https://mirrors.ustc.edu.cn/archlinux"]),
        "资源",
    );
    site.assert_cleanup();
}

#[test]
fn rejects_trailing_slash_output_path_early() {
    let site = Workspace::new();

    for subcommand in [
        &["installer", "script"][..],
        &["installer", "image", "build"],
    ] {
        let args = [subcommand, &["-H", "lab", "-o", "nonexistent/"]].concat();
        let output = site.dotm(&args).output().unwrap();
        failure(output, "输出路径必须是常规文件或符号链接");
        assert!(site.outputs().is_empty());
        assert!(!site.path("repo/subdir/nonexistent").exists());
    }
}

#[test]
fn rejects_managed_mount_dropin_and_invalid_offline_env_mirror() {
    let site = Workspace::new();
    site.host(
        r#"systemd.dropin 'home.mount', '60-dotm-environment.conf' do
  description 'override managed mount'
end"#,
    );
    let error = failure(
        site.generate(&[]),
        "/etc/systemd/system/home.mount.d/60-dotm-environment.conf",
    );
    assert!(
        error.contains("disks conflicts with systemd unit file"),
        "{error}"
    );
    assert!(
        error.contains("hosts/lab.rb:1") && error.contains("hosts/lab.rb:4"),
        "{error}"
    );
    assert!(site.outputs().is_empty());

    site.host("");
    let bad_offline = site
        .dotm(INSTALL)
        .arg("--offline")
        .env("DOTM_ARCH_MIRROR", "http://insecure.example/archlinux")
        .output()
        .unwrap();
    assert_eq!(bad_offline.status.code(), Some(2), "{bad_offline:?}");
    failure(bad_offline, "镜像源");
    assert!(site.outputs().is_empty());

    // Non-offline builds do not read build-time DOTM_ARCH_MIRROR.
    let online_output = site
        .dotm(INSTALL)
        .env("DOTM_ARCH_MIRROR", "http://insecure.example/archlinux")
        .output()
        .unwrap();
    success(online_output);
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install: Value =
        serde_json::from_slice(&payload(&script, "install.json").unwrap()).unwrap();
    assert_eq!(
        install["arch_mirror"],
        "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch"
    );
}

#[test]
fn dsl2_installer_embeds_the_arch_contract_and_effective_boot_policy() {
    let site = Workspace::new();
    site.put(
        "repo/hosts/lab.rb",
        format!(
            r#"dsl 2
disks do
  {DISK}
end
boot {{ kernel :lts; kernel :standard; params 'quiet' }}
install do
  mirror 'https://mirror.example.org/archlinux'
end
packages :json_query
"#
        ),
    );
    success(site.generate(&["--no-identities"]));
    let script = fs::read_to_string(site.path(&format!("repo/subdir/{SCRIPT}"))).unwrap();
    let install = json_payload(&script, "install.json");
    let config = read_verified(
        &payload(&script, "bundle.tar.zst").unwrap(),
        install["bundle_sha256"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        install["kernels"],
        serde_json::json!(["linux-lts", "linux"])
    );
    assert!(install.to_string().contains("mirror.example.org"));
    assert!(
        config
            .manifest
            .required_capabilities
            .iter()
            .any(|c| c == "target_platform")
    );
    assert!(
        config
            .manifest
            .declarations
            .iter()
            .any(|d| d.kind == "packages" && d.arguments.iter().any(|p| p == "jq"))
    );
}
