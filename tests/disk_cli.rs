#[path = "support/workspace.rs"]
mod test_workspace;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::json;
use tempfile::TempDir;

struct Workspace(TempDir);

#[test]
fn provision_does_not_treat_a_dry_run_flag_as_a_host() {
    let workspace = Workspace::new();
    workspace.put(
        "hosts/--dry-run.rb",
        "File.write('evaluated', 'yes'); abort",
    );
    let output = workspace
        .dotm(&["disk", "provision", "data", "-H", "--dry-run"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!workspace.path().join("evaluated").exists());
}

impl Workspace {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn put(&self, relative: &str, content: impl AsRef<[u8]>) {
        test_workspace::put(self.path(), relative, content);
    }

    fn dotm(&self, args: &[&str]) -> Command {
        let mut command = test_workspace::dotm(self.path());
        command
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .args(args);
        command
    }

    fn generate(&self, output: &str, extras: &[&str]) -> Output {
        self.dotm(&["disk", "script", "-H", "lab", "-o", output])
            .args(extras)
            .output()
            .unwrap()
    }

    fn disks(&self, declaration: &str) {
        self.put("hosts/lab/host.rb", "default_user 'alice'\n");
        self.put("hosts/lab/disks.rb", declaration);
    }

    fn bash(&self) -> Command {
        // Resolve Bash before changing the child's search path for offline tests.
        let bash: PathBuf = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join("bash"))
            .find(|path| path.is_file())
            .expect("Bash is required by the generated script");
        let mut command = Command::new(bash);
        command
            .current_dir(self.path())
            .env_remove("BASH_ENV")
            .env_remove("ENV");
        command
    }

    fn generated_requirements(&self, script: &str) -> String {
        stdout(
            self.bash()
                .env("PATH", "")
                .args([script, "requirements"])
                .output()
                .unwrap(),
        )
    }

    fn mock_package_manifest(&self) {
        // This target baseline already provides all required software packages.
        self.put(
            "arch-packages/manifest.json",
            json!({
                "version": 1,
                "architecture": "x86_64",
                "requirements": [
                    {"name": "snapper", "version": "1.2-1", "dependencies": []},
                    {"name": "btrfs-progs", "version": "6.2-1", "dependencies": []}
                ],
                "packages": []
            })
            .to_string(),
        );
    }

    // Inspect generated functions without dispatching a device operation.
    fn inspect(&self, script: &str, args: &[&str], commands: &str) -> String {
        let output = self.bash().args(["-n", script]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let source = fs::read_to_string(self.path().join(script)).unwrap();
        let data_and_functions = source
            .trim_end()
            .strip_suffix("disk_main \"$@\"")
            .expect("the script should end with dispatch");
        let mut bash = self
            .bash()
            .args(["-s", "--"])
            .args(args)
            .env("PATH", "")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut input = bash.stdin.take().unwrap();
            writeln!(input, "{data_and_functions}").unwrap();
            input.write_all(commands.as_bytes()).unwrap();
        }
        stdout(bash.wait_with_output().unwrap())
    }

    fn columns(&self, script: &str, names: &[&str]) -> BTreeMap<String, Vec<String>> {
        let output = self.inspect(
            script,
            names,
            r#"for name; do
  declare -n column="$name"
  printf '%s\0' "$name" "${#column[@]}" "${column[@]}"
done
"#,
        );
        let mut fields = output.split_terminator('\0');
        names
            .iter()
            .map(|name| {
                assert_eq!(fields.next(), Some(*name));
                let length: usize = fields.next().unwrap().parse().unwrap();
                (
                    (*name).to_owned(),
                    (0..length)
                        .map(|_| fields.next().unwrap().to_owned())
                        .collect(),
                )
            })
            .collect()
    }
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "exit {}\nstdout {}\nstderr {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn stderr(output: Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    assert!(!output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

const GPT_BTRFS: &str = "disk :system, device: :runtime, preset: :gpt_btrfs";
const PACKAGES: &[&str] = &["--arch-packages", "arch-packages"];

#[test]
fn host_disk_entry_points_evaluate_only_the_disk_configuration() {
    let declaration = r#"disk :system, device: :runtime do
  gpt do
    partition :root, size: :remaining, label: "ROOT" do
      filesystem :xfs, mountpoint: "/"
    end
  end
end
"#;
    let workspace = Workspace::new();
    workspace.put(
        "hosts/lab.rb",
        format!(
            "# disks do\nignored_text = 'disks do ... end'\nraise 'ordinary host evaluated'\ndisks do\n{declaration}end\n"
        ),
    );
    stdout(workspace.generate("inline.sh", &[]));
    fs::remove_file(workspace.path().join("hosts/lab.rb")).unwrap();

    workspace.put(
        "hosts/lab/host.rb",
        format!("raise 'ordinary host evaluated'\ndisks do\n{declaration}end\n"),
    );
    stdout(workspace.generate("directory.sh", &[]));

    workspace.put("hosts/lab/host.rb", "raise 'ordinary host evaluated'\n");
    workspace.put("hosts/lab/disks.rb", declaration);
    stdout(workspace.generate("independent.sh", &[]));

    let names = ["D_NAME", "D_DEVICE", "P_LABEL", "P_FS", "M_PATH"];
    let expected = workspace.columns("independent.sh", &names);
    assert_eq!(expected["D_NAME"], ["system"]);
    assert_eq!(expected["D_DEVICE"], ["runtime"]);
    assert_eq!(expected["P_LABEL"], ["ROOT"]);
    assert_eq!(expected["P_FS"], ["xfs"]);
    assert_eq!(expected["M_PATH"], ["/"]);
    for script in ["inline.sh", "directory.sh"] {
        assert_eq!(workspace.columns(script, &names), expected);
    }

    workspace.put("hosts/lab/host.rb", format!("disks do\n{declaration}end\n"));
    let error = stderr(workspace.generate("conflict.sh", &[]));
    assert!(
        error.contains("disks.rb") && error.contains("host.rb"),
        "{error}"
    );
    assert!(!workspace.path().join("conflict.sh").exists());
}

#[test]
fn ordinary_build_validates_inline_and_independent_disks_with_source_locations() {
    let workspace = Workspace::new();
    let invalid = "disk :data, device: :runtime, preset: :unknown_disk_preset";
    for (host, independent, source) in [
        (
            format!("disks do\n  {invalid}\nend\n"),
            None,
            "hosts/lab.rb:2",
        ),
        (
            "packages 'git'\n".to_owned(),
            Some(invalid),
            "hosts/lab/disks.rb:1",
        ),
    ] {
        workspace.put("hosts/lab.rb", host);
        if let Some(contents) = independent {
            workspace.put("hosts/lab/disks.rb", contents);
        }
        let output = workspace
            .dotm(&["build", "--host", "lab"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains(source) && error.contains("unknown disk preset"),
            "{error}"
        );
    }
}

#[test]
fn installation_presets_produce_expected_partition_labels_and_mounts() {
    let workspace = Workspace::new();
    let cases = [
        (
            "gpt_xfs",
            "gpt",
            vec!["esp", "linux"],
            vec!["ESP", "ROOT"],
            vec!["vfat", "xfs"],
            vec!["/", "/boot"],
        ),
        (
            "gpt_btrfs",
            "gpt",
            vec!["esp", "linux"],
            vec!["ESP", "ROOT"],
            vec!["vfat", "btrfs"],
            vec!["/", "/boot", "/home", "/var/cache", "/var/log"],
        ),
        (
            "mbr_xfs",
            "mbr",
            vec!["linux"],
            vec!["ROOT"],
            vec!["xfs"],
            vec!["/"],
        ),
    ];
    for (preset, table, types, labels, filesystems, expected_mounts) in cases {
        workspace.disks(&format!(
            "disk :system, device: '/dev/no-such-device', preset: :{preset}\n"
        ));
        let script = format!("{preset}.sh");
        stdout(workspace.generate(&script, &[]));
        let actual = workspace.columns(
            &script,
            &[
                "D_TABLE",
                "P_SIZE",
                "P_TYPE",
                "P_LABEL",
                "P_FSLABEL",
                "P_FS",
                "M_PART",
                "M_PATH",
                "M_SUBVOL",
                "S_NAME",
            ],
        );
        assert_eq!(actual["D_TABLE"], [table], "{preset}");
        assert_eq!(actual["P_TYPE"], types, "{preset}");
        assert_eq!(actual["P_FSLABEL"], labels, "{preset}");
        assert_eq!(actual["P_FS"], filesystems, "{preset}");
        let (expected_labels, expected_sizes) = if table == "gpt" {
            (vec!["ESP", "ROOT"], vec!["1024", "remaining"])
        } else {
            (vec![""], vec!["remaining"])
        };
        assert_eq!(actual["P_LABEL"], expected_labels, "{preset}");
        assert_eq!(actual["P_SIZE"], expected_sizes, "{preset}");
        let mut mounts = actual["M_PATH"].clone();
        mounts.sort();
        assert_eq!(mounts, expected_mounts, "{preset}");
        assert_eq!(actual["M_PATH"][0], "/");
        let root_partition = actual["M_PART"][0].parse::<usize>().unwrap();
        assert_eq!(actual["P_FSLABEL"][root_partition], "ROOT");
        assert!(actual["S_NAME"].is_empty());
        if preset == "gpt_btrfs" {
            assert_eq!(actual["M_SUBVOL"][0], "@root");
        }
        let requirements = workspace.generated_requirements(&script);
        assert!(requirements.contains("wipefs"), "{requirements}");
        assert!(requirements.contains("sfdisk"), "{requirements}");
        assert!(!requirements.contains("arch-chroot"), "{requirements}");
    }
}

#[test]
fn esp_options_and_independent_partition_labels_are_preserved() {
    let workspace = Workspace::new();
    workspace.disks(
        r#"disk :system, device: :runtime, preset: :gpt_btrfs,
  esp: {size: "2GiB", mountpoint: "/boot", label: "BOOT"}
disk :data, device: "/dev/disk/by-path/pci-0000:00:04.0" do
  gpt do
    partition :data, size: :remaining, label: "projects-parent" do
      filesystem :xfs, label: "PROJECTS", mountpoint: "/srv/projects"
    end
  end
end
"#,
    );
    stdout(workspace.generate("lab.sh", &[]));
    let actual = workspace.columns(
        "lab.sh",
        &[
            "D_DEVICE",
            "P_LABEL",
            "P_FSLABEL",
            "P_SIZE",
            "P_TYPE",
            "M_PATH",
            "M_PART",
        ],
    );
    assert_eq!(
        actual["D_DEVICE"],
        ["runtime", "/dev/disk/by-path/pci-0000:00:04.0"]
    );
    assert_eq!(actual["P_LABEL"], ["BOOT", "ROOT", "projects-parent"]);
    assert_eq!(actual["P_FSLABEL"], ["BOOT", "ROOT", "PROJECTS"]);
    assert_eq!(actual["P_SIZE"], ["2048", "remaining", "remaining"]);
    assert_eq!(actual["P_TYPE"], ["esp", "linux", "linux"]);
    let mounts: BTreeMap<_, _> = actual["M_PATH"]
        .iter()
        .zip(&actual["M_PART"])
        .map(|(path, part)| (path.as_str(), part.as_str()))
        .collect();
    assert_eq!(mounts["/boot"], "0");
    assert_eq!(mounts["/"], "1");
    assert_eq!(mounts["/srv/projects"], "2");
    assert!(!mounts.contains_key("/efi"));
}

#[test]
fn disk_script_default_output_refuses_to_overwrite() {
    let workspace = Workspace::new();
    workspace.disks(GPT_BTRFS);
    let caller = workspace.path().join("out");
    fs::create_dir(&caller).unwrap();
    let output = caller.join("disk-lab.sh");
    let generate = || {
        workspace
            .dotm(&["disk", "script", "--host", "lab"])
            .current_dir(&caller)
            .output()
            .unwrap()
    };

    stdout(generate());
    let original = fs::read(&output).unwrap();
    assert!(!original.is_empty());
    assert!(!workspace.path().join("disk-lab.sh").exists());
    stderr(generate());
    assert_eq!(fs::read(&output).unwrap(), original);
}

#[test]
fn disk_script_home_options() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    workspace.disks(&format!(
        "{GPT_BTRFS}, home: false, snapper: {{ root: true, home: false }}\n"
    ));
    stdout(workspace.generate("no-home.sh", PACKAGES));
    let columns = workspace.columns("no-home.sh", &["M_PATH", "M_SUBVOL", "S_NAME"]);
    let mut mounts = columns["M_PATH"].clone();
    mounts.sort();
    assert_eq!(
        mounts,
        ["/", "/.snapshots", "/boot", "/var/cache", "/var/log"]
    );
    assert!(!columns["M_SUBVOL"].iter().any(|name| name == "@home"));
    assert_eq!(columns["S_NAME"], ["root"]);

    let gpt_xfs = "disk :system, device: :runtime, preset: :gpt_xfs";
    workspace.disks(&format!("{gpt_xfs}, home: false\n"));
    stdout(workspace.generate("xfs-no-home.sh", &[]));
    let columns = workspace.columns("xfs-no-home.sh", &["P_FS", "M_PATH"]);
    assert_eq!(columns["P_FS"], ["vfat", "xfs"]);
    assert!(!columns["M_PATH"].iter().any(|mount| mount == "/home"));

    for (i, (size, mib)) in [("512", "512"), ("'512MiB'", "512"), ("'2GiB'", "2048")]
        .into_iter()
        .enumerate()
    {
        let script = format!("xfs-home-{i}.sh");
        workspace.disks(&format!("{gpt_xfs}, home: true, home_size: {size}\n"));
        stdout(workspace.generate(&script, &[]));
        let columns = workspace.columns(
            &script,
            &["P_LABEL", "P_FSLABEL", "P_SIZE", "P_FS", "M_PATH", "M_PART"],
        );
        assert_eq!(columns["P_LABEL"], ["ESP", "ROOT", "HOME"]);
        assert_eq!(columns["P_FSLABEL"], ["ESP", "ROOT", "HOME"]);
        assert_eq!(columns["P_SIZE"], ["1024", "remaining", mib]);
        assert_eq!(columns["P_FS"], ["vfat", "xfs", "xfs"]);
        let home = columns["M_PATH"].iter().position(|mount| mount == "/home");
        assert_eq!(
            home.map(|index| columns["M_PART"][index].as_str()),
            Some("2")
        );
    }

    for (declaration, diagnostic) in [
        (format!("{gpt_xfs}, home: true"), "home_size"),
        (
            format!("{gpt_xfs}, home: false, home_size: 512"),
            "home_size",
        ),
        (format!("{gpt_xfs}, home_size: 512"), "home_size"),
        (format!("{gpt_xfs}, home: nil"), "home"),
        (
            format!("{GPT_BTRFS}, home: true, home_size: 512"),
            "home_size",
        ),
        (
            format!("{GPT_BTRFS}, home: false, home_size: 512"),
            "home_size",
        ),
        (
            format!("{GPT_BTRFS}, home: false, snapper: {{ home: true }}"),
            "home",
        ),
        (
            "disk :system, device: :runtime, preset: :mbr_xfs, home: false".to_owned(),
            "home",
        ),
    ]
    .into_iter()
    .chain(
        [":remaining", "nil", "0", "-1", "1.5", "'512MB'", "'0GiB'"]
            .into_iter()
            .map(|size| {
                (
                    format!("{gpt_xfs}, home: true, home_size: {size}"),
                    "home_size",
                )
            }),
    ) {
        workspace.disks(&format!("{declaration}\n"));
        let error = stderr(workspace.generate("invalid-home.sh", PACKAGES));
        assert!(
            error.contains("disks.rb") && error.contains(diagnostic),
            "{declaration}\n{error}"
        );
        assert!(!workspace.path().join("invalid-home.sh").exists());
    }
}

#[test]
fn disk_script_fixed_home_respects_small_disk_and_sector_boundaries() {
    let workspace = Workspace::new();
    workspace.disks(
        "disk :system, device: :runtime, preset: :gpt_xfs, home: true, home_size: '300MiB'\n",
    );
    stdout(workspace.generate("lab.sh", &[]));

    const MIB: u64 = 1_048_576;
    for logical_sector in [512_u64, 4096] {
        let minimum_capacity = 1625 * MIB + 16384 + logical_sector;
        let sectors_per_mib = MIB / logical_sector;
        for (size, disk_bytes, should_fit) in [
            ("exact", minimum_capacity, true),
            (
                "unaligned-tail",
                minimum_capacity + 3 * logical_sector,
                true,
            ),
            ("one-sector-short", minimum_capacity - logical_sector, false),
        ] {
            let case = format!("{logical_sector}-{size}");
            let layout = workspace.inspect(
                "lab.sh",
                &[&case, &disk_bytes.to_string(), &logical_sector.to_string()],
                r#"test_case=$1 disk_bytes=$2 logical_sector=$3
DEVICE_PATH=(/absent/disk)

blockdev() {
  [[ $# == 2 && $2 == /absent/disk ]] || return 1
  case $1 in
    --getsize64) printf '%s\n' "$disk_bytes" ;;
    --getss) printf '%s\n' "$logical_sector" ;;
    *) return 1 ;;
  esac
}

if (
  compute_layout 0
  printf '%s' "$SFDISK_INPUT"
  printf 'sysfs=%s,%s\n' "${EXPECTED_START[2]}" "${EXPECTED_SECTORS[2]}"
) 2> "$test_case.diagnostic"; then
  :
else
  printf '%s\n' rejected
fi
"#,
            );
            if should_fit {
                let esp_start = sectors_per_mib;
                let esp_size = 1024 * sectors_per_mib;
                let root_start = esp_start + esp_size;
                let xfs_size = 300 * sectors_per_mib;
                let home_start = root_start + xfs_size;
                let last_lba = disk_bytes / logical_sector - (16_384 / logical_sector) - 2;
                assert!(
                    layout.contains(&format!("last-lba: {last_lba}\n")),
                    "{case}: {layout}"
                );
                for (name, start, count) in [
                    ("ESP", esp_start, esp_size),
                    ("ROOT", root_start, xfs_size),
                    ("HOME", home_start, xfs_size),
                ] {
                    let partition = format!("start={start}, size={count},");
                    assert!(
                        layout.lines().any(|line| line.starts_with(&partition)
                            && line.ends_with(&format!("name=\"{name}\""))),
                        "{case}: expected {partition} {name} in\n{layout}"
                    );
                }
                let sysfs_scale = logical_sector / 512;
                assert!(
                    layout.contains(&format!(
                        "sysfs={},{}\n",
                        home_start * sysfs_scale,
                        xfs_size * sysfs_scale
                    )),
                    "{case}: {layout}"
                );
            } else {
                assert_eq!(layout.trim(), "rejected", "{case}");
                let diagnostic =
                    fs::read_to_string(workspace.path().join(format!("{case}.diagnostic")))
                        .unwrap();
                assert!(diagnostic.contains("空间过小"), "{case}: {diagnostic}");
            }
        }
    }
}

