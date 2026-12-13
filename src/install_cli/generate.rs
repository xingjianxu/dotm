use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::bundle::{self, BlobData, BlobFragment, BundleError, InstallationBundle, VerifiedBundle};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};

use super::Options;
use crate::disk_cli::{self, DiskError, EvaluatedLayout, Layout};

mod age_tools;

const DSL: &str = include_str!("declarations.rb");
const MODULES: &[(&str, &str)] = &[
    ("boot.sh", include_str!("boot.sh")),
    ("boot.py", include_str!("boot.py")),
    ("network.sh", include_str!("network.sh")),
    ("network.py", include_str!("network.py")),
    ("resources.sh", include_str!("resources.sh")),
    ("resources.py", include_str!("resources.py")),
    ("prepare-arch.sh", include_str!("prepare-arch.sh")),
    (
        "channel.sh",
        include_str!("../../scripts/release/channel.sh"),
    ),
    ("preflight.py", include_str!("preflight.py")),
    ("disk-runtime.sh", disk_cli::RUNTIME),
    ("runtime.sh", include_str!("runtime.sh")),
];

pub(super) fn run(options: Options<'_>) -> io::Result<u8> {
    let (workspace, _) = match crate::prepare_build(false) {
        Ok(result) => result,
        Err(error) => return crate::handle_config(Err(error)),
    };
    let workspace = fs::canonicalize(workspace)?;
    let _reader = bundle::lock_workspace_reader(&workspace)?;
    let Options {
        host,
        output,
        offline,
        no_identities,
    } = options;
    let default_output = format!("install-{host}.sh");
    let output = output.unwrap_or_else(|| Path::new(&default_output));
    if !super::valid_host_name(host) {
        eprintln!("dotm: invalid install host name {host:?}");
        return Ok(2);
    }
    let resource_output = offline.then(|| resource_path(output));
    unused(output)?;
    if let Some(resource_output) = &resource_output {
        unused(resource_output)?;
        native_arch()?;
    }
    let parent = fs::canonicalize(
        output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?;

    let evaluated = match disk_cli::evaluate_layout(&workspace, host, Some(DSL)) {
        Ok(evaluated) => evaluated,
        Err(DiskError::Configuration { message, exit_code }) => {
            eprintln!("dotm: {message}");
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
    let layout = &evaluated.layout;
    let mut install = evaluated
        .install
        .clone()
        .expect("install evaluator options");
    let bundle_sha = built.verified.sha256();
    install["schema"] = json!(1);
    install["host"] = json!(host);
    install["bundle_sha256"] = json!(bundle_sha);
    install["age_recipient"] = json!(built.verified.manifest.age_recipient);
    install["resource_manifest_sha256"] = Value::Null;
    install["resource_archive_sha256"] = Value::Null;
    let secrets = secret_blobs(&built.verified);
    install["secret_blobs"] = json!(secrets);

    let staged = TempDir::new_in(&parent)?;
    let description = staged.path().join("description");
    fs::create_dir(&description)?;
    for (name, bytes) in MODULES {
        fs::write(description.join(name), bytes)?;
    }
    let mut layout_json = serde_json::to_value(layout)?;
    layout_json["schema"] = json!(1);
    write_json(&description.join("layout.json"), &layout_json)?;
    write_json(&description.join("install.json"), &install)?;
    fs::write(
        description.join("disk-data.sh"),
        disk_cli::script_data(host, layout),
    )?;

    let boot_packages = boot_query(&description, "boot_packages")?;
    let protected_paths = boot_query(&description, "boot_paths")?;
    check_resource_conflicts(
        &built.verified,
        layout,
        &protected_paths,
        evaluated.layout_source.as_deref().unwrap(),
    )?;

    let channel = install["dotm_channel"].as_str().expect("install channel");
    let (requirements, sources) = requirements(&built.verified, layout, boot_packages, channel)?;
    write_json(&description.join("requirements.json"), &requirements)?;
    for connection in built.connections.values() {
        if let Some(secret) = connection.get("psk_secret").and_then(Value::as_str)
            && !secrets.contains_key(secret)
        {
            return Err(io::Error::other(
                "LiveCD Wi-Fi secret is missing from the selected host bundle",
            ));
        }
    }
    write_json(
        &description.join("network.json"),
        &json!({
            "schema": 1,
            "sources": sources,
            "connections": built.connections,
        }),
    )?;

    fs::write(description.join("bundle.tar.zst"), &built.bytes)?;
    let mut payload = vec![
        "layout.json",
        "install.json",
        "requirements.json",
        "network.json",
        "disk-data.sh",
        "bundle.tar.zst",
    ];
    payload.extend(MODULES.iter().map(|(name, _)| *name));
    if let Some(recipient) = &built.verified.manifest.age_recipient {
        if !no_identities {
            let sealed = dotm::secrets::management::seal_for_installation(&workspace, recipient)
                .map_err(|error| io::Error::new(error.kind(), format!(
                    "cannot include the workspace identity: {error}; use --no-identities to provide a key on the LiveCD"
                )))?;
            fs::write(description.join("identity.age"), sealed)?;
            payload.push("identity.age");
        }
        age_tools::stage(&description)?;
        payload.extend(["age", "age-keygen"]);
    }

    let prepared_archive = if offline {
        let archive = staged.path().join("resources.tar.zst");
        let manifest_sha = prepare_offline(
            &description,
            staged.path(),
            channel,
            &requirements,
            &archive,
        )?;
        install["resource_manifest_sha256"] = json!(manifest_sha);
        install["resource_archive_sha256"] = json!(file_sha256(&archive)?);
        write_json(&description.join("install.json"), &install)?;
        Some(archive)
    } else {
        None
    };
    let mut output_file = NamedTempFile::new_in(&parent)?;
    render(&mut output_file, &description, &payload)?;
    output_file
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    output_file.as_file().sync_all()?;
    bash()
        .args(["-n", "--"])
        .arg(output_file.path())
        .stdin(Stdio::null())
        .status()
        .and_then(|status| checked(status, "generated script Bash syntax"))?;
    let script_sha = file_sha256(output_file.path())?;

    check_inputs(&workspace, &built, &evaluated)?;
    recheck_evaluators(&workspace, host, &built, &evaluated)?;
    if let Some((archive, destination)) = prepared_archive.as_ref().zip(resource_output.as_ref()) {
        publish_pair(output_file, output, archive, destination)?;
    } else {
        output_file
            .persist_noclobber(output)
            .map_err(|error| error.error)?;
    }
    File::open(&parent)?.sync_all()?;

    let mut stdout = io::stdout().lock();
    writeln!(stdout, "Generated {output:?}\nSHA-256 {script_sha}")?;
    if let Some(path) = resource_output {
        writeln!(
            stdout,
            "Generated {path:?}\nSHA-256 {}",
            install["resource_archive_sha256"].as_str().unwrap()
        )?;
    }
    Ok(0)
}

fn report_bundle_error(error: BundleError) -> io::Result<u8> {
    if let BundleError::Build(error) = &error {
        io::stderr().lock().write_all(&error.logs)?;
    }
    eprintln!("dotm: {error}");
    Ok(error.exit_code())
}

fn check_inputs(
    workspace: &Path,
    built: &InstallationBundle,
    evaluated: &EvaluatedLayout,
) -> io::Result<()> {
    let same = built.inputs.matches_workspace(workspace)
        && evaluated.read_files.iter().all(|(path, digest)| {
            built
                .inputs
                .read_files
                .get(path)
                .is_none_or(|used| used == digest)
                && file_sha256(&workspace.join(path)).is_ok_and(|current| current == *digest)
        })
        && evaluated.missing_paths.iter().all(|path| {
            fs::symlink_metadata(workspace.join(path)).is_err_and(|error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                )
            })
        });
    if same {
        Ok(())
    } else {
        Err(io::Error::other(
            "workspace inputs changed during installation script generation",
        ))
    }
}

fn recheck_evaluators(
    workspace: &Path,
    host: &str,
    built: &InstallationBundle,
    evaluated: &EvaluatedLayout,
) -> io::Result<()> {
    let current =
        disk_cli::evaluate_layout(workspace, host, Some(DSL)).map_err(|error| match error {
            DiskError::Configuration { message, .. } => io::Error::other(message),
            DiskError::Io(error) => error,
        })?;
    if current.read_files != evaluated.read_files
        || current.missing_paths != evaluated.missing_paths
        || current.install != evaluated.install
        || serde_json::to_value(current.layout)? != serde_json::to_value(&evaluated.layout)?
    {
        return Err(io::Error::other(
            "disk layout or installation inputs changed during generation",
        ));
    }
    if !built.inputs.reusable {
        let current = bundle::encode_installation(workspace, host).map_err(io::Error::other)?;
        if current.verified.sha256() != built.verified.sha256()
            || current.connections != built.connections
        {
            return Err(io::Error::other(
                "configuration bundle inputs changed during generation",
            ));
        }
    }
    check_inputs(workspace, built, evaluated)
}

fn file_sha256(path: &Path) -> io::Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    let mut output = File::create(path)?;
    serde_json::to_writer(&mut output, value)?;
    writeln!(output)
}

