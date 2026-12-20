use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;

use dotm::bundle::{self, BlobData, BlobFragment, VerifiedBundle};
use nix::sys::statfs::{TMPFS_MAGIC, statfs};
use serde_json::{Value, json};
use tempfile::{Builder, TempDir};

use super::BuildImageArgs;
use super::generate::{
    DEFAULT_ARCH_MIRROR, DSL, MODULES, bash, boot_query, check_inputs, check_resource_conflicts,
    checked, create_staged_file, default_esp_masks, file_sha256, lock_publication, native_arch,
    normalize_arch_mirror, prepare_resources, recheck_evaluators, replaceable_output,
    report_bundle_error, requirements, secret_blobs, set_boot_options, write_json,
};
use crate::disk_cli::{self, DiskError, ScriptSources};

const BUILD_IMAGE_PY: &str = "src/install_cli/build_image.py";
const EXTRA_OWNED: &[(&str, &str)] = &[
    ("/etc/repart.d/", "systemd-repart image configuration"),
    (
        "/etc/systemd/system/systemd-repart.service.d/",
        "systemd-repart image ordering drop-in",
    ),
];

pub(super) fn run(options: BuildImageArgs) -> io::Result<u8> {
    let (workspace, _) = match crate::prepare_build(false) {
        Ok(result) => result,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let workspace = fs::canonicalize(workspace)?;
    let reader = bundle::lock_workspace_reader(&workspace)?;
    let BuildImageArgs {
        host,
        output,
        mirror,
        no_identities,
        identity,
    } = options;
    let host = host.as_str();
    if !super::valid_host_name(host) {
        crate::output::eprint_error(
            crate::output::Color::Auto,
            format!("安装主机名 {host:?} 无效"),
        );
        return Ok(2);
    }
    let cli_mirror = match mirror {
        Some(value) => match normalize_arch_mirror(&value) {
            Ok(normalized) => Some(normalized),
            Err(message) => {
                crate::output::eprint_error(crate::output::Color::Auto, message);
                return Ok(2);
            }
        },
        None => None,
    };
    let default_output = format!("install-{host}.raw");
    let output = output
        .as_deref()
        .unwrap_or_else(|| Path::new(&default_output));
    replaceable_output(output)?;
    if let Err(error) = native_arch() {
        let message = error.to_string().replace(
            "--offline requires a native Arch Linux x86_64 management machine",
            "build-image 需要在原生 Arch Linux x86_64 管理机上运行",
        );
        crate::output::eprint_error(crate::output::Color::Auto, message);
        return Ok(1);
    }
    if !nix::unistd::geteuid().is_root() {
        crate::output::eprint_error(
            crate::output::Color::Auto,
            "build-image 需要 root 权限（请使用 sudo 运行）",
        );
        return Ok(1);
    }
    let parent = fs::canonicalize(
        output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?;

    let mut scripts = ScriptSources::default();
    let mut evaluated = match disk_cli::evaluate_layout(&workspace, host, Some(DSL), &mut scripts) {
        Ok(evaluated) => evaluated,
        Err(DiskError::Configuration { message, exit_code }) => {
            crate::output::eprint_error(crate::output::Color::Auto, message);
            return Ok(exit_code);
        }
        Err(DiskError::Io(error)) => return Err(error),
    };
    let built = match bundle::encode_installation(&workspace, host) {
        Ok(built) => built,
        Err(error) => return report_bundle_error(error),
    };
    io::stderr().lock().write_all(&built.logs)?;
    check_inputs(&workspace, &built, &evaluated)?;
    default_esp_masks(&mut evaluated.layout);
    let layout = &evaluated.layout;
    let mut install = evaluated
        .install
        .clone()
        .expect("install evaluator options");
    if let Err(message) = set_boot_options(&mut install, &built.verified) {
        crate::output::eprint_error(crate::output::Color::Auto, message);
        return Ok(2);
    }
    let host_mirror = match install["arch_mirror"].as_str() {
        Some(value) => Some(normalize_arch_mirror(value).map_err(io::Error::other)?),
        None => None,
    };
    let arch_mirror = cli_mirror
        .as_deref()
        .or(host_mirror.as_deref())
        .unwrap_or(DEFAULT_ARCH_MIRROR)
        .to_owned();
    let bundle_sha = built.verified.sha256();
    install["schema"] = json!(1);
    install["host"] = json!(host);
    install["arch_mirror"] = json!(&arch_mirror);
    install["bundle_sha256"] = json!(bundle_sha);
    install["age_recipient"] = json!(built.verified.manifest.age_recipient);
    if identity.is_some() && built.verified.manifest.age_recipient.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--identity requires a workspace public key",
        ));
    }
    let secrets = secret_blobs(&built.verified);
    install["secret_blobs"] = json!(secrets);

    let staged = Builder::new()
        .prefix(".dotm-image-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)?;
    let secret_stage = create_sensitive_tempdir()?;
    let description = secret_stage.path().join("description");
    DirBuilder::new().mode(0o700).create(&description)?;
    for (name, path) in MODULES {
        let source = scripts.read(path)?;
        create_staged_file(&description.join(name))?.write_all(source.as_bytes())?;
    }
    create_staged_file(&description.join("build_image.py"))?
        .write_all(scripts.read(BUILD_IMAGE_PY)?.as_bytes())?;

    let mut layout_json = serde_json::to_value(layout)?;
    layout_json["schema"] = json!(1);
    let layout_path = description.join("layout.json");
    write_json(&layout_path, &layout_json)?;
    checked(
        std::process::Command::new("python3")
            .arg("-I")
            .arg(description.join("mounts.py"))
            .arg("layout")
            .arg(&layout_path)
            .status()?,
        "validate installation mount layout",
    )?;
    write_json(&description.join("install.json"), &install)?;
    create_staged_file(&description.join("bundle.tar.zst"))?.write_all(&built.bytes)?;

    let plan_output = std::process::Command::new("python3")
        .arg("-I")
        .arg(description.join("build_image.py"))
        .arg("plan")
        .arg(&description)
        .stderr(Stdio::inherit())
        .output()?;
    checked(plan_output.status, "validate raw disk image layout")?;

    let boot_packages = boot_query(&description, "boot_packages")?;
    let protected_paths = boot_query(&description, "boot_paths")?;
    check_resource_conflicts(
        &built.verified,
        layout,
        &protected_paths,
        evaluated.layout_source.as_deref().unwrap(),
        EXTRA_OWNED,
    )?;

    let embedded_key = if let Some(recipient) = &built.verified.manifest.age_recipient {
        if no_identities {
            if !secrets.is_empty() {
                crate::output::eprint_error(
                    crate::output::Color::Auto,
                    "当前主机配置引用了敏感密文，构建镜像需要工作区私钥以完成配置应用；请移除 --no-identities",
                );
                return Ok(1);
            }
            false
        } else {
            let raw = dotm::secrets::management::read_for_image(
                &workspace,
                recipient,
                identity.as_deref(),
            )
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("无法读取工作区私钥: {error}；如无敏感项可加上 --no-identities"),
                )
            })?;
            create_staged_file(&description.join("identity.txt"))?.write_all(&raw)?;
            decrypt_secret_blobs(&description, &built.verified, &raw)?;
            true
        }
    } else {
        false
    };

    if embedded_key {
        crate::output::eprint_warning(
            crate::output::Color::Auto,
            "提示：生成的裸盘镜像将包含明文工作区 age 私钥（/etc/dotm/age/keys.txt，root:root 0600），镜像文件权限将设为 0600，请妥善保管",
        );
    }

    let channel = install["dotm_channel"].as_str().expect("install channel");
    let (requirements, _sources) = requirements(
        &built.verified,
        layout,
        boot_packages,
        channel,
        &arch_mirror,
    )?;
    write_json(&description.join("requirements.json"), &requirements)?;

    let (resources_dir, _manifest_sha, _manifest, _selected) = prepare_resources(
        &description,
        staged.path(),
        channel,
        cli_mirror.as_deref(),
        host_mirror.as_deref(),
        &requirements,
    )?;

    let image_staged = staged.path().join("image.raw");
    let build_output = bash()
        .args([
            "-c",
            "unshare --mount --propagation private -- python3 -I \"$1/build_image.py\" build \"$1\" \"$2\" \"$3\"",
            "dotm-image-build",
        ])
        .arg(&description)
        .arg(&resources_dir)
        .arg(&image_staged)
        .stderr(Stdio::inherit())
        .output()?;
    checked(build_output.status, "build raw disk image")?;
    let summary: Value = serde_json::from_slice(&build_output.stdout).map_err(io::Error::other)?;
    fs::set_permissions(&image_staged, fs::Permissions::from_mode(0o600))?;
    let image_sha = file_sha256(&image_staged)?;

    {
        let (directory, _reader) = lock_publication(&workspace, reader, &parent)?;
        check_inputs(&workspace, &built, &evaluated)?;
        recheck_evaluators(&workspace, host, &built, &evaluated, &mut scripts)?;
        scripts.check_current()?;
        fs::File::open(&image_staged)?.sync_all()?;
        publish_image(&staged, &image_staged, output)?;
        directory.sync_all()?;
    }

    let ui = crate::output::Output::new(crate::output::Color::Auto, false);
    let mut stdout = io::stdout().lock();
    let ok = ui.paint(crate::output::Tone::Good, "✓");
    let sha_label = ui.paint(crate::output::Tone::Muted, "SHA-256");
    let size_label = ui.paint(crate::output::Tone::Muted, "镜像大小");
    let repart_label = ui.paint(crate::output::Tone::Muted, "repart.d");
    let total_mib = summary["total_mib"].as_u64().unwrap_or_default();
    let repart_files = summary["repart_files"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("、")
        })
        .unwrap_or_default();
    let display_output = crate::output::clean(&output.to_string_lossy());
    writeln!(
        stdout,
        "{ok} 已生成 {display_output}\n  {sha_label}  {image_sha}\n  {size_label}  {total_mib} MiB\n  {repart_label}  {repart_files}\n  写入磁盘  dd if={display_output} of=/dev/<目标盘> bs=4M status=progress conv=fsync",
    )?;
    Ok(0)
}