#[test]
fn disk_script_custom_layout_still_requires_remaining_to_be_last() {
    let workspace = Workspace::new();
    workspace.disks(
        r#"disk :system, device: :runtime do
  gpt do
    partition :root, size: :remaining, label: "ROOT" do
      filesystem :xfs, mountpoint: "/"
    end
    partition :home, size: "512MiB", label: "HOME" do
      filesystem :xfs, mountpoint: "/home"
    end
  end
end
"#,
    );
    let error = stderr(workspace.generate("custom.sh", &[]));
    assert!(
        error.contains(":remaining") && error.contains("last"),
        "{error}"
    );
    assert!(!workspace.path().join("custom.sh").exists());
}

#[test]
fn generation_keeps_existing_output_and_quotes_fixed_paths() {
    let workspace = Workspace::new();
    let device = "/absent/drive's $(touch outside-dispatch)";
    workspace.disks(&format!(
        "disk :system, device: \"{device}\", preset: :gpt_xfs\n"
    ));
    stdout(workspace.generate("lab.sh", &[]));
    let original = fs::read(workspace.path().join("lab.sh")).unwrap();
    assert_eq!(
        workspace.columns("lab.sh", &["D_DEVICE"])["D_DEVICE"],
        [device]
    );
    workspace.generated_requirements("lab.sh");
    assert!(!workspace.path().join("outside-dispatch").exists());

    stderr(workspace.generate("lab.sh", &[]));
    assert_eq!(fs::read(workspace.path().join("lab.sh")).unwrap(), original);
}