fn secret_blobs(bundle: &VerifiedBundle) -> BTreeMap<&str, &str> {
    bundle
        .manifest
        .declarations
        .iter()
        .filter_map(|declaration| {
            let content = declaration.content.as_ref()?;
            match &content.data {
                BlobData::Sensitive { secret_parts } => Some(secret_parts),
                BlobData::Plain { .. } => None,
            }
        })
        .flatten()
        .filter_map(|fragment| match fragment {
            BlobFragment::Secret { blob, item, .. } => Some((item.name.as_str(), blob.as_str())),
            BlobFragment::Literal { .. } => None,
        })
        .collect()
}

fn boot_query(description: &Path, operation: &str) -> io::Result<Vec<String>> {
    let result = bash()
        .args([
            "-c",
            "source \"$1/boot.sh\"; \"$2\" \"$1\" \"$1\"",
            "dotm-install-boot",
        ])
        .arg(description)
        .arg(operation)
        .stderr(Stdio::inherit())
        .output()?;
    checked(result.status, operation)?;
    serde_json::from_slice(&result.stdout).map_err(io::Error::other)
}

fn mount_unit_name(path: &str) -> String {
    if path == "/" {
        return "-".to_owned();
    }
    let mut name = String::new();
    for (index, byte) in path.trim_matches('/').bytes().enumerate() {
        match byte {
            b'/' => name.push('-'),
            b'.' if index == 0 => name.push_str("\\x2e"),
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'.' | b':' => {
                name.push(char::from(byte))
            }
            _ => {
                use std::fmt::Write as _;
                write!(name, "\\x{byte:02x}").expect("writing a string");
            }
        }
    }
    name
}