fn create_sensitive_tempdir() -> io::Result<TempDir> {
    let mut last_error = None;
    for candidate in ["/run", "/dev/shm"] {
        let path = Path::new(candidate);
        let stat = match statfs(path) {
            Ok(stat) => stat,
            Err(error) => {
                last_error = Some(io::Error::from(error));
                continue;
            }
        };
        if stat.filesystem_type() != TMPFS_MAGIC {
            last_error = Some(io::Error::other(format!("{candidate} 不是 tmpfs")));
            continue;
        }
        match Builder::new()
            .prefix(".dotm-image-secret-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(path)
        {
            Ok(dir) => return Ok(dir),
            Err(error) => last_error = Some(error),
        }
    }
    Err(io::Error::other(format!(
        "无法在 /run 或 /dev/shm 的 tmpfs 上创建敏感暂存目录: {}",
        last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "无可用路径".to_owned())
    )))
}

fn decrypt_secret_blobs(
    description: &Path,
    bundle: &VerifiedBundle,
    raw_identity: &[u8],
) -> io::Result<()> {
    let identity = dotm::secrets::read_identity(raw_identity)?;
    let secrets_dir = description.join("secrets");
    DirBuilder::new().mode(0o700).create(&secrets_dir)?;
    for declaration in &bundle.manifest.declarations {
        let Some(content) = &declaration.content else {
            continue;
        };
        let BlobData::Sensitive { secret_parts } = &content.data else {
            continue;
        };
        for fragment in secret_parts {
            let BlobFragment::Secret { blob, .. } = fragment else {
                continue;
            };
            let output_path = secrets_dir.join(blob);
            if output_path.exists() {
                continue;
            }
            let ciphertext = bundle
                .blobs
                .get(blob)
                .ok_or_else(|| io::Error::other(format!("配置包缺少密文对象 {blob}")))?;
            let mut file = create_staged_file(&output_path)?;
            dotm::secrets::decrypt(ciphertext.as_slice(), &identity, &mut file)?;
        }
    }
    Ok(())
}