#[test]
fn invalid_declarations_never_publish_an_artifact() {
    let workspace = Workspace::new();
    let cases = [
        "disk :system, device: :runtime, preset: :gpt_xfs, esp: false\n",
        "disk :system, device: :runtime, preset: :gpt_btrfs, esp: nil\n",
        "disk :system, device: :runtime, preset: :mbr_xfs, esp: true\n",
        "disk :system, device: :runtime, preset: :mbr_xfs, label: 'WRONG'\n",
        "disk :system, device: :runtime, preset: :gpt_btrfs, mountpoint: '/elsewhere'\n",
        "disk :system, device: 'sda', preset: :gpt_xfs\n",
        "disk :one, device: :runtime, preset: :gpt_xfs\n\
         disk :two, device: :runtime, preset: :mbr_xfs\n",
        "disk :system, device: :runtime, preset: :gpt_xfs do\n\
         gpt {}\nend\n",
        r#"disk :system, device: :runtime do
          gpt do
            partition :one, size: :remaining, label: "abcdefghijklmn" do
              filesystem :xfs, mountpoint: "/"
            end
          end
        end"#,
        r#"disk :system, device: :runtime do
          gpt do
            partition :one, size: "1GiB", label: "PART" do
              filesystem :ext4, mountpoint: "/duplicate"
            end
            partition :two, size: :remaining, label: "OTHER" do
              filesystem :ext4, mountpoint: "/duplicate"
            end
          end
        end"#,
        r#"disk :system, device: :runtime do
          gpt do
            partition :one, size: "1GiB", label: "DUP" do
              filesystem :ext4, mountpoint: "/data"
            end
            partition :two, size: :remaining, label: "DUP" do
              filesystem :ext4, mountpoint: "/backup"
            end
          end
        end"#,
        r#"disk :system, device: :runtime do
          mbr do
            partition :boot, type: :esp, size: :remaining, label: "ESP" do
              filesystem :vfat, mountpoint: "/efi"
            end
          end
        end"#,
        r#"disk :system, device: :runtime do
          gpt do
            partition :root, size: :remaining, label: "ROOT" do
              filesystem :ext4, mountpoint: "/escape/../data"
            end
          end
        end"#,
    ];
    for declaration in cases {
        workspace.disks(declaration);
        let error = stderr(workspace.generate("invalid.sh", &[]));
        assert!(error.contains("disks.rb"), "{declaration}\n{error}");
        assert!(
            !workspace.path().join("invalid.sh").exists(),
            "{declaration}"
        );
    }
}

#[test]
fn snapper_preset_keeps_root_and_home_sources_independent() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    let cases = [
        ("false", &[] as &[&str]),
        ("true", &["root"]),
        ("{ home: true }", &["home"]),
        (
            "{ root: { keep: { hourly: 3 } }, home: { timeline: false } }",
            &["home", "root"],
        ),
    ];
    for (index, (option, sources)) in cases.iter().enumerate() {
        workspace.disks(&format!("{GPT_BTRFS}, snapper: {option}\n"));
        let script = format!("case-{index}.sh");
        let extras = if sources.is_empty() { &[] } else { PACKAGES };
        stdout(workspace.generate(&script, extras));
        let actual = workspace.columns(
            &script,
            &[
                "P_FS",
                "M_PART",
                "M_PATH",
                "M_SUBVOL",
                "M_STORE",
                "S_NAME",
                "S_SOURCE",
                "S_STORE",
                "S_TIMELINE",
                "S_HOURLY",
            ],
        );
        assert_eq!(actual["P_FS"], ["vfat", "btrfs"]);
        assert_eq!(actual["M_PATH"].len(), 5 + sources.len());
        let mut names = actual["S_NAME"].clone();
        names.sort();
        assert_eq!(names, *sources);
        for (index, name) in actual["S_NAME"].iter().enumerate() {
            let source = actual["S_SOURCE"][index].parse::<usize>().unwrap();
            let store = actual["S_STORE"][index].parse::<usize>().unwrap();
            assert_eq!(actual["M_PART"][source], actual["M_PART"][store]);
            assert_eq!(actual["M_STORE"][source], "0");
            assert_eq!(actual["M_STORE"][store], "1");
            assert_eq!(actual["M_SUBVOL"][store], format!("@{name}_snapshots"));
            let (subvolume, mount, snapshots) = if name == "root" {
                ("@root", "/", "/.snapshots")
            } else {
                ("@home", "/home", "/home/.snapshots")
            };
            assert_eq!(actual["M_SUBVOL"][source], subvolume);
            assert_eq!(actual["M_PATH"][source], mount);
            assert_eq!(actual["M_PATH"][store], snapshots);
            assert!(
                source < store,
                "{name} mount must come before its snapshot mount"
            );
            if sources.len() == 2 {
                if name == "root" {
                    assert_eq!(actual["S_HOURLY"][index], "3");
                    assert_eq!(actual["S_TIMELINE"][index], "yes");
                } else {
                    assert_eq!(actual["S_TIMELINE"][index], "no");
                }
            }
        }
        let requirements = workspace.generated_requirements(&script);
        assert_eq!(
            requirements.contains("arch-chroot"),
            !sources.is_empty(),
            "{requirements}"
        );
    }
}