fn check_resource_conflicts(
    bundle: &VerifiedBundle,
    layout: &Layout,
    boot_paths: &[String],
    layout_source: &str,
) -> io::Result<()> {
    let mut owned = BTreeMap::from([("/etc/fstab".to_owned(), layout_source)]);
    for path in boot_paths {
        owned.insert(path.clone(), "installation boot plan");
    }
    let unit_roots = [
        "/etc/systemd/system",
        "/usr/local/lib/systemd/system",
        "/usr/lib/systemd/system",
        "/lib/systemd/system",
        "/run/systemd/system",
    ];
    for mount in layout.mounts.iter().filter(|mount| mount.path != "none") {
        let name = mount_unit_name(&mount.path);
        for unit_root in unit_roots {
            for suffix in ["mount", "automount"] {
                owned.insert(format!("{unit_root}/{name}.{suffix}"), layout_source);
                owned.insert(format!("{unit_root}/{name}.{suffix}.d/"), layout_source);
            }
        }
    }
    if !layout.snapshots.is_empty() {
        owned.insert("/etc/conf.d/snapper".to_owned(), layout_source);
        for snapshot in &layout.snapshots {
            owned.insert(
                format!("/etc/snapper/configs/{}", snapshot.name),
                layout_source,
            );
        }
    }

    let esp = layout
        .mounts
        .iter()
        .find(|mount| layout.partitions[mount.part].kind == "esp");
    let esp_path = esp.map(|mount| mount.path.as_str());
    for declaration in &bundle.manifest.declarations {
        let Some(name) = declaration.arguments.first().and_then(|argument| {
            argument
                .as_str()
                .or_else(|| argument.get("value").and_then(Value::as_str))
        }) else {
            continue;
        };
        let path = match declaration.kind.as_str() {
            "file" | "symlink" | "directory" if name.starts_with('/') => name.into(),
            "systemd_unit_file" | "systemd_service"
                if declaration.attributes.get("scope").and_then(Value::as_str)
                    == Some("system") =>
            {
                match declaration.arguments.get(1).and_then(Value::as_str) {
                    Some(fragment) => format!("/etc/systemd/system/{name}.d/{fragment}"),
                    None => format!("/etc/systemd/system/{name}"),
                }
            }
            _ => continue,
        };
        // Compare final paths independent of repeated separators or a trailing slash.
        let path = format!(
            "/{}",
            path.split('/')
                .filter(|part| !part.is_empty() && *part != ".")
                .collect::<Vec<_>>()
                .join("/")
        );
        if let Some((reserved, owner)) = owned.iter().find(|(reserved, _)| {
            overlaps(&path, reserved, esp_path, declaration.kind != "directory")
        }) {
            return Err(io::Error::other(format!(
                "installation path conflict: {path} declared at {}:{} overlaps {reserved} from {owner}",
                declaration.source.path, declaration.source.line
            )));
        }
    }
    Ok(())
}