fn publish_image(_staged: &TempDir, image_staged: &Path, output: &Path) -> io::Result<()> {
    replaceable_output(output)?;
    fs::rename(image_staged, output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_image_refuses_directory_destination() {
        let dir = tempfile::tempdir().unwrap();
        let staged_dir = tempfile::tempdir_in(dir.path()).unwrap();
        let image = staged_dir.path().join("image.raw");
        fs::write(&image, b"raw").unwrap();
        let target = dir.path().join("existing-dir");
        fs::create_dir(&target).unwrap();
        assert!(publish_image(&staged_dir, &image, &target).is_err());
        assert!(target.is_dir());
        assert!(image.is_file());
    }

    #[test]
    fn publish_image_replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let staged_dir = tempfile::tempdir_in(dir.path()).unwrap();
        let image = staged_dir.path().join("image.raw");
        fs::write(&image, b"new-image").unwrap();
        let target = dir.path().join("out.raw");
        fs::write(&target, b"old-image").unwrap();
        publish_image(&staged_dir, &image, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-image");
    }

    #[test]
    fn build_image_plan_rejects_multi_disk_and_mbr_and_remaining_esp() {
        let dir = tempfile::tempdir().unwrap();
        let write_pair = |layout: Value, install: Value| {
            let path = dir.path().join("case");
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            write_json(&path.join("layout.json"), &layout).unwrap();
            write_json(&path.join("install.json"), &install).unwrap();
            path
        };
        let install = json!({
            "schema": 1,
            "host": "lab",
            "kernels": ["linux"],
            "kernel_params": [],
        });

        let multi_disk = write_pair(
            json!({
                "schema": 1,
                "devices": [
                    {"name": "sys", "device": "runtime", "table": "gpt"},
                    {"name": "data", "device": "runtime", "table": "gpt"},
                ],
                "partitions": [],
                "mounts": [],
                "snapshots": [],
            }),
            install.clone(),
        );
        let status = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&multi_disk)
            .output()
            .unwrap();
        assert!(!status.status.success());
        assert!(String::from_utf8_lossy(&status.stderr).contains("单块磁盘"));

        let mbr = write_pair(
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "mbr"}],
                "partitions": [],
                "mounts": [],
                "snapshots": [],
            }),
            install.clone(),
        );
        let status = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&mbr)
            .output()
            .unwrap();
        assert!(!status.status.success());
        assert!(String::from_utf8_lossy(&status.stderr).contains("GPT"));

        let remaining_esp = write_pair(
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "esp", "size": "remaining", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                    {"disk": 0, "num": 2, "name": "root", "size": "4096", "type": "linux", "label": "ROOT", "fs": "ext4", "fslabel": "ROOT"},
                ],
                "mounts": [
                    {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                ],
                "snapshots": [],
            }),
            install.clone(),
        );
        let status = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&remaining_esp)
            .output()
            .unwrap();
        assert!(!status.status.success());
        assert!(String::from_utf8_lossy(&status.stderr).contains(":remaining"));

        let valid = write_pair(
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                    {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "btrfs", "fslabel": "ROOT"},
                ],
                "mounts": [
                    {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 1, "path": "/", "subvol": "@root", "options": "compress=zstd:3", "store": 0},
                    {"part": 1, "path": "/home", "subvol": "@home", "options": "compress=zstd:3", "store": 0},
                ],
                "snapshots": [],
            }),
            install,
        );
        let status = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&valid)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let parsed: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(parsed["esp_mib"], 1024);
        assert_eq!(parsed["root_fs"], "btrfs");
        assert!(
            parsed["repart_files"]["20-root.conf"]
                .as_str()
                .unwrap()
                .contains("GrowFileSystem=yes")
        );
    }

    #[test]
    fn build_image_plan_handles_gpt_xfs_with_deferred_home() {
        let dir = tempfile::tempdir().unwrap();
        write_json(
            &dir.path().join("layout.json"),
            &json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                    {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                    {"disk": 0, "num": 3, "name": "home", "size": "8192", "type": "linux", "label": "HOME", "fs": "xfs", "fslabel": "HOME"},
                ],
                "mounts": [
                    {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                    {"part": 2, "path": "/home", "subvol": "", "options": "defaults", "store": 0},
                ],
                "snapshots": [],
            }),
        )
        .unwrap();
        write_json(
            &dir.path().join("install.json"),
            &json!({
                "schema": 1,
                "host": "lab",
                "kernels": ["linux"],
                "kernel_params": [],
            }),
        )
        .unwrap();
        let status = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let parsed: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(parsed["has_deferred_extras"], true);
        let root_conf = parsed["repart_files"]["20-root.conf"].as_str().unwrap();
        assert!(root_conf.contains("GrowFileSystem=yes"));
        assert!(root_conf.contains("Weight=1000"));
        let home_conf = parsed["repart_files"]["30-home.conf"].as_str().unwrap();
        assert!(home_conf.contains("Type=home"));
        assert!(home_conf.contains("Format=xfs"));
        assert!(home_conf.contains("CopyFiles=/home:/"));
        assert!(home_conf.contains("SizeMinBytes=8192M"));
        assert!(home_conf.contains("SizeMaxBytes=8192M"));
    }

    #[test]
    fn build_image_plan_rejects_non_canonical_partition_numbers_and_system_deferred_extras() {
        let dir = tempfile::tempdir().unwrap();
        let write_pair = |name: &str, layout: Value| {
            let path = dir.path().join(name);
            fs::create_dir_all(&path).unwrap();
            write_json(&path.join("layout.json"), &layout).unwrap();
            write_json(
                &path.join("install.json"),
                &json!({
                    "schema": 1,
                    "host": "lab",
                    "kernels": ["linux"],
                    "kernel_params": [],
                }),
            )
            .unwrap();
            path
        };

        let swapped_nums = write_pair(
            "swapped",
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "ext4", "fslabel": "ROOT"},
                    {"disk": 0, "num": 2, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                ],
                "mounts": [
                    {"part": 1, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 0, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                ],
                "snapshots": [],
            }),
        );
        let output = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&swapped_nums)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("1 号分区"));

        let deferred_var = write_pair(
            "var",
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                    {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                    {"disk": 0, "num": 3, "name": "var", "size": "4096", "type": "linux", "label": "VAR", "fs": "xfs", "fslabel": "VAR"},
                ],
                "mounts": [
                    {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                    {"part": 2, "path": "/var", "subvol": "", "options": "defaults", "store": 0},
                ],
                "snapshots": [],
            }),
        );
        let output = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&deferred_var)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("系统关键路径"));

        let deferred_usr_local = write_pair(
            "usr-local",
            json!({
                "schema": 1,
                "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                "partitions": [
                    {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                    {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                    {"disk": 0, "num": 3, "name": "usrlocal", "size": "4096", "type": "linux", "label": "USRLOCAL", "fs": "xfs", "fslabel": "USRLOCAL"},
                ],
                "mounts": [
                    {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                    {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                    {"part": 2, "path": "/usr/local", "subvol": "", "options": "defaults", "store": 0},
                ],
                "snapshots": [],
            }),
        );
        let output = std::process::Command::new("python3")
            .args(["-I", BUILD_IMAGE_PY, "plan"])
            .arg(&deferred_usr_local)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("系统关键路径"));
    }

    #[test]
    fn emit_image_fstab_adds_growfs_only_to_root() {
        let output = std::process::Command::new("python3")
            .args([
                "-I",
                "-c",
                "import importlib.util; s=importlib.util.spec_from_file_location('b', 'src/install_cli/build_image.py'); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); layout={'partitions':[{'fs':'vfat'},{'fs':'btrfs'}],'mounts':[{'part':0,'path':'/boot','subvol':'','options':'umask=0077'},{'part':1,'path':'/','subvol':'@root','options':'compress=zstd:3'},{'part':1,'path':'/home','subvol':'@home','options':'compress=zstd:3'}]}; plan={'esp_index':0,'root_index':1,'extras':[]}; print(m.emit_image_fstab(layout, plan, '1111-2222', 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee'), end='')",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let fstab = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<_> = fstab.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(!lines[0].contains("x-systemd.growfs"));
        assert!(lines[1].contains("subvol=@root,x-systemd.growfs"));
        assert!(!lines[2].contains("x-systemd.growfs"));
    }

    #[test]
    fn build_image_plan_validates_extra_partition_fs_labels() {
        let dir = tempfile::tempdir().unwrap();
        let run_plan = |name: &str, extra: Value| {
            let path = dir.path().join(name);
            fs::create_dir_all(&path).unwrap();
            write_json(
                &path.join("layout.json"),
                &json!({
                    "schema": 1,
                    "devices": [{"name": "sys", "device": "runtime", "table": "gpt"}],
                    "partitions": [
                        {"disk": 0, "num": 1, "name": "esp", "size": "1024", "type": "esp", "label": "ESP", "fs": "vfat", "fslabel": "ESP"},
                        {"disk": 0, "num": 2, "name": "root", "size": "remaining", "type": "linux", "label": "ROOT", "fs": "xfs", "fslabel": "ROOT"},
                        extra,
                    ],
                    "mounts": [
                        {"part": 0, "path": "/boot", "subvol": "", "options": "umask=0077", "store": 0},
                        {"part": 1, "path": "/", "subvol": "", "options": "defaults", "store": 0},
                        {"part": 2, "path": "/data", "subvol": "", "options": "defaults", "store": 0},
                    ],
                    "snapshots": [],
                }),
            )
            .unwrap();
            write_json(
                &path.join("install.json"),
                &json!({
                    "schema": 1,
                    "host": "lab",
                    "kernels": ["linux"],
                    "kernel_params": [],
                }),
            )
            .unwrap();
            std::process::Command::new("python3")
                .args(["-I", BUILD_IMAGE_PY, "plan"])
                .arg(&path)
                .output()
                .unwrap()
        };

        let xfs_too_long = run_plan(
            "xfs-long",
            json!({"disk": 0, "num": 3, "name": "data", "size": "4096", "type": "linux", "label": "THIS_LABEL_IS_OVER_12", "fs": "xfs", "fslabel": ""}),
        );
        assert!(!xfs_too_long.status.success());
        assert!(
            String::from_utf8_lossy(&xfs_too_long.stderr).contains("超过 xfs 文件系统上限 12 字节")
        );

        let vfat_too_long = run_plan(
            "vfat-long",
            json!({"disk": 0, "num": 3, "name": "data", "size": "4096", "type": "linux", "label": "DATA", "fs": "vfat", "fslabel": "ABCDEFGHIJKL"}),
        );
        assert!(!vfat_too_long.status.success());
        assert!(
            String::from_utf8_lossy(&vfat_too_long.stderr)
                .contains("超过 vfat 文件系统上限 11 字节")
        );

        let vfat_lowercase = run_plan(
            "vfat-lower",
            json!({"disk": 0, "num": 3, "name": "data", "size": "4096", "type": "linux", "label": "DATA", "fs": "vfat", "fslabel": "data"}),
        );
        assert!(!vfat_lowercase.status.success());
        assert!(String::from_utf8_lossy(&vfat_lowercase.stderr).contains("vfat 标签不合法"));

        let vfat_no_name = run_plan(
            "vfat-no-name",
            json!({"disk": 0, "num": 3, "name": "data", "size": "4096", "type": "linux", "label": "DATA", "fs": "vfat", "fslabel": "NO NAME"}),
        );
        assert!(!vfat_no_name.status.success());
        assert!(String::from_utf8_lossy(&vfat_no_name.stderr).contains("vfat 标签不合法"));

        let prefers_fslabel = run_plan(
            "prefer-fslabel",
            json!({"disk": 0, "num": 3, "name": "data", "size": "4096", "type": "linux", "label": "VERY_LONG_GPT_LABEL_OVER_12", "fs": "xfs", "fslabel": "DATA_XFS"}),
        );
        assert!(
            prefers_fslabel.status.success(),
            "{}",
            String::from_utf8_lossy(&prefers_fslabel.stderr)
        );
        let parsed: Value = serde_json::from_slice(&prefers_fslabel.stdout).unwrap();
        let conf = parsed["repart_files"]["30-data.conf"].as_str().unwrap();
        assert!(conf.contains("Label=DATA_XFS\n"));
    }

    #[test]
    fn create_sensitive_tempdir_uses_private_tmpfs() {
        let dir = create_sensitive_tempdir().unwrap();
        let stat = statfs(dir.path()).unwrap();
        assert_eq!(stat.filesystem_type(), TMPFS_MAGIC);
        let mode = fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}