#[test]
fn hand_written_snapper_source_and_alias_use_one_storage_subvolume() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    workspace.disks(
        r#"disk :data, device: :runtime do
  gpt do
    partition :projects, size: :remaining, label: "PROJECTS" do
      filesystem :btrfs, mount_options: ["compress=zstd:3"] do
        subvolume "@projects", mountpoint: "/srv/projects",
          snapper: {
            name: :projects, snapshots_subvolume: "@history",
            snapshots_mountpoint: "/srv/projects/.snapshots",
            also_mount_at: "/history/projects"
          }
      end
    end
  end
end
"#,
    );
    stdout(workspace.generate("lab.sh", PACKAGES));
    let actual = workspace.columns(
        "lab.sh",
        &[
            "M_PATH", "M_SUBVOL", "M_STORE", "M_PART", "S_NAME", "S_SOURCE", "S_STORE",
        ],
    );
    assert_eq!(actual["S_NAME"], ["projects"]);
    let source = actual["S_SOURCE"][0].parse::<usize>().unwrap();
    let store = actual["S_STORE"][0].parse::<usize>().unwrap();
    assert_eq!(actual["M_PATH"][source], "/srv/projects");
    assert_eq!(actual["M_PATH"][store], "/srv/projects/.snapshots");
    let alias = actual["M_PATH"]
        .iter()
        .position(|path| path == "/history/projects")
        .unwrap();
    assert_eq!(actual["M_SUBVOL"][source], "@projects");
    assert_eq!(actual["M_SUBVOL"][store], "@history");
    assert_eq!(actual["M_SUBVOL"][alias], "@history");
    assert_eq!(actual["M_PART"][store], actual["M_PART"][alias]);
    assert_eq!(actual["M_PART"][source], actual["M_PART"][store]);
    assert_eq!(actual["M_STORE"][alias], "1");
}

#[test]
fn single_mount_btrfs_keeps_data_subvolume_when_snapper_is_disabled() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    for enabled in [true, false] {
        let option = if enabled {
            "{ name: :photos }"
        } else {
            "false"
        };
        workspace.disks(&format!(
            r#"disk :data, device: :runtime do
  mbr do
    partition :media, size: :remaining, label: "MEDIA" do
      filesystem :btrfs, mountpoint: "/data", snapper: {option}
    end
  end
end
"#
        ));
        let script = format!("lab-{enabled}.sh");
        stdout(workspace.generate(&script, if enabled { PACKAGES } else { &[] }));
        let actual = workspace.columns(&script, &["M_PATH", "M_SUBVOL", "M_STORE", "S_NAME"]);
        assert_eq!(actual["M_PATH"][0], "/data");
        assert_eq!(actual["M_SUBVOL"][0], "@media");
        assert_eq!(actual["M_STORE"][0], "0");
        assert_eq!(actual["S_NAME"].len(), usize::from(enabled));
        if enabled {
            assert_eq!(actual["M_SUBVOL"][1], "@photos_snapshots");
            assert_eq!(actual["M_PATH"][1], "/data/.snapshots");
        }
    }
}

#[test]
fn snapper_requires_package_manifest_and_rejects_invalid_sources() {
    let workspace = Workspace::new();
    workspace.disks(&format!("{GPT_BTRFS}, snapper: true\n"));
    let error = stderr(workspace.generate("missing.sh", &[]));
    assert!(error.contains("--arch-packages"), "{error}");
    assert!(!workspace.path().join("missing.sh").exists());

    workspace.put("arch-packages/manifest.json", "invalid manifest data\n");
    stderr(workspace.generate("bad.sh", PACKAGES));
    assert!(!workspace.path().join("bad.sh").exists());

    workspace.mock_package_manifest();
    let cases = [
        "disk :system, device: :runtime, preset: :gpt_xfs, snapper: true\n",
        "disk :system, device: :runtime, preset: :gpt_btrfs, snapper: {other: true}\n",
        "disk :system, device: :runtime, preset: :gpt_btrfs, snapper: {root: {timeline: false, keep: {daily: 3}}}\n",
        r#"disk :system, device: :runtime do
          gpt do
            partition :root, size: :remaining, label: "ROOT" do
              filesystem :xfs, mountpoint: "/", snapper: true
            end
          end
        end"#,
        r#"disk :system, device: :runtime do
          gpt do
            partition :root, size: :remaining, label: "ROOT" do
              filesystem :btrfs do
                subvolume "@root", mountpoint: "/",
                  snapper: { snapshots_mountpoint: "/elsewhere" }
              end
            end
          end
        end"#,
        r#"disk :system, device: :runtime do
          gpt do
            partition :root, size: :remaining, label: "ROOT" do
              filesystem :btrfs do
                subvolume "@root", mountpoint: "/", snapper: true
                subvolume "@conflict", mountpoint: "/.snapshots/read-only"
              end
            end
          end
        end"#,
    ];
    for declaration in cases {
        workspace.disks(declaration);
        let error = stderr(workspace.generate("bad.sh", PACKAGES));
        assert!(error.contains("disks.rb"), "{declaration}\n{error}");
        assert!(!workspace.path().join("bad.sh").exists(), "{declaration}");
    }
}

#[test]
fn installer_reinstall_advertises_selective_reinstall() {
    let workspace = Workspace::new();
    workspace.disks(GPT_BTRFS);
    stdout(workspace.generate("lab.sh", &[]));

    let usage = stdout(
        workspace
            .bash()
            .env("PATH", "")
            .args(["lab.sh", "--help"])
            .output()
            .unwrap(),
    );
    assert!(usage.contains("reinstall"), "{usage}");
}

#[test]
fn installer_reinstall_rejects_invalid_reinstall_requests_before_device_access() {
    let workspace = Workspace::new();
    workspace.disks(
        r#"disk :system, device: :runtime, preset: :gpt_xfs
disk :archive, device: :runtime do
  gpt do
    partition :data, size: :remaining do
      filesystem :ext4, mountpoint: "/archive"
    end
  end
end
"#,
    );
    stdout(workspace.generate("lab.sh", &[]));

    for (args, diagnostic) in [
        (vec![], "--state"),
        (vec!["--plan", "--resume"], "互斥"),
        (
            vec!["--plan", "--preserve-data", "--format-data", "archive"],
            "互斥",
        ),
        (vec!["--plan", "--format-data", "system"], "系统盘"),
        (
            vec![
                "--plan",
                "--format-data",
                "archive",
                "--format-data",
                "archive",
            ],
            "重复指定",
        ),
        (
            vec![
                "--plan",
                "--device",
                "archive=/absent/a",
                "--device",
                "archive=/absent/b",
            ],
            "重复指定",
        ),
        (
            vec!["--plan", "--rebuild", "archive/other"],
            "未知的重装对象",
        ),
        (
            vec![
                "--plan",
                "--keep",
                "system/root",
                "--rebuild",
                "system/root",
            ],
            "重复指定",
        ),
        (
            vec!["--plan", "--home-owner", "alice=123:mistyped"],
            "UID:GID",
        ),
        (
            vec![
                "--resume",
                "--state",
                "/absent/state",
                "--rebuild",
                "system",
            ],
            "沿用已记录的选择",
        ),
    ] {
        let error = stderr(
            workspace
                .bash()
                .env("PATH", "")
                .args(["lab.sh", "reinstall"])
                .args(&args)
                .output()
                .unwrap(),
        );
        assert!(error.contains(diagnostic), "{args:?}: {error}");
    }
}