fn overlaps(path: &str, reserved: &str, esp: Option<&str>, blocks_descendants: bool) -> bool {
    let inside_esp = |path: &str| {
        esp.is_some_and(|esp| {
            path.strip_prefix(esp)
                .is_some_and(|tail| tail.starts_with('/'))
        })
    };
    // FAT lookup folds the file names below the ESP mount point. The mount
    // point itself remains a path in the case-sensitive parent filesystem.
    let (path, reserved) = if inside_esp(path) && inside_esp(reserved) {
        (
            std::borrow::Cow::Owned(path.to_ascii_lowercase()),
            std::borrow::Cow::Owned(reserved.to_ascii_lowercase()),
        )
    } else {
        (
            std::borrow::Cow::Borrowed(path),
            std::borrow::Cow::Borrowed(reserved),
        )
    };
    let prefix = reserved.trim_end_matches('/');
    path == prefix
        || reserved.ends_with('/') && path.starts_with(reserved.as_ref())
        || blocks_descendants
            && prefix
                .strip_prefix(path.as_ref())
                .is_some_and(|tail| tail.starts_with('/'))
}

fn requirements(
    bundle: &VerifiedBundle,
    layout: &Layout,
    boot_packages: Vec<String>,
    channel: &str,
) -> io::Result<(Value, BTreeSet<String>)> {
    let mut packages = boot_packages.into_iter().collect::<BTreeSet<_>>();
    packages.extend(["base".to_owned(), "archlinux-keyring".to_owned()]);
    let mut aur = BTreeSet::new();
    let mut rust = Vec::new();
    for partition in &layout.partitions {
        match partition.fs.as_str() {
            "vfat" => packages.insert("dosfstools".to_owned()),
            "btrfs" => packages.insert("btrfs-progs".to_owned()),
            "xfs" => packages.insert("xfsprogs".to_owned()),
            "ext4" => packages.insert("e2fsprogs".to_owned()),
            _ => false,
        };
    }
    if !layout.snapshots.is_empty() {
        packages.insert("snapper".to_owned());
    }
    for declaration in &bundle.manifest.declarations {
        let target = match declaration.kind.as_str() {
            "packages" => Some(&mut packages),
            "aur_packages" => Some(&mut aur),
            _ => None,
        };
        if let Some(target) = target {
            target.extend(
                declaration
                    .arguments
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        if declaration.source.builtin
            && declaration
                .module_origin
                .as_ref()
                .is_some_and(|module| module.name == "builtin/dev/rust")
            && declaration.kind == "file"
            && declaration.arguments.first().and_then(Value::as_str)
                == Some("~/.config/dotm/rust-toolchains.json")
            && let Some(BlobData::Plain { blob }) =
                declaration.content.as_ref().map(|content| &content.data)
        {
            rust.push(serde_json::from_slice::<Value>(&bundle.blobs[blob])?);
        }
    }
    let mut sources = BTreeSet::from([
        "https://archive.archlinux.org/repos/".to_owned(),
        "https://github.com/xingjianxu/dotm".to_owned(),
    ]);
    sources.insert(if channel == "latest" {
        "https://raw.githubusercontent.com/xingjianxu/dotm/master/README.md".to_owned()
    } else {
        "https://api.github.com/repos/xingjianxu/dotm".to_owned()
    });
    if !aur.is_empty() {
        sources.insert("https://aur.archlinux.org/".to_owned());
    }
    for tools in &rust {
        let url = if tools["mirror"] == "tuna" {
            "https://mirrors.tuna.tsinghua.edu.cn/rustup/dist/channel-rust-stable.toml"
        } else {
            "https://static.rust-lang.org/dist/channel-rust-stable.toml"
        };
        sources.insert(url.to_owned());
    }
    let mut capabilities = vec![
        format!("bundle-v{}", bundle.manifest.format_version),
        "install-apply-v1".to_owned(),
    ];
    if bundle.manifest.age_recipient.is_some() {
        capabilities.push("workspace-age-key".to_owned());
    }
    Ok((
        json!({
            "schema": 1,
            "host": bundle.manifest.host,
            "packages": packages,
            "aur": aur,
            "rust": rust,
            "dotm_channel": channel,
            "required_capabilities": capabilities,
        }),
        sources,
    ))
}

fn prepare_offline(
    description: &Path,
    stage: &Path,
    channel: &str,
    requirements: &Value,
    archive: &Path,
) -> io::Result<String> {
    // R1 consumes only requirements and the selected, verified Arch package.
    // Keep the configuration package, network settings and encrypted key out
    // of the material made available to the Arch/AUR build.
    let input = stage.join("requirements");
    fs::create_dir(&input)?;
    write_json(&input.join("requirements.json"), requirements)?;
    let mut resolve = bash();
    resolve
        .arg(description.join("channel.sh"))
        .args(["resolve", channel]);
    for capability in requirements["required_capabilities"].as_array().unwrap() {
        resolve.args(["--require", capability.as_str().unwrap()]);
    }
    let selected = resolve.stderr(Stdio::inherit()).output()?;
    checked(selected.status, "select and attest dotm release")?;
    let selected: Value = serde_json::from_slice(&selected.stdout)?;
    let url = selected["url"]
        .as_str()
        .ok_or_else(|| io::Error::other("release URL missing"))?;
    let filename = url
        .rsplit('/')
        .next()
        .filter(|name| {
            name.starts_with("dotm-")
                && name.ends_with("-x86_64.pkg.tar.zst")
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
        })
        .ok_or_else(|| io::Error::other("invalid released dotm package filename"))?;
    let package = input.join(filename);
    download(url, &package)?;
    if selected["sha256"] != file_sha256(&package)? {
        return Err(io::Error::other(
            "downloaded dotm package SHA-256 differs from attested release",
        ));
    }
    write_json(&input.join("dotm.json"), &selected)?;
    let resources = stage.join("resources");
    bash()
        .arg(description.join("prepare-arch.sh"))
        .arg(&input)
        .arg(&resources)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .and_then(|status| checked(status, "prepare offline Arch resources"))?;
    let result = bash().args([
        "-c",
        "source \"$1/resources.sh\"; checked=$(resources_check \"$2\" \"$3\") && \
        packed=$(resources_pack \"$2\" \"$4\") && [[ $checked == \"$packed\" ]] && printf '%s\\n' \"$packed\"",
        "dotm-install-resources",
    ]).arg(description).arg(&resources).arg(&input).arg(archive)
        .stderr(Stdio::inherit()).output()?;
    checked(result.status, "check and pack offline Arch resources")?;
    File::open(archive)?.sync_all()?;
    let digest = String::from_utf8(result.stdout)
        .map_err(io::Error::other)?
        .trim()
        .to_owned();
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| b"0123456789abcdef".contains(&byte))
    {
        return Err(io::Error::other(
            "invalid offline resource manifest SHA-256",
        ));
    }
    Ok(digest)
}

fn render(output: &mut impl Write, description: &Path, payload: &[&str]) -> io::Result<()> {
    writeln!(output, "#!/usr/bin/env bash\nset -Eeuo pipefail\numask 077")?;
    writeln!(output, "{}", include_str!("preflight.sh"))?;
    // A separate literal and digest for each fixed basename limit the bootstrap
    // to writing exactly those files, without a general archive extractor.
    writeln!(output, "install_payload() {{")?;
    for name in payload {
        let bytes = fs::read(description.join(name))?;
        let digest = Sha256::digest(&bytes);
        writeln!(
            output,
            "    install_payload_file '{name}' '{digest:x}' <<'DOTM_INSTALL_FILE' || return"
        )?;
        let encoded = STANDARD.encode(bytes);
        for line in encoded.as_bytes().chunks(76) {
            output.write_all(line)?;
            writeln!(output)?;
        }
        writeln!(output, "DOTM_INSTALL_FILE")?;
    }
    writeln!(output, "}}\ninstall_entry \"$@\"")
}

fn publish_pair(
    script: NamedTempFile,
    output: &Path,
    archive: &Path,
    resources: &Path,
) -> io::Result<()> {
    use nix::fcntl::{RenameFlags, renameat2};
    use std::os::unix::fs::MetadataExt;

    let identity = fs::metadata(archive)?;
    let cwd = File::open(".")?;
    renameat2(
        &cwd,
        archive,
        &cwd,
        resources,
        RenameFlags::RENAME_NOREPLACE,
    )
    .map_err(io::Error::from)?;
    if let Err(error) = script.persist_noclobber(output) {
        if fs::symlink_metadata(resources)
            .is_ok_and(|current| current.dev() == identity.dev() && current.ino() == identity.ino())
        {
            fs::remove_file(resources)?;
        }
        return Err(error.error);
    }
    Ok(())
}

fn unused(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("output already exists: {path:?}"),
        )),
    }
}

fn resource_path(script: &Path) -> PathBuf {
    let mut raw = script
        .as_os_str()
        .as_bytes()
        .strip_suffix(b".sh")
        .unwrap_or_else(|| script.as_os_str().as_bytes())
        .to_vec();
    raw.extend(b".tar.zst");
    PathBuf::from(OsStr::from_bytes(&raw))
}

fn native_arch() -> io::Result<()> {
    let release = fs::read_to_string("/usr/lib/os-release").unwrap_or_default();
    if std::env::consts::ARCH == "x86_64"
        && release
            .lines()
            .any(|line| matches!(line, "ID=arch" | "ID=\"arch\""))
    {
        Ok(())
    } else {
        Err(io::Error::other(
            "--offline requires a native Arch Linux x86_64 management machine",
        ))
    }
}

fn bash() -> Command {
    let mut command = Command::new("bash");
    command.env_remove("BASH_ENV").env_remove("ENV");
    command
}

fn checked(status: std::process::ExitStatus, operation: &str) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{operation} failed ({status})")))
    }
}

fn download(url: &str, output: &Path) -> io::Result<()> {
    Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "600",
            "--max-filesize",
            "536870912",
            "--output",
        ])
        .arg(output)
        .arg("--")
        .arg(url)
        .status()
        .and_then(|status| checked(status, "download verified installation material"))
}