#[test]
fn offline_script_rejects_invalid_requests_with_only_bash_available() {
    let workspace = Workspace::new();
    workspace.disks(
        "disk :system, device: '/absent/device', preset: :gpt_xfs\n\
         disk :data, device: :runtime do\n\
           gpt do\n\
             partition :data, size: :remaining do\n\
               filesystem :ext4, mountpoint: '/data'\n\
             end\n\
           end\n\
         end\n",
    );
    stdout(workspace.generate("lab.sh", &[]));
    // Only parse failures are exercised here. Every supplied device is absent.
    for (args, diagnostic) in [
        (vec!["unrecognized"], "未知子命令"),
        (vec!["list", "--bogus"], "list 不接受额外参数"),
        (vec!["provision"], "需要指定一个磁盘名称"),
        (vec!["provision", "system", "data"], "只接受一个磁盘名称"),
        (vec!["mount"], "需要指定 --root"),
        (vec!["unmount"], "需要指定 --root"),
        (
            vec!["plan", "--device", "system=/absent/ignored"],
            "固定设备路径",
        ),
        (
            vec!["plan", "--device", "unknown=/absent/ignored"],
            "未知磁盘",
        ),
        (
            vec![
                "plan",
                "--device",
                "data=/absent/one",
                "--device",
                "data=/absent/two",
            ],
            "重复指定",
        ),
        (vec!["setup", "--root", "/"], "非根目录"),
    ] {
        let error = stderr(
            workspace
                .bash()
                .env("PATH", "")
                .arg("lab.sh")
                .args(&args)
                .output()
                .unwrap(),
        );
        assert!(error.contains(diagnostic), "{args:?}: {error}");
    }
}

#[test]
fn generator_embeds_arch_payload_and_rejects_byte_changes() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};

    let workspace = Workspace::new();
    workspace.disks(&format!("{GPT_BTRFS}, snapper: true\n"));
    let filename = "snapper-1.2-1-x86_64.pkg.tar.zst";
    let archive_path = format!("arch-packages/{filename}");
    let signature_path = format!("{archive_path}.sig");
    // Fake payload bytes test transport integrity. No package tool runs.
    let archive = b"offline payload fixture";
    let signature = b"detached signature fixture";
    workspace.put(&archive_path, archive);
    workspace.put(&signature_path, signature);
    let mut manifest = json!({
        "version": 1,
        "architecture": "x86_64",
        "requirements": [
            {"name": "btrfs-progs", "version": "6.2-1", "dependencies": []}
        ],
        "packages": [{
            "name": "snapper",
            "version": "1.2-1",
            "architecture": "x86_64",
            "filename": filename,
            "size": archive.len(),
            "sha256": format!("{:x}", Sha256::digest(archive)),
            "signature_size": signature.len(),
            "signature_sha256": format!("{:x}", Sha256::digest(signature)),
            "dependencies": ["btrfs-progs"]
        }]
    });
    workspace.put("arch-packages/manifest.json", manifest.to_string());
    stdout(workspace.generate("with-payload.sh", PACKAGES));
    let script = fs::read_to_string(workspace.path().join("with-payload.sh")).unwrap();
    for encoded in [STANDARD.encode(archive), STANDARD.encode(signature)] {
        assert!(script.lines().any(|line| line == encoded));
    }
    for (path, original) in [
        (archive_path, archive.as_slice()),
        (signature_path, signature.as_slice()),
    ] {
        // Keep the byte count unchanged so length checks alone cannot pass.
        let mut changed = original.to_owned();
        changed[0] ^= 1;
        workspace.put(&path, changed);
        let error = stderr(workspace.generate("corrupt.sh", PACKAGES));
        assert!(error.contains("SHA-256"), "{error}");
        assert!(!workspace.path().join("corrupt.sh").exists());
        workspace.put(&path, original);
    }
    manifest["packages"][0]["dependencies"] = json!(["btrfs-progs", "unpacked-library"]);
    workspace.put("arch-packages/manifest.json", manifest.to_string());
    let error = stderr(workspace.generate("missing-from-payload.sh", PACKAGES));
    assert!(
        error.contains("Arch 软件包清单缺少依赖 unpacked-library"),
        "{error}"
    );
    assert!(!workspace.path().join("missing-from-payload.sh").exists());
}

#[test]
fn fstab_uses_one_uuid_for_subvolumes_and_escapes_system_paths() {
    let workspace = Workspace::new();
    workspace.disks(&format!(
        r#"{GPT_BTRFS}
disk :data, device: :runtime do
  gpt do
    partition :documents, size: "1GiB" do
      filesystem :ext4, mountpoint: "/srv/stored data"
    end
    partition :swap, size: :remaining do
      swap label: "SWAP"
    end
  end
end
"#
    ));
    stdout(workspace.generate("fstab.sh", &[]));
    let fstab = workspace.inspect(
        "fstab.sh",
        &[],
        "VERIFIED_UUID=(esp-uuid root-uuid data-uuid swap-uuid)\nemit_fstab\n",
    );
    let rows: Vec<_> = fstab
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .collect();
    assert_eq!(rows.len(), 7);
    assert_eq!(&rows[0][..3], ["UUID=root-uuid", "/", "btrfs"]);
    assert!(rows[0][3].split(',').any(|option| option == "subvol=@root"));
    assert!(rows.iter().any(|row| {
        row[..3] == ["UUID=root-uuid", "/home", "btrfs"]
            && row[3].split(',').any(|option| option == "subvol=@home")
    }));
    assert!(
        rows.iter()
            .any(|row| row[..3] == ["UUID=esp-uuid", "/boot", "vfat"])
    );
    assert!(
        rows.iter()
            .any(|row| row[..3] == ["UUID=data-uuid", r"/srv/stored\040data", "ext4"])
    );
    assert_eq!(
        rows.last().unwrap()[..3],
        ["UUID=swap-uuid", "none", "swap"]
    );
}

#[test]
fn snapper_config_plan_renders_independent_policy_and_merges_registration() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    workspace.disks(&format!(
        "{GPT_BTRFS}, snapper: {{ root: {{ keep: {{ weekly: 8 }} }}, home: {{ timeline: false }} }}\n"
    ));
    stdout(workspace.generate("lab.sh", PACKAGES));
    workspace.put(
        "previous-index",
        "# keep local settings\nSNAPPER_CONFIGS=\"existing home\" # maintained locally\nEXAMPLE=\"value\"\n",
    );
    let configs = workspace.inspect(
        "lab.sh",
        &[],
        r#"cat() { local line; while IFS= read -r line; do printf '%s\n' "$line"; done; }
for i in "${!S_NAME[@]}"; do
  printf 'config %s\n' "${S_NAME[i]}"
  snap_emit_config "$i"
done
snap_read_index previous-index merged-index
"#,
    );
    let mut policies = BTreeMap::new();
    for config in configs.split("config ").skip(1) {
        let (name, body) = config.split_once('\n').unwrap();
        policies.insert(name, body.lines().collect::<Vec<_>>());
    }
    assert!(policies["root"].contains(&r#"SUBVOLUME="/""#));
    assert!(policies["root"].contains(&r#"TIMELINE_CREATE="yes""#));
    assert!(policies["root"].contains(&r#"TIMELINE_LIMIT_WEEKLY="8""#));
    assert!(policies["home"].contains(&r#"SUBVOLUME="/home""#));
    assert!(policies["home"].contains(&r#"TIMELINE_CREATE="no""#));
    assert!(policies["home"].contains(&r#"TIMELINE_CLEANUP="no""#));
    let index = fs::read_to_string(workspace.path().join("merged-index")).unwrap();
    assert_eq!(
        index,
        "# keep local settings\nSNAPPER_CONFIGS=\"existing home root\" # maintained locally\nEXAMPLE=\"value\"\n"
    );
    workspace.inspect("lab.sh", &[], "snap_read_index merged-index second-index\n");
    assert_eq!(
        fs::read_to_string(workspace.path().join("second-index")).unwrap(),
        index
    );
}

#[test]
fn snapper_fstab_plan_preserves_equivalent_entries_and_detects_conflicts() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    workspace.disks(&format!("{GPT_BTRFS}, snapper: true\n"));
    stdout(workspace.generate("lab.sh", PACKAGES));
    workspace.put(
        "declared-fstab",
        "UUID=root-uuid / btrfs subvol=@root,compress=zstd:3 0 0\n\
         UUID=root-uuid /home btrfs subvol=@home,compress=zstd:3 0 0\n",
    );
    let external = "# existing fstab\n\
        UUID=root-uuid / btrfs rw,compress=zstd:3,subvol=/@root 0 0 # retained\n\
        tmpfs /scratch tmpfs mode=0755 0 0\n\
        LABEL=UNRELATED_SWAP none swap sw 0 0\n";
    workspace.put("existing-fstab", external);
    workspace.put(
        "conflicting-fstab",
        "UUID=other-drive / btrfs subvol=@root,compress=zstd:3 0 0\n",
    );

    for (fixture, path) in [("trailing-slash", "/home/"), ("double-slash", "//home")] {
        workspace.put(
            fixture,
            format!("UUID=other-drive {path} btrfs subvol=@home,compress=zstd:3 0 0\n"),
        );
    }

    let generated_swap = "UUID=f4172535-0d21-4f4e-947c-5219b93e3d2e none swap sw 0 0\n";
    let existing_swap = "LABEL=TEST_SWAP none swap defaults 0 0\n";
    workspace.put("declared-swap", generated_swap);
    workspace.put("label-swap", existing_swap);
    workspace.put("ambiguous-swap", "LABEL=AMBIGUOUS none swap defaults 0 0\n");

    let awk = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("awk"))
        .find(|path| path.is_file())
        .expect("awk is required by the Snapper fstab merger");
    workspace.inspect(
        "lab.sh",
        &[awk.to_str().unwrap()],
        r#"AWK=$1
awk() { "$AWK" "$@"; }
begin='# BEGIN dotm disk lab'
end='# END dotm disk lab'
if snap_merge_fstab declared-fstab existing-fstab "$begin" "$end" 0 > preview 2> missing; then
  exit 91
fi
snap_merge_fstab declared-fstab existing-fstab "$begin" "$end" 1 > merged-fstab
snap_merge_fstab declared-fstab merged-fstab "$begin" "$end" 1 > repeated-fstab
for fixture in conflicting-fstab trailing-slash double-slash; do
  if snap_merge_fstab declared-fstab "$fixture" "$begin" "$end" 1 > preview 2> "$fixture.error"; then
    exit 92
  fi
done
blkid() {
  [[ $# == 6 && $1 == -c && $2 == /dev/null && $3 == -t && $5 == -o && $6 == device ]] ||
    return 1
  case $4 in
    LABEL=TEST_SWAP) printf '%s\n' /dev/mock ;;
    LABEL=AMBIGUOUS) printf '%s\n' /dev/mock /dev/second ;;
    *) return 1 ;;
  esac
}
snap_swap_device_uuid() {
  [[ $1 == /dev/mock ]] || return 1
  printf '%s\n' UUID=f4172535-0d21-4f4e-947c-5219b93e3d2e
}
snap_merge_fstab declared-swap label-swap "$begin" "$end" 1 > swap-plan
if snap_merge_fstab declared-swap ambiguous-swap "$begin" "$end" 1 > ambiguous-plan 2> swap.error; then
  exit 93
fi
"#,
    );
    let contents = |path: &str| fs::read_to_string(workspace.path().join(path)).unwrap();
    assert!(contents("missing").contains("缺少条目 /home"));
    assert!(contents("conflicting-fstab.error").contains("/ 的条目与声明冲突"));
    for fixture in ["trailing-slash", "double-slash"] {
        let error = contents(&format!("{fixture}.error"));
        assert!(
            error.contains("/home 的条目与声明冲突") || error.contains("非绝对路径挂载点"),
            "{fixture}: {error}"
        );
    }
    let updated = contents("merged-fstab");
    assert!(updated.starts_with(external));
    assert_eq!(updated.matches("UUID=root-uuid / ").count(), 1);
    assert!(updated.contains("UUID=root-uuid /home "));
    assert_eq!(contents("existing-fstab"), external);
    assert_eq!(contents("repeated-fstab"), updated);
    assert_eq!(contents("label-swap"), existing_swap);
    assert_eq!(contents("swap-plan"), existing_swap);
    assert!(contents("ambiguous-plan").is_empty());
    let error = contents("swap.error");
    assert!(
        error.contains("无法识别既有交换区来源 LABEL=AMBIGUOUS"),
        "{error}"
    );
}

#[test]
fn arch_manifest_must_cover_direct_and_transitive_dependencies() {
    let workspace = Workspace::new();
    workspace.disks(&format!("{GPT_BTRFS}, snapper: true\n"));
    let mut requirements = vec![
        json!({"name": "snapper", "version": "1.2-1", "dependencies": ["libexample.so=1-64"]}),
        json!({"name": "btrfs-progs", "version": "6.2-1", "dependencies": []}),
    ];
    let write_manifest = |workspace: &Workspace, requirements: &[serde_json::Value]| {
        workspace.put(
            "arch-packages/manifest.json",
            json!({
                "version": 1, "architecture": "x86_64",
                "requirements": requirements, "packages": []
            })
            .to_string(),
        );
    };
    write_manifest(&workspace, &requirements);
    let error = stderr(workspace.generate("missing.sh", PACKAGES));
    assert!(
        error.contains("Arch 软件包清单缺少依赖 libexample.so"),
        "{error}"
    );
    assert!(!workspace.path().join("missing.sh").exists());

    requirements.push(json!({
        "name": "example-library", "version": "1-1",
        "dependencies": ["transitive-runtime"], "provides": ["libexample.so=1-64"]
    }));
    write_manifest(&workspace, &requirements);
    let error = stderr(workspace.generate("missing.sh", PACKAGES));
    assert!(
        error.contains("Arch 软件包清单缺少依赖 transitive-runtime"),
        "{error}"
    );
    assert!(!workspace.path().join("missing.sh").exists());

    requirements.push(json!({
        "name": "transitive-runtime", "version": "1-1", "dependencies": []
    }));
    write_manifest(&workspace, &requirements);
    stdout(workspace.generate("complete.sh", PACKAGES));
}

#[test]
fn snapper_payload_preflight_stops_when_a_required_tool_is_missing() {
    let workspace = Workspace::new();
    workspace.mock_package_manifest();
    workspace.disks(&format!("{GPT_BTRFS}, snapper: true\n"));
    stdout(workspace.generate("lab.sh", PACKAGES));
    workspace.inspect(
        "lab.sh",
        &[],
        r#"base64() { printf '%s\n' 'called base64' > unexpected-execution; }
mktemp() { printf '%s\n' 'called mktemp' > unexpected-execution; }
set +e
snapper_preflight 2> diagnostic
status=$?
[[ $status == 1 && ! -e unexpected-execution ]]
"#,
    );
    let error = fs::read_to_string(workspace.path().join("diagnostic")).unwrap();
    assert!(
        error.contains("Snapper 配置在 LiveCD 环境中需要工具 arch-chroot"),
        "{error}"
    );
}

#[test]
fn disk_generation_accepts_unicode_labels_in_the_c_locale() {
    let workspace = Workspace::new();
    workspace.disks(
        r#"disk :data, device: :runtime do
  gpt do
    partition :data, size: :remaining, label: "项目数据" do
      filesystem :btrfs, mountpoint: "/data"
    end
  end
end
"#,
    );
    stdout(
        workspace
            .dotm(&["disk", "script", "--host", "lab", "--output", "lab.sh"])
            .env("LC_ALL", "C")
            .output()
            .unwrap(),
    );
    let actual = workspace.columns("lab.sh", &["P_LABEL", "P_FSLABEL"]);
    assert_eq!(actual["P_LABEL"], ["项目数据"]);
    assert_eq!(actual["P_FSLABEL"], ["项目数据"]);
}

#[test]
fn provisioning_signature_recheck_blocks_writes_when_probe_fails() {
    let workspace = Workspace::new();
    workspace.disks("disk :system, device: :runtime, preset: :mbr_xfs\n");
    stdout(workspace.generate("lab.sh", &[]));

    let signature = "disk: 0x1fe dos";
    for (case, expected, observed, probe_status, rejection) in [
        ("matches", signature, signature, "0", None),
        (
            "same-text-failed",
            signature,
            signature,
            "1",
            Some("预览后无法复核磁盘签名"),
        ),
        ("empty-failed", "", "", "1", Some("预览后无法复核磁盘签名")),
        (
            "changed",
            signature,
            "disk: 0x200 gpt",
            "0",
            Some("预览后磁盘签名发生变化"),
        ),
    ] {
        let result = workspace.inspect(
            "lab.sh",
            &[case, expected, observed, probe_status],
            r#"test_case=$1 expected_signatures=$2 observed_signatures=$3 probe_status=$4

signature_state() {
  printf '%s' "$observed_signatures"
  return "$probe_status"
}

wipefs() { printf '%s\n' 'simulated write' > "$test_case.write"; }

if (
  verify_confirmation_signatures 0 "$expected_signatures"
  wipefs --all -- /absent/disk
) 2> "$test_case.diagnostic"; then
  printf '%s\n' allowed
else
  printf '%s\n' rejected
fi
"#,
        );
        let wrote = workspace.path().join(format!("{case}.write")).exists();
        if let Some(expected_diagnostic) = rejection {
            assert_eq!(result.trim(), "rejected", "{case}");
            assert!(!wrote, "{case}: the write tool was reached");
            let diagnostic =
                fs::read_to_string(workspace.path().join(format!("{case}.diagnostic"))).unwrap();
            assert!(
                diagnostic.contains(expected_diagnostic),
                "{case}: {diagnostic}"
            );
        } else {
            assert_eq!(result.trim(), "allowed", "{case}");
            assert!(wrote, "{case}: the write tool was never reached");
        }
    }
}

#[test]
fn reinstall_blank_disk_detection_handles_empty_tables_and_rejects_data() {
    let workspace = Workspace::new();
    workspace.disks(&format!("{GPT_BTRFS}\n"));
    stdout(workspace.generate("lab.sh", &[]));

    let dos_empty =
        "label: dos\nlabel-id: 0x00000000\ndevice: /dev/mock\nunit: sectors\nsector-size: 512\n";
    let gpt_empty = "label: gpt\nlabel-id: 11111111-2222-3333-4444-555555555555\ndevice: /dev/mock\nunit: sectors\nfirst-lba: 2048\nlast-lba: 20446\nsector-size: 512\n";
    let pmbr_dump = "label: dos\nlabel-id: 0x00000000\ndevice: /dev/mock\nunit: sectors\nsector-size: 512\n\n/dev/mock1 : start= 1, size= 20479, type=ee\n";
    let hybrid_dump = "label: dos\nlabel-id: 0x00000000\ndevice: /dev/mock\nunit: sectors\nsector-size: 512\n\n/dev/mock1 : start= 1, size= 20479, type=ee\n/dev/mock2 : start= 20480, size= 4096, type=83\n";
    let dos_part = "label: dos\nlabel-id: 0x12345678\ndevice: /dev/mock\nunit: sectors\nsector-size: 512\n\n/dev/mock1 : start= 2048, size= 4096, type=83\n";
    let gpt_part = "label: gpt\nlabel-id: 11111111-2222-3333-4444-555555555555\ndevice: /dev/mock\nunit: sectors\n\n/dev/mock1 : start= 2048, size= 4096, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4\n";

    let cases = [
        ("zeroed", "", "", "", "", "1"),
        (
            "empty-dos",
            "0x1fe dos",
            "partition-table dos",
            dos_empty,
            "",
            "1",
        ),
        (
            "empty-gpt",
            "0x200 gpt\n0x9ffe00 gpt\n0x1fe PMBR",
            "partition-table gpt\npartition-table gpt\npartition-table PMBR",
            gpt_empty,
            "",
            "1",
        ),
        (
            "pmbr-only",
            "0x1fe PMBR",
            "partition-table PMBR",
            pmbr_dump,
            "",
            "1",
        ),
        (
            "hybrid-pmbr",
            "0x1fe PMBR",
            "partition-table PMBR",
            hybrid_dump,
            "",
            "0",
        ),
        (
            "dos-with-part",
            "0x1fe dos",
            "partition-table dos",
            dos_part,
            "",
            "0",
        ),
        (
            "gpt-with-part",
            "0x200 gpt",
            "partition-table gpt",
            gpt_part,
            "",
            "0",
        ),
        (
            "kernel-part-present",
            "0x1fe dos",
            "partition-table dos",
            dos_empty,
            "/dev/mock1",
            "0",
        ),
        (
            "backup-gpt-unreadable",
            "0x9ffe00 gpt",
            "partition-table gpt",
            "",
            "",
            "0",
        ),
        (
            "ext4-superfloppy",
            "0x438 ext4",
            "filesystem ext4",
            "",
            "",
            "0",
        ),
        (
            "vfat-and-dos",
            "0x1fe dos\n0x36 vfat",
            "partition-table dos\nfilesystem vfat",
            dos_empty,
            "",
            "0",
        ),
        (
            "luks-and-dos",
            "0x1fe dos\n0x0 crypto_LUKS",
            "partition-table dos\ncrypto crypto_LUKS",
            dos_empty,
            "",
            "0",
        ),
        (
            "missing-label-header",
            "0x1fe dos",
            "partition-table dos",
            "unit: sectors\n",
            "",
            "0",
        ),
        ("dump-without-usage", "0x1fe dos", "", dos_empty, "", "0"),
    ];

    for (name, sigs, usages, dump, part, expected) in cases {
        let out = workspace.inspect(
            "lab.sh",
            &[sigs, usages, dump, part],
            r#"
sigs=$1 usages=$2 dump=$3 part=$4
DEVICE_PATH=(/dev/mock)
REINSTALL_BLANK=()
PART_PATH=()
if [[ -n $part ]]; then PART_PATH[1]=$part; fi
DISK_PARTITIONS=$dump
signature_types() { printf '%s' "$sigs"; }
wipefs() {
  [[ $* == *USAGE,TYPE* ]] || return 2
  printf '%s' "$usages"
}
reinstall_disk_blank 0
printf '%s\n' "${REINSTALL_BLANK[0]}"
"#,
        );
        assert_eq!(out.trim(), expected, "case {name}");
    }

    // Also verify a wipefs failure fails closed (non-zero return).
    let fail = workspace.inspect(
        "lab.sh",
        &[],
        r#"
DEVICE_PATH=(/dev/mock)
REINSTALL_BLANK=()
PART_PATH=()
DISK_PARTITIONS=$'label: dos\n'
signature_types() { printf '%s\n' '0x1fe dos'; }
wipefs() { return 1; }
set +e
reinstall_disk_blank 0
printf '%s %s\n' "$?" "${REINSTALL_BLANK[0]}"
"#,
    );
    assert_eq!(fail.trim(), "1 0");
}

#[test]
fn verify_table_reports_detected_vs_expected_and_reinstall_hint() {
    let workspace = Workspace::new();
    workspace.disks(&format!("{GPT_BTRFS}\n"));
    stdout(workspace.generate("lab.sh", &[]));

    for (case, blkid_rc, blkid_out, hint, expected_parts) in [
        (
            "wrong-table",
            "0",
            "dos",
            "如需清空并重建整盘，请加上 --rebuild system 重新执行。",
            vec![
                "/dev/mock 的分区表类型不符（检测到 'dos'，预期 'gpt'）",
                "提示: 如需清空并重建整盘，请加上 --rebuild system 重新执行。",
            ],
        ),
        (
            "missing-table",
            "2",
            "",
            "如需清空并重建此数据盘，请加上 --format-data data 重新执行。",
            vec![
                "/dev/mock 上无分区表（预期 'gpt'）",
                "提示: 如需清空并重建此数据盘，请加上 --format-data data 重新执行。",
            ],
        ),
        (
            "probe-error",
            "1",
            "",
            "",
            vec!["无法读取 /dev/mock 的分区表类型"],
        ),
    ] {
        workspace.inspect(
            "lab.sh",
            &[case, blkid_rc, blkid_out, hint],
            r#"
case_name=$1 rc=$2 out=$3 hint=$4
DEVICE_PATH=(/dev/mock)
TABLE_LABEL=gpt
DISK_ERROR_HINT=$hint
blkid() { printf '%s' "$out"; return "$rc"; }
set +e
(verify_table 0) 2> "$case_name.err"
[[ $? == 1 ]]
"#,
        );
        let err = fs::read_to_string(workspace.path().join(format!("{case}.err"))).unwrap();
        for part in expected_parts {
            assert!(err.contains(part), "{case}: missing {part:?} in {err}");
        }
        assert!(
            !err.contains('\x1b'),
            "{case}: unexpected ANSI in pipe: {err}"
        );
    }
}

#[test]
fn disk_interactive_confirmations_use_chinese_yes_no_prompts() {
    let workspace = Workspace::new();
    workspace.disks(&format!(
        "{GPT_BTRFS}\n\
         disk :archive, device: :runtime do\n\
           gpt do\n\
             partition :data, size: :remaining do\n\
               filesystem :ext4, mountpoint: '/archive'\n\
             end\n\
           end\n\
         end\n"
    ));
    stdout(workspace.generate("lab.sh", &[]));
    let source = fs::read_to_string(workspace.path().join("lab.sh")).unwrap();
    let library = source
        .trim_end()
        .strip_suffix("disk_main \"$@\"")
        .expect("the script should end with dispatch");
    workspace.put("lab-lib.sh", library);
    workspace.put("mock-system", "");
    workspace.put("mock-archive", "");

    let find = |name: &str| -> PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join(name))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("{name} is required for PTY confirmation tests"))
    };
    let python = find("python3");
    let bash = find("bash");

    let run_pty = |snippet: &str, reply: &str| -> (bool, String) {
        let output = Command::new(&python)
            .current_dir(workspace.path())
            .args([
                "-c",
                r#"
import errno, os, pty, select, sys

bash, snippet, reply = sys.argv[1:4]
pid, fd = pty.fork()
if pid == 0:
    os.execv(bash, [bash, "-c", "source ./lab-lib.sh\n" + snippet, "disk-confirm-test"])

chunks = bytearray()
answered = False
while True:
    if not select.select([fd], [], [], 10)[0]:
        os.kill(pid, 9)
        sys.stdout.buffer.write(bytes(chunks))
        raise SystemExit("timeout waiting for disk prompt")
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
            .arg(&bash)
            .arg(snippet)
            .arg(reply)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    };

    let provision = r#"
DEVICE_PATH=("$PWD/mock-system" "$PWD/mock-archive")
preview_disk() { DISK_IDENTITY=id; DISK_PARTITIONS=parts; DISK_SIGNATURES=sigs; }
flock() { printf 'PROVISION_WRITE_REACHED\n'; PROVISION_STEP=''; exit 0; }
provision_disk 0
"#;
    for (reply, accepted) in [
        ("y", true),
        ("yes", true),
        ("", false),
        ("n", false),
        ("ERASE lab/system /dev/mock", false),
    ] {
        let (ok, text) = run_pty(provision, reply);
        assert!(
            text.contains("上的全部数据与快照？[y/N] ") && text.contains("确认清空 lab/system（"),
            "provision reply={reply:?}: {text}"
        );
        assert!(!text.contains("Type exactly:"), "{text}");
        assert_eq!(ok, accepted, "provision reply={reply:?}: {text}");
        assert_eq!(
            text.contains("PROVISION_WRITE_REACHED"),
            accepted,
            "provision reply={reply:?}: {text}"
        );
        if !accepted {
            assert!(text.contains("已取消初始化"), "{text}");
        }
    }

    let reinstall = r#"
DEVICE_PATH=("$PWD/mock-system" "$PWD/mock-archive")
REINSTALL_PREVIEW=0
REINSTALL_RESUME=0
REINSTALL_POSITION=0
REINSTALL_STEPS=('disk 0')
flock() { printf 'REINSTALL_WRITE_REACHED\n'; exit 0; }
reinstall_confirm
"#;
    for (reply, accepted) in [("Y", true), ("yes", true), ("", false), ("n", false)] {
        let (ok, text) = run_pty(reinstall, reply);
        assert!(
            text.contains("确认擦除 lab/system（") && text.contains("上选定的数据？[y/N] "),
            "reinstall reply={reply:?}: {text}"
        );
        assert!(!text.contains("Type exactly:"), "{text}");
        assert_eq!(ok, accepted, "reinstall reply={reply:?}: {text}");
        assert_eq!(
            text.contains("REINSTALL_WRITE_REACHED"),
            accepted,
            "reinstall reply={reply:?}: {text}"
        );
        if !accepted {
            assert!(text.contains("已取消重装"), "{text}");
        }
    }

    let data_choice = r#"
DEVICE_PATH=(/dev/mock /dev/mock-data)
REINSTALL_PREVIEW=0
REINSTALL_PRESERVE=0
REINSTALL_SYSTEM_DISK=0
REINSTALL_FORMAT_DATA=()
REINSTALL_BLANK=(0 1)
reinstall_data_choices
printf 'DATA_CHOICE=%s\n' "${REINSTALL_FORMAT_DATA[1]:-no}"
"#;
    for (reply, expected) in [
        ("y", "DATA_CHOICE=yes"),
        ("", "DATA_CHOICE=no"),
        ("n", "DATA_CHOICE=no"),
    ] {
        let (ok, text) = run_pty(data_choice, reply);
        assert!(ok, "data choice reply={reply:?}: {text}");
        assert!(
            text.contains("是否允许擦除数据盘 archive（/dev/mock-data，空白盘）？[y/N] "),
            "data choice reply={reply:?}: {text}"
        );
        assert!(
            text.contains(expected),
            "data choice reply={reply:?}: {text}"
        );
    }
}

#[test]
fn rejects_invalid_disk_directory_declarations_in_both_build_entry_points() {
    let workspace = Workspace::new();
    for filesystem in [
        "filesystem(:ext4, mountpoint: '/data') { directory '../escape' }",
        "filesystem(:ext4, mountpoint: '/data') { directory '/absolute' }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'a//b' }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'a/./b' }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'twice'; directory 'twice' }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'bad-mode', mode: 0o10000 }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'bad-owner', owner: -1 }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'bad-group', group: '' }",
        "filesystem(:ext4, mountpoint: '/data') { directory 'tree', source: 'contents' }",
        "filesystem(:ext4, mountpoint: '/data', mount_options: ['ro']) { directory 'read-only' }",
        "filesystem(:vfat, mountpoint: '/data') { directory 'fat' }",
        "filesystem(:ext4) { directory 'no-mount' }",
        "filesystem(:btrfs) { subvolume '@a', mountpoint: '/data' do; directory 'other/hidden'; end; subvolume '@b', mountpoint: '/data/other' }",
        "filesystem(:btrfs) { subvolume '@a', mountpoint: '/data', snapper: {name: :archive} do; directory '.snapshots/subdir'; end }",
    ] {
        workspace.disks(&format!(
            "disk :lab, device: :runtime do\n  gpt do\n    partition :data, size: :remaining do\n      {filesystem}\n    end\n  end\nend\n"
        ));
        for output in [
            workspace
                .dotm(&["build", "--host", "lab"])
                .output()
                .unwrap(),
            workspace.generate("directory-layout.sh", &[]),
        ] {
            assert_eq!(output.status.code(), Some(2), "{filesystem}: {output:?}");
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                error.contains("hosts/lab/disks.rb:4"),
                "{filesystem}: {output:?}"
            );
            if filesystem.contains("other/hidden") || filesystem.contains(".snapshots/subdir") {
                assert!(error.contains("crosses mount"), "{filesystem}: {error}");
            }
        }
        assert!(!workspace.path().join("directory-layout.sh").exists());
    }
}

#[test]
fn versioned_snapshot_layout_uses_the_host_marker_without_executing_the_host() {
    let site = Workspace::new();
    site.mock_package_manifest();
    let statement = format!("{GPT_BTRFS}, snapshots: {{ root: true, home: false }}");
    let header = "# Host comment\ndsl 2, platform: :arch\nraise 'unrelated host execution'\n";
    site.put(
        "hosts/lab/host.rb",
        format!("{header}disks do\n{statement}\nend\n"),
    );
    stdout(site.generate("inline.sh", PACKAGES));
    site.put("hosts/lab/host.rb", header);
    site.put("hosts/lab/disks.rb", &statement);
    stdout(site.generate("separate.sh", PACKAGES));
    for script in ["inline.sh", "separate.sh"] {
        let columns = site.columns(script, &["S_NAME", "M_SUBVOL"]);
        assert_eq!(columns["S_NAME"], ["root"]);
        assert!(columns["M_SUBVOL"].iter().any(|s| s == "@root_snapshots"));
    }
    site.put(
        "hosts/lab/disks.rb",
        statement.replace("snapshots:", "snapper:"),
    );
    assert!(stderr(site.generate("obsolete.sh", PACKAGES)).contains("snapshots:"));
    site.put("hosts/lab/host.rb", "dsl 2 if true");
    assert!(stderr(site.generate("conditional.sh", PACKAGES)).contains("dsl 2"));
}
