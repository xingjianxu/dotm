use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::bundle::{
    self, ACCOUNT_SUDOERS, BOOT_SYSTEMD_CAPABILITY, BlobData, BlobFragment, BundleError,
    DISKS_DIRECTORIES_CAPABILITY, DISKS_FSTAB_CAPABILITY, DirectoryIdentity, InstallationBundle,
    VerifiedBundle,
};
use dotm::config::SYSTEM_WORKSPACE;
use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::{Builder, NamedTempFile, TempDir};

use super::InstallArgs;
use super::repository::RepositoryPayload;
use crate::disk_cli::{self, DiskError, EvaluatedLayout, Layout, ScriptSources};
use crate::runtime::RuntimeContext;

mod age_tools;

pub(super) const DSL: &str = "src/install_cli/declarations.rb";
const PREFLIGHT: &str = "src/install_cli/preflight.sh";
pub(super) const REPOSITORY_ARCHIVE: &str = "repo.tar.zst";
pub(super) const DEFAULT_ARCH_MIRROR: &str =
    "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch";
pub(super) const MODULES: &[(&str, &str)] = &[
    ("boot.sh", "src/install_cli/boot.sh"),
    ("boot.py", "src/install_cli/boot.py"),
    ("network.sh", "src/install_cli/network.sh"),
    ("network.py", "src/install_cli/network.py"),
    ("resources.sh", "src/install_cli/resources.sh"),
    ("resources.py", "src/install_cli/resources.py"),
    ("prepare-arch.sh", "src/install_cli/prepare-arch.sh"),
    ("channel.sh", "scripts/release/channel.sh"),
    ("preflight.py", "src/install_cli/preflight.py"),
    ("disk-runtime.sh", disk_cli::RUNTIME),
    ("reinstall.sh", disk_cli::REINSTALL),
    ("snapper.sh", disk_cli::SNAPPER),
    ("apply.sh", "src/install_cli/apply.sh"),
    ("online.sh", "src/install_cli/online.sh"),
    ("recovery.sh", "src/install_cli/recovery.sh"),
    ("installer.py", "src/install_cli/installer.py"),
    ("repository.py", "src/install_cli/repository.py"),
    ("mounts.py", "src/install_cli/mounts.py"),
    ("install_state.py", "src/install_cli/install_state.py"),
    ("runtime.sh", "src/install_cli/runtime.sh"),
];

pub(super) fn run(options: InstallArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let (workspace, _) = match crate::prepare_build(false, ctx) {
        Ok(result) => result,
        Err(error) => return crate::handle_config(Err(error), ctx.color),
    };
    let workspace = fs::canonicalize(workspace)?;
    let reader = bundle::lock_workspace_reader(&workspace)?;
    let InstallArgs {
        host,
        output,
        offline,
        mirror,
        no_identities,
        identity,
    } = options;
    let cli_mirror = match mirror {
        Some(value) => match normalize_arch_mirror(&value) {
            Ok(normalized) => Some(normalized),
            Err(message) => {
                crate::output::eprint_error(ctx.color, message);
                return Ok(2);
            }
        },
        None if offline => match std::env::var("DOTM_ARCH_MIRROR") {
            Ok(value) => match normalize_arch_mirror(&value) {
                Ok(normalized) => Some(normalized),
                Err(message) => {
                    crate::output::eprint_error(ctx.color, message);
                    return Ok(2);
                }
            },
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                crate::output::eprint_error(
                    ctx.color,
                    "镜像源须为无凭据、无查询参数和片段的 HTTPS 或本地 file:/// pacman 镜像地址",
                );
                return Ok(2);
            }
        },
        None => None,
    };
    let host = host.as_str();
    let default_output = format!("install-{host}.sh");
    let output = output
        .as_deref()
        .unwrap_or_else(|| Path::new(&default_output));
    if !super::valid_host_name(host) {
        crate::output::eprint_error(ctx.color, format!("安装主机名 {host:?} 无效"));
        return Ok(2);
    }
    let resource_output = offline.then(|| resource_path(output));
    replaceable_output(output)?;
    if let Some(resource_output) = &resource_output {
        replaceable_output(resource_output)?;
        native_arch()?;
    }
    let parent = fs::canonicalize(
        output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?;
    let mut staged = Builder::new()
        .prefix(".dotm-install-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)?;
    let description = staged.path().join("description");
    DirBuilder::new().mode(0o700).create(&description)?;
    let mut excluded = vec![
        parent.join(output.file_name().unwrap()),
        staged.path().to_owned(),
    ];
    if let Some(resource_output) = &resource_output {
        excluded.push(parent.join(resource_output.file_name().unwrap()));
    }
    let private_identity = repository_identity(identity.as_deref());
    let repository = RepositoryPayload::capture(
        &workspace,
        &description.join(REPOSITORY_ARCHIVE),
        &excluded,
        private_identity.as_deref(),
    )?;

    let mut scripts = ScriptSources::default();
    let mut evaluated = match disk_cli::evaluate_layout(&workspace, host, Some(DSL), &mut scripts) {
        Ok(evaluated) => evaluated,
        Err(DiskError::Configuration { message, exit_code }) => {
            crate::output::eprint_error(ctx.color, message);
            return Ok(exit_code);
        }
        Err(DiskError::Io(error)) => return Err(error),
    };
    let built = match bundle::encode_installation(&workspace, host, &evaluated.disks) {
        Ok(built) => built,
        Err(error) => return report_bundle_error(error, ctx.color),
    };
    io::stderr().lock().write_all(&built.logs)?;
    check_inputs(&workspace, &built, &evaluated)?;
    check_repository_inputs(&repository, &workspace, &built, &evaluated)?;
    default_esp_masks(&mut evaluated.layout);
    let layout = &evaluated.layout;
    let mut install = evaluated
        .install
        .clone()
        .expect("install evaluator options");
    if let Err(message) = set_boot_options(&mut install, &built.verified) {
        crate::output::eprint_error(ctx.color, message);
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
    record_repository(&mut install, &repository);
    install["age_recipient"] = json!(built.verified.manifest.age_recipient);
    install["resource_manifest_sha256"] = Value::Null;
    install["resource_archive_sha256"] = Value::Null;
    install["resource_sources"] = Value::Null;
    if identity.is_some() && built.verified.manifest.age_recipient.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--identity requires a workspace public key",
        ));
    }
    let secrets = secret_blobs(&built.verified);
    install["secret_blobs"] = json!(secrets);

    for (name, path) in MODULES {
        let source = scripts.read(path)?;
        create_staged_file(&description.join(name))?.write_all(source.as_bytes())?;
    }
    let preflight = scripts.read(PREFLIGHT)?;
    let layout_json = installation_layout_json(layout, &built.verified)?;
    let layout_path = description.join("layout.json");
    write_json(&layout_path, &layout_json)?;
    checked(
        Command::new("python3")
            .arg("-I")
            .arg(description.join("mounts.py"))
            .arg("layout")
            .arg(&layout_path)
            .status()?,
        "validate installation mount layout",
    )?;
    write_json(&description.join("install.json"), &install)?;
    validate_repository(&description)?;
    create_staged_file(&description.join("disk-data.sh"))?
        .write_all(disk_cli::script_data(host, layout).as_bytes())?;

    let boot_packages = boot_query(&description, "boot_packages")?;
    let protected_paths = boot_query(&description, "boot_paths")?;
    check_resource_conflicts(
        &built.verified,
        layout,
        &protected_paths,
        evaluated.layout_source.as_deref().unwrap(),
        &[],
    )?;

    let channel = install["dotm_channel"].as_str().expect("install channel");
    let (requirements, mut sources) = requirements(
        &built.verified,
        layout,
        boot_packages,
        channel,
        &arch_mirror,
        repository.git,
    )?;
    write_json(&description.join("requirements.json"), &requirements)?;
    if requirements["rust"]
        .as_array()
        .is_some_and(|requests| !requests.is_empty())
    {
        sources.extend(rust_manifest_sources(&description)?);
    }
    let mut connections = built.connections.clone();
    for connection in connections.values_mut() {
        if let Some(secret) = connection.get_mut("psk_secret") {
            let digest = secret
                .as_str()
                .and_then(|path| secrets.get(path))
                .ok_or_else(|| {
                    io::Error::other("LiveCD Wi-Fi secret is missing from the selected host bundle")
                })?;
            *secret = json!(digest);
        }
    }
    write_json(
        &description.join("network.json"),
        &json!({
            "schema": 1,
            "arch_mirror": &arch_mirror,
            "sources": sources,
            "connections": connections,
        }),
    )?;

    create_staged_file(&description.join("bundle.tar.zst"))?.write_all(&built.bytes)?;
    let mut payload = vec![
        "layout.json",
        "install.json",
        "requirements.json",
        "network.json",
        "disk-data.sh",
        "bundle.tar.zst",
        REPOSITORY_ARCHIVE,
    ];
    payload.extend(MODULES.iter().map(|(name, _)| *name));
    if let Some(recipient) = &built.verified.manifest.age_recipient {
        if !no_identities {
            let sealed = dotm::secrets::management::seal_for_installation(
                &workspace, recipient, identity.as_deref(),
            )
                .map_err(|error| io::Error::new(error.kind(), format!(
                    "无法包含工作区私钥: {error}；如需在 LiveCD 现场提供私钥，请加上 --no-identities"
                )))?;
            create_staged_file(&description.join("identity.age"))?.write_all(&sealed)?;
            payload.push("identity.age");
        }
        age_tools::stage(&description)?;
        payload.extend(["age", "age-keygen"]);
    }

    let prepared_archive = if offline {
        let archive = staged.path().join("resources.tar.zst");
        let (manifest_sha, sources) = prepare_offline(
            &description,
            staged.path(),
            channel,
            cli_mirror.as_deref(),
            host_mirror.as_deref(),
            &requirements,
            &archive,
        )?;
        install["resource_manifest_sha256"] = json!(manifest_sha);
        install["resource_archive_sha256"] = json!(file_sha256(&archive)?);
        install["resource_sources"] = sources;
        write_json(&description.join("install.json"), &install)?;
        Some(archive)
    } else {
        None
    };
    let mut output_file = NamedTempFile::new_in(staged.path())?;
    {
        let mut buffered = BufWriter::new(&mut output_file);
        render(&mut buffered, &description, &payload, preflight)?;
        buffered.flush()?;
    }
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

    {
        let (directory, _reader) = lock_publication(&workspace, reader, &parent)?;
        check_inputs(&workspace, &built, &evaluated)?;
        recheck_evaluators(&workspace, host, &built, &evaluated, &mut scripts)?;
        scripts.check_current()?;
        recheck_repository(
            &repository,
            &workspace,
            &description.join(REPOSITORY_ARCHIVE),
            &excluded,
            private_identity.as_deref(),
        )?;
        publish_outputs(
            &directory,
            &mut staged,
            output_file,
            output,
            prepared_archive.as_deref().zip(resource_output.as_deref()),
        )?;
    }

    let ui = crate::output::Output::new(ctx.color, false);
    let mut stdout = io::stdout().lock();
    let ok = ui.paint(crate::output::Tone::Good, "✓");
    let sha_label = ui.paint(crate::output::Tone::Muted, "SHA-256");
    writeln!(
        stdout,
        "{ok} 已生成 {}\n  {sha_label}  {script_sha}",
        crate::output::clean(&output.to_string_lossy()),
    )?;
    if let Some(path) = resource_output {
        writeln!(
            stdout,
            "{ok} 已生成 {}\n  {sha_label}  {}",
            crate::output::clean(&path.to_string_lossy()),
            install["resource_archive_sha256"].as_str().unwrap()
        )?;
    }
    Ok(0)
}

pub(super) fn report_bundle_error(
    error: BundleError,
    color: crate::output::Color,
) -> io::Result<u8> {
    if let BundleError::Build(error) = &error {
        io::stderr().lock().write_all(&error.logs)?;
    }
    crate::output::eprint_error(color, &error);
    Ok(error.exit_code())
}

pub(super) fn check_inputs(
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

pub(super) fn record_repository(install: &mut Value, repository: &RepositoryPayload) {
    install["repository_sha256"] = json!(repository.sha256);
    install["repository_git"] = json!(repository.git);
}

pub(super) fn repository_identity(selected: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = selected {
        return fs::canonicalize(path).ok();
    }
    let path = Path::new(dotm::secrets::SYSTEM_IDENTITY);
    // Check copies of the default key when the invoking account can read it.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then(|| path.to_owned())
}

pub(super) fn validate_repository(description: &Path) -> io::Result<()> {
    checked(
        Command::new("python3")
            .arg("-I")
            .arg(description.join("repository.py"))
            .arg("validate")
            .arg(description)
            .stdout(Stdio::from(nix::unistd::dup(io::stderr())?))
            .status()?,
        "validate embedded configuration repository",
    )
}

pub(super) fn recheck_repository(
    repository: &RepositoryPayload,
    workspace: &Path,
    archive: &Path,
    excluded: &[PathBuf],
    private_identity: Option<&Path>,
) -> io::Result<()> {
    if file_sha256(archive)? != repository.sha256 {
        return Err(io::Error::other(
            "安装器配置仓库载荷 SHA-256 在发布前发生变化",
        ));
    }
    repository.recheck(workspace, excluded, private_identity)
}

pub(super) fn check_repository_inputs(
    repository: &RepositoryPayload,
    workspace: &Path,
    built: &InstallationBundle,
    evaluated: &EvaluatedLayout,
) -> io::Result<()> {
    let require = |path: &Path| {
        if repository.contains(path) {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "无法嵌入构建所需的工作区路径 {path:?}；请检查 Git 忽略规则和安装器产物路径"
            )))
        }
    };
    for path in built
        .inputs
        .read_files
        .keys()
        .chain(evaluated.read_files.keys())
    {
        require(Path::new(path))?;
    }
    built
        .inputs
        .check_workspace_tree_entries(workspace, require)
}

pub(super) fn recheck_evaluators(
    workspace: &Path,
    host: &str,
    built: &InstallationBundle,
    evaluated: &EvaluatedLayout,
    scripts: &mut ScriptSources,
) -> io::Result<()> {
    let mut current = disk_cli::evaluate_layout(workspace, host, Some(DSL), scripts).map_err(
        |error| match error {
            DiskError::Configuration { message, .. } => io::Error::other(message),
            DiskError::Io(error) => error,
        },
    )?;
    default_esp_masks(&mut current.layout);
    if current.read_files != evaluated.read_files
        || current.missing_paths != evaluated.missing_paths
        || current.install != evaluated.install
        || current.disks != evaluated.disks
        || serde_json::to_value(current.layout)? != serde_json::to_value(&evaluated.layout)?
    {
        return Err(io::Error::other(
            "disk layout or installation inputs changed during generation",
        ));
    }
    if !built.inputs.reusable {
        let current = bundle::encode_installation(workspace, host, &current.disks)
            .map_err(io::Error::other)?;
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

pub(super) fn file_sha256(path: &Path) -> io::Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

pub(super) fn create_staged_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub(super) fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    // install.json is rewritten once the resource digests are available.
    let mut output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    serde_json::to_writer(&mut output, value)?;
    writeln!(output)
}

pub(super) fn secret_blobs(bundle: &VerifiedBundle) -> BTreeMap<&str, &str> {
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

pub(super) fn boot_query(description: &Path, operation: &str) -> io::Result<Vec<String>> {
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

pub(super) fn installation_layout_json(
    layout: &Layout,
    bundle: &VerifiedBundle,
) -> io::Result<Value> {
    let mut json = serde_json::to_value(layout)?;
    json["schema"] = json!(1);
    let Some(disks) = bundle.manifest.disks_config().map_err(io::Error::other)? else {
        return Ok(json);
    };
    let mut mutable_mount_roots = BTreeSet::new();
    for mount in disks
        .disks
        .iter()
        .flat_map(|disk| &disk.partitions)
        .flat_map(|partition| &partition.mounts)
    {
        let mutable = mount.directories.iter().any(|directory| {
            directory.path == "."
                && (directory.mode.is_some_and(|mode| mode & 0o022 != 0)
                    || directory.owner.as_ref().is_some_and(|owner| match owner {
                        DirectoryIdentity::Name(name) => name != "root",
                        DirectoryIdentity::Id(uid) => *uid != 0,
                    }))
        });
        if mutable {
            let row = layout
                .mounts
                .iter()
                .position(|actual| mount.path.as_deref() == Some(actual.path.as_str()))
                .ok_or_else(|| {
                    io::Error::other(format!(
                        "无法从安装布局确认目录声明对应的挂载点 {:?}",
                        mount.path
                    ))
                })?;
            mutable_mount_roots.insert(row);
        }
    }
    if !mutable_mount_roots.is_empty() {
        json["mutable_mount_roots"] = json!(mutable_mount_roots);
    }
    Ok(json)
}

pub(super) const SYSTEM_UNIT_ROOTS: &[&str] = &[
    "/etc/systemd/system",
    "/usr/local/lib/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
    "/run/systemd/system",
];

pub(super) fn check_resource_conflicts(
    bundle: &VerifiedBundle,
    layout: &Layout,
    boot_paths: &[String],
    layout_source: &str,
    extra_owned: &[(&str, &str)],
) -> io::Result<()> {
    let native_boot = bundle
        .manifest
        .declarations
        .iter()
        .find(|declaration| declaration.kind == "boot");
    let mut owned = BTreeMap::from([
        ("/etc/fstab".to_owned(), layout_source),
        (
            "/var/lib/dotm/disk-binding.json".to_owned(),
            "installation disk binding",
        ),
        (
            SYSTEM_WORKSPACE.to_owned(),
            "embedded configuration repository",
        ),
        ("/etc/passwd".to_owned(), "installation accounts"),
        ("/etc/shadow".to_owned(), "installation accounts"),
        ("/etc/group".to_owned(), "installation accounts"),
        ("/etc/gshadow".to_owned(), "installation accounts"),
        ("/var/lib/dotm/".to_owned(), "target and installation state"),
    ]);
    for path in boot_paths {
        owned.insert(path.clone(), "installation boot plan");
    }
    for (path, owner) in extra_owned {
        owned.insert((*path).to_owned(), owner);
    }
    if bundle
        .manifest
        .declarations
        .iter()
        .any(|declaration| declaration.kind == ACCOUNT_SUDOERS)
    {
        owned.insert(
            dotm::target::ACCOUNT_SUDOERS_DROPIN.to_owned(),
            "account sudo rules",
        );
    }
    for mount in layout.mounts.iter().filter(|mount| mount.path != "none") {
        if Path::new(&mount.path).starts_with(SYSTEM_WORKSPACE) {
            return Err(io::Error::other(format!(
                "installation path conflict: mount {} declared at {layout_source} overlaps {SYSTEM_WORKSPACE}",
                mount.path,
            )));
        }
        let name = dotm::build::systemd_path_escape(&mount.path);
        for unit_root in SYSTEM_UNIT_ROOTS {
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

    let esp_paths: Vec<_> = layout
        .mounts
        .iter()
        .filter(|mount| layout.partitions[mount.part].kind == "esp")
        .map(|mount| Path::new(&mount.path))
        .collect();
    for declaration in &bundle.manifest.declarations {
        let Some(name) = declaration.arguments.first().and_then(|argument| {
            argument
                .as_str()
                .or_else(|| argument.get("value").and_then(Value::as_str))
        }) else {
            continue;
        };
        if declaration.kind == "systemd_unit"
            && declaration.attributes.get("scope").and_then(Value::as_str) == Some("system")
            && declaration.attributes.contains_key("enabled")
            && let Some((reserved, owner)) = extra_owned
                .iter()
                .find(|(reserved, _)| *reserved == format!("/etc/systemd/system/{name}"))
        {
            return Err(io::Error::other(format!(
                "installation path conflict: unit {name} declared at {}:{} controls {reserved} from {owner}",
                declaration.source.path, declaration.source.line
            )));
        }
        let paths = match declaration.kind.as_str() {
            "file" | "symlink" | "directory" if name.starts_with('/') => vec![name.into()],
            "systemd_sysuser" => vec![format!("/etc/sysusers.d/dotm-{name}.conf")],
            "systemd_unit_file" | "systemd_service"
                if declaration.attributes.get("scope").and_then(Value::as_str)
                    == Some("system") =>
            {
                vec![match declaration.arguments.get(1).and_then(Value::as_str) {
                    Some(fragment) => format!("/etc/systemd/system/{name}.d/{fragment}"),
                    None => format!("/etc/systemd/system/{name}"),
                }]
            }
            "systemd_unit"
                if declaration.attributes.get("scope").and_then(Value::as_str)
                    == Some("system")
                    && declaration.attributes.contains_key("environment") =>
            {
                vec![
                    format!("/etc/systemd/system/{name}.d/60-dotm-environment.conf"),
                    format!("/etc/systemd/system/{name}.d/60-dotm-environment.env"),
                ]
            }
            _ => continue,
        };
        for path in paths {
            // Compare final paths independent of repeated separators or a trailing slash.
            let path = format!(
                "/{}",
                path.split('/')
                    .filter(|part| !part.is_empty() && *part != ".")
                    .collect::<Vec<_>>()
                    .join("/")
            );
            let blocks_descendants = declaration.kind != "directory";
            if let Some((reserved, owner)) = owned
                .iter()
                .find(|(reserved, _)| overlaps(&path, reserved, &esp_paths, blocks_descendants))
            {
                return Err(io::Error::other(format!(
                    "installation path conflict: {path} declared at {}:{} overlaps {reserved} from {owner}",
                    declaration.source.path, declaration.source.line
                )));
            }
            if let Some(boot) = native_boot
                && dotm::target::native_boot_conflicts(Path::new(&path), blocks_descendants)
            {
                return Err(io::Error::other(format!(
                    "installation path conflict: {path} declared at {}:{} overlaps boot declared at {}:{}",
                    declaration.source.path,
                    declaration.source.line,
                    boot.source.path,
                    boot.source.line
                )));
            }
        }
    }
    Ok(())
}

fn overlaps(path: &str, reserved: &str, esp_paths: &[&Path], blocks_descendants: bool) -> bool {
    let path_components = Path::new(path);
    let reserved_components = Path::new(reserved);
    let overlaps = |path: &Path, reserved: &Path| {
        path.starts_with(reserved) || blocks_descendants && reserved.starts_with(path)
    };
    // FAT folds filenames below any ESP. Its mount point is a path in the
    // case-sensitive parent filesystem.
    if esp_paths.iter().any(|&esp| {
        path_components != esp
            && reserved_components != esp
            && path_components.starts_with(esp)
            && reserved_components.starts_with(esp)
    }) {
        overlaps(
            Path::new(&path.to_ascii_lowercase()),
            Path::new(&reserved.to_ascii_lowercase()),
        )
    } else {
        overlaps(path_components, reserved_components)
    }
}

pub(super) fn normalize_arch_mirror(value: &str) -> Result<String, String> {
    let invalid = "镜像源须为无凭据、无查询参数和片段的 HTTPS 或本地 file:/// pacman 镜像地址";
    if value.is_empty()
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_ascii_control() || matches!(ch, '\\' | '?' | '#'))
    {
        return Err(invalid.to_owned());
    }
    let valid_path_byte =
        |byte: u8| byte.is_ascii_alphanumeric() || b"._~/%$+,:=@-".contains(&byte);
    let path = if let Some(rest) = value.strip_prefix("https://") {
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(invalid.to_owned());
        }
        let port = if let Some(after_open) = authority.strip_prefix('[') {
            let Some((host, remainder)) = after_open.split_once(']') else {
                return Err(invalid.to_owned());
            };
            if host.parse::<std::net::Ipv6Addr>().is_err() {
                return Err(invalid.to_owned());
            }
            if remainder.is_empty() {
                None
            } else if let Some(port) = remainder.strip_prefix(':') {
                Some(port)
            } else {
                return Err(invalid.to_owned());
            }
        } else {
            let (host, port) = match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            };
            if host.is_empty()
                || host.starts_with('.')
                || host.ends_with('.')
                || host.contains("..")
                || !host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
            {
                return Err(invalid.to_owned());
            }
            port
        };
        if let Some(port) = port
            && (port.is_empty()
                || port.len() > 5
                || port.starts_with('0')
                || !port.bytes().all(|byte| byte.is_ascii_digit())
                || port.parse::<u16>().ok().is_none_or(|value| value == 0))
        {
            return Err(invalid.to_owned());
        }
        if !path.bytes().all(valid_path_byte) {
            return Err(invalid.to_owned());
        }
        path
    } else if let Some(path) = value.strip_prefix("file://") {
        if !path.starts_with('/')
            || path.trim_end_matches('/').is_empty()
            || path.split('/').any(|segment| segment == "..")
            || !path.bytes().all(valid_path_byte)
        {
            return Err(invalid.to_owned());
        }
        path
    } else {
        return Err(invalid.to_owned());
    };

    let bytes = path.as_bytes();
    let mut index = 0;
    let mut has_var = false;
    let mut has_repo = false;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if index + 2 >= bytes.len()
                    || !bytes[index + 1].is_ascii_hexdigit()
                    || !bytes[index + 2].is_ascii_hexdigit()
                {
                    return Err("镜像源包含无效的 URL 转义序列".to_owned());
                }
                index += 3;
            }
            b'$' => {
                let tail = &path[index + 1..];
                let token = if tail.starts_with("repo") {
                    Some(("repo", 4))
                } else if tail.starts_with("arch") {
                    Some(("arch", 4))
                } else {
                    None
                };
                let Some((name, len)) = token else {
                    return Err("镜像源仅支持 $repo 和 $arch 占位符".to_owned());
                };
                let next = bytes.get(index + 1 + len).copied();
                if next.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
                    return Err("镜像源仅支持 $repo 和 $arch 占位符".to_owned());
                }
                has_var = true;
                if name == "repo" {
                    has_repo = true;
                }
                index += 1 + len;
            }
            _ => index += 1,
        }
    }

    let stripped = value.trim_end_matches('/');
    if has_var {
        if !has_repo {
            return Err("含变量的镜像源模板必须包含 $repo".to_owned());
        }
        Ok(stripped.to_owned())
    } else {
        Ok(format!("{stripped}/$repo/os/$arch"))
    }
}

fn expand_arch_mirror(mirror: &str, repo: &str, arch: &str) -> String {
    let bytes = mirror.as_bytes();
    let mut result = String::with_capacity(mirror.len() + repo.len() + arch.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'$' {
            let tail = &mirror[index + 1..];
            let next_after = |len: usize| {
                bytes
                    .get(index + 1 + len)
                    .copied()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            };
            if tail.starts_with("repo") && !next_after(4) {
                result.push_str(repo);
                index += 5;
                continue;
            }
            if tail.starts_with("arch") && !next_after(4) {
                result.push_str(arch);
                index += 5;
                continue;
            }
        }
        let ch = mirror[index..].chars().next().unwrap();
        result.push(ch);
        index += ch.len_utf8();
    }
    result
}

pub(super) fn default_esp_masks(layout: &mut Layout) {
    let Some(esp) = layout.mounts.iter_mut().find(|mount| mount.path == "/boot") else {
        return;
    };
    if layout.partitions[esp.part].fs != "vfat" {
        return;
    }
    let mut options = esp.options.split(',');
    if options.clone().any(|option| option.starts_with("umask=")) {
        return;
    }
    let has_files = options.clone().any(|option| option.starts_with("fmask="));
    let has_dirs = options.any(|option| option.starts_with("dmask="));
    let default = match (has_files, has_dirs) {
        (false, false) => ",umask=0077",
        (false, true) => ",fmask=0077",
        (true, false) => ",dmask=0077",
        (true, true) => return,
    };
    esp.options.push_str(default);
}

pub(super) fn set_boot_options(install: &mut Value, bundle: &VerifiedBundle) -> Result<(), String> {
    let boot = bundle
        .manifest
        .boot_config()?
        .ok_or_else(|| "安装配置包缺少引导声明".to_owned())?;
    install["kernels"] = json!(boot.kernels);
    install["kernel_params"] = json!(boot.kernel_params);
    Ok(())
}

pub(super) fn requirements(
    bundle: &VerifiedBundle,
    layout: &Layout,
    boot_packages: Vec<String>,
    channel: &str,
    arch_mirror: &str,
    repository_git: bool,
) -> io::Result<(Value, BTreeSet<String>)> {
    let mut packages = boot_packages.into_iter().collect::<BTreeSet<_>>();
    packages.extend(["base".to_owned(), "archlinux-keyring".to_owned()]);
    if repository_git {
        packages.insert("git".to_owned());
    }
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
            let mut request = serde_json::from_slice::<Value>(&bundle.blobs[blob])?;
            request["account"] = json!(declaration.target_user.as_deref().unwrap_or("root"));
            rust.push(request);
        }
    }
    let mut sources = BTreeSet::from(["https://github.com/xingjianxu/dotm".to_owned()]);
    if arch_mirror.starts_with("https://") {
        sources.insert(format!(
            "{}/core.db",
            expand_arch_mirror(arch_mirror, "core", "x86_64")
        ));
    }
    sources.insert(if channel == "latest" {
        "https://raw.githubusercontent.com/xingjianxu/dotm/install-release-index/dotm-install-channel.json".to_owned()
    } else {
        "https://api.github.com/repos/xingjianxu/dotm".to_owned()
    });
    if !aur.is_empty() {
        sources.insert("https://aur.archlinux.org/".to_owned());
    }
    let mut capabilities = vec![
        format!("bundle-v{}", bundle.manifest.format_version),
        "install-apply-v1".to_owned(),
        "installed-workspace".to_owned(),
    ];
    if bundle.manifest.age_recipient.is_some() {
        capabilities.push("workspace-age-key".to_owned());
    }
    if bundle
        .manifest
        .required_capabilities
        .iter()
        .any(|capability| capability == "secret_paths")
    {
        capabilities.push("secret-paths".to_owned());
    }
    for capability in [
        BOOT_SYSTEMD_CAPABILITY,
        ACCOUNT_SUDOERS,
        DISKS_FSTAB_CAPABILITY,
        DISKS_DIRECTORIES_CAPABILITY,
    ] {
        if bundle
            .manifest
            .required_capabilities
            .iter()
            .any(|required| required == capability)
        {
            capabilities.push(capability.to_owned());
        }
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

fn rust_manifest_sources(description: &Path) -> io::Result<Vec<String>> {
    let result = Command::new("python3")
        .arg("-I")
        .arg(description.join("resources.py"))
        .arg("rust-manifests")
        .arg(description)
        .stderr(Stdio::inherit())
        .output()?;
    checked(result.status, "read Rust toolchain manifest sources")?;
    serde_json::from_slice(&result.stdout).map_err(io::Error::other)
}

pub(super) fn prepare_resources(
    description: &Path,
    stage: &Path,
    channel: &str,
    cli_mirror: Option<&str>,
    host_mirror: Option<&str>,
    requirements: &Value,
) -> io::Result<(PathBuf, String, Value, Value)> {
    // R1 consumes only requirements and the selected, verified Arch package.
    // Keep the configuration package, network settings and encrypted key out
    // of the material made available to the Arch/AUR build.
    let input = stage.join("requirements");
    DirBuilder::new().mode(0o700).create(&input)?;
    write_json(&input.join("requirements.json"), requirements)?;
    let mut resolve = bash();
    resolve
        .arg(description.join("channel.sh"))
        .args(["resolve", channel]);
    for capability in requirements["required_capabilities"].as_array().unwrap() {
        resolve.args(["--require", capability.as_str().unwrap()]);
    }
    let selected = resolve.stderr(Stdio::inherit()).output()?;
    checked(selected.status, "select and verify dotm release")?;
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
            "downloaded dotm package SHA-256 differs from release manifest",
        ));
    }
    write_json(&input.join("dotm.json"), &selected)?;
    let resources = stage.join("resources");
    let mut prepare_arch = bash();
    prepare_arch
        .env_remove("SUDO_UID")
        .env_remove("SUDO_GID")
        .arg(description.join("prepare-arch.sh"))
        .arg(&input)
        .arg(&resources)
        .stdout(Stdio::from(nix::unistd::dup(io::stderr())?))
        .stderr(Stdio::inherit());
    if let Some(mirror) = cli_mirror {
        prepare_arch.env("DOTM_ARCH_MIRROR", mirror);
    } else if std::env::var_os("DOTM_ARCH_MIRROR").is_none()
        && let Some(mirror) = host_mirror
    {
        prepare_arch.env("DOTM_ARCH_MIRROR", mirror);
    }
    prepare_arch
        .status()
        .and_then(|status| checked(status, "prepare offline Arch resources"))?;
    let result = bash()
        .args([
            "-c",
            "umask 077; source \"$1/resources.sh\"; resources_check \"$2\" \"$3\"",
            "dotm-install-resources",
        ])
        .arg(description)
        .arg(&resources)
        .arg(&input)
        .stderr(Stdio::inherit())
        .output()?;
    checked(result.status, "check offline Arch resources")?;
    let digest = String::from_utf8(result.stdout)
        .map_err(io::Error::other)?
        .trim()
        .to_owned();
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| b"0123456789abcdef".contains(&byte))
    {
        return Err(io::Error::other("离线资源清单 SHA-256 无效"));
    }
    let raw = fs::read(resources.join("manifest.json"))?;
    if format!("{:x}", Sha256::digest(&raw)) != digest {
        return Err(io::Error::other("离线资源清单的 SHA-256 校验失败"));
    }
    let manifest: Value = serde_json::from_slice(&raw)?;
    if manifest["dotm"] != selected {
        return Err(io::Error::other(
            "离线资源中的 dotm 发布包与已校验选择不一致",
        ));
    }
    Ok((resources, digest, manifest, selected))
}

pub(super) fn prepare_offline(
    description: &Path,
    stage: &Path,
    channel: &str,
    cli_mirror: Option<&str>,
    host_mirror: Option<&str>,
    requirements: &Value,
    archive: &Path,
) -> io::Result<(String, Value)> {
    let (resources, digest, manifest, selected) = prepare_resources(
        description,
        stage,
        channel,
        cli_mirror,
        host_mirror,
        requirements,
    )?;
    let result = bash()
        .args([
            "-c",
            "umask 077; source \"$1/resources.sh\"; packed=$(resources_pack \"$2\" \"$3\") && printf '%s\\n' \"$packed\"",
            "dotm-install-resources",
        ])
        .arg(description)
        .arg(&resources)
        .arg(archive)
        .stderr(Stdio::inherit())
        .output()?;
    checked(result.status, "pack offline Arch resources")?;
    let archive_file = File::open(archive)?;
    archive_file.set_permissions(fs::Permissions::from_mode(0o600))?;
    archive_file.sync_all()?;
    let packed = String::from_utf8(result.stdout)
        .map_err(io::Error::other)?
        .trim()
        .to_owned();
    if packed != digest {
        return Err(io::Error::other("已打包资源清单的 SHA-256 校验失败"));
    }
    Ok((digest, summarize_resource_sources(&manifest, &selected)?))
}

fn summarize_resource_sources(manifest: &Value, dotm: &Value) -> io::Result<Value> {
    let arch_mirror = manifest["arch_mirror"]
        .as_str()
        .ok_or_else(|| io::Error::other("资源清单缺少 arch_mirror 字段"))?;
    let arch_mirror = normalize_arch_mirror(arch_mirror).map_err(io::Error::other)?;
    let packages = manifest["packages"]
        .as_array()
        .ok_or_else(|| io::Error::other("资源清单缺少 packages 字段"))?;
    let rust = manifest["rust"]
        .as_array()
        .ok_or_else(|| io::Error::other("资源清单缺少 rust 字段"))?;
    let mut aur_sources = Vec::new();
    for package in packages {
        match package["origin"].as_str() {
            Some("official") => {
                let Some(source) = package["source"].as_str() else {
                    return Err(io::Error::other("官方软件包缺少来源地址"));
                };
                let repo = package["repository"].as_str().unwrap_or_default();
                let prefix = format!("{}/", expand_arch_mirror(&arch_mirror, repo, "x86_64"));
                if !source.starts_with(&prefix) {
                    return Err(io::Error::other("官方软件包来源地址无效"));
                }
            }
            Some("aur") => aur_sources.push(json!({
                "name": package["name"],
                "version": package["version"],
                "source": package["source"],
                "commit": package["commit"],
            })),
            _ => {}
        }
    }
    let rust_sources: Vec<_> = rust
        .iter()
        .filter(|entry| {
            entry["file"]
                .as_str()
                .is_some_and(|file| file.ends_with(".toml"))
        })
        .map(|entry| {
            json!({
                "source": entry["source"],
                "channel": entry["channel"],
                "version": entry["version"],
            })
        })
        .collect();
    let displayed_mirror = if arch_mirror.starts_with("file://") {
        "local Arch mirror"
    } else {
        arch_mirror.as_str()
    };
    Ok(json!({
        "arch_mirror": displayed_mirror,
        "aur": aur_sources,
        "rust": rust_sources,
        "dotm": {
            "version": dotm["version"],
            "pkgrel": dotm["pkgrel"],
            "git_sha": dotm["git_sha"],
            "sha256": dotm["sha256"],
            "url": dotm["url"],
        },
    }))
}

fn render(
    output: &mut impl Write,
    description: &Path,
    payload: &[&str],
    preflight: &str,
) -> io::Result<()> {
    writeln!(output, "#!/usr/bin/env bash\nset -Eeuo pipefail\numask 077")?;
    writeln!(output, "{preflight}")?;
    // A separate literal and digest for each fixed basename limit the bootstrap
    // to writing exactly those files, without a general archive extractor.
    writeln!(output, "install_payload() {{")?;
    // Keep base64 lines aligned to 57 input bytes and stream large archives.
    let mut chunk = [0; 57 * 1024];
    let mut encoded = [0; 76 * 1024];
    for name in payload {
        let mut file = File::open(description.join(name))?;
        let mut digest = Sha256::new();
        let mut remaining = io::copy(&mut file, &mut digest)?;
        let digest = digest.finalize();
        file.rewind()?;
        writeln!(
            output,
            "    install_payload_file '{name}' '{digest:x}' <<'DOTM_INSTALL_FILE' || return"
        )?;
        while remaining > 0 {
            let size = remaining.min(chunk.len() as u64) as usize;
            file.read_exact(&mut chunk[..size])?;
            let written = STANDARD
                .encode_slice(&chunk[..size], &mut encoded)
                .expect("input buffer fits base64 output");
            for line in encoded[..written].chunks(76) {
                output.write_all(line)?;
                writeln!(output)?;
            }
            remaining -= size as u64;
        }
        writeln!(output, "DOTM_INSTALL_FILE")?;
    }
    writeln!(output, "}}\ninstall_entry \"$@\"")
}

pub(super) fn lock_publication(
    workspace: &Path,
    reader: File,
    parent: &Path,
) -> io::Result<(File, Option<File>)> {
    let directory = File::open(parent)?;
    let source = reader.metadata()?;
    let destination = directory.metadata()?;
    // A workspace may also be another build's output directory. Lock by inode
    // order even when the same directory is reached through different paths.
    match (source.dev(), source.ino()).cmp(&(destination.dev(), destination.ino())) {
        Ordering::Less => {
            directory.lock()?;
            Ok((directory, Some(reader)))
        }
        Ordering::Equal => {
            drop(reader);
            Ok((dotm::secrets::workspace::lock(workspace)?, None))
        }
        Ordering::Greater => {
            drop(reader);
            directory.lock()?;
            let reader = bundle::lock_workspace_reader(workspace)?;
            Ok((directory, Some(reader)))
        }
    }
}

fn publish_outputs(
    directory: &File,
    staged: &mut TempDir,
    script: NamedTempFile,
    output: &Path,
    offline: Option<(&Path, &Path)>,
) -> io::Result<()> {
    replaceable_output(output)?;
    if let Some((archive, resources)) = offline {
        publish_pair(staged, script, output, archive, resources)?;
    } else {
        script.persist(output).map_err(|error| error.error)?;
    }
    directory.sync_all()
}

fn publish_pair(
    staged: &mut TempDir,
    script: NamedTempFile,
    output: &Path,
    archive: &Path,
    resources: &Path,
) -> io::Result<()> {
    let identity = fs::metadata(archive)?;
    let previous = if replaceable_output(resources)? {
        let previous = staged.path().join("previous-resources.tar.zst");
        // A file at the backup path prevents a directory from being moved there.
        create_staged_file(&previous)?;
        fs::rename(resources, &previous)?;
        Some(previous)
    } else {
        None
    };
    let publish_archive = || {
        if let Some(previous) = &previous {
            replaceable_output(previous)?;
        }
        rename_into_vacant_path(archive, resources)
    };
    let (error, published) = match publish_archive() {
        Ok(()) => match script.persist(output) {
            Ok(_) => return Ok(()),
            Err(error) => (error.error, Some(identity)),
        },
        Err(error) => (error, None),
    };
    if let Err(rollback) = restore_archive(resources, previous.as_deref(), published.as_ref()) {
        if let Some(previous) = previous {
            staged.disable_cleanup(true);
            return Err(io::Error::other(format!(
                "{error}; could not restore {resources:?}: {rollback}; previous archive is at {previous:?}"
            )));
        }
        return Err(io::Error::other(format!(
            "{error}; could not roll back {resources:?}: {rollback}"
        )));
    }
    Err(error)
}

fn restore_archive(
    resources: &Path,
    previous: Option<&Path>,
    published: Option<&Metadata>,
) -> io::Result<()> {
    if let Some(published) = published {
        match fs::symlink_metadata(resources) {
            Ok(current) if current.dev() == published.dev() && current.ino() == published.ino() => {
                return match previous {
                    Some(previous) => fs::rename(previous, resources),
                    None => fs::remove_file(resources),
                };
            }
            Ok(_) => {
                return Err(io::Error::other(
                    "resource archive changed during publication",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    if let Some(previous) = previous {
        rename_into_vacant_path(previous, resources)?;
    }
    Ok(())
}

fn rename_into_vacant_path(source: &Path, destination: &Path) -> io::Result<()> {
    renameat2(
        AT_FDCWD,
        source,
        AT_FDCWD,
        destination,
        RenameFlags::RENAME_NOREPLACE,
    )
    .map_err(io::Error::from)
}

pub(super) fn replaceable_output(path: &Path) -> io::Result<bool> {
    if path.as_os_str().as_bytes().ends_with(b"/") || path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("输出路径必须是常规文件或符号链接: {path:?}"),
        ));
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
        Ok(metadata) if metadata.is_file() || metadata.is_symlink() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("输出路径必须是常规文件或符号链接: {path:?}"),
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

pub(super) fn native_arch() -> io::Result<()> {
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

pub(super) fn bash() -> Command {
    let mut command = Command::new("bash");
    command.env_remove("BASH_ENV").env_remove("ENV");
    command
}

pub(super) fn checked(status: std::process::ExitStatus, operation: &str) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{operation} failed ({status})")))
    }
}

fn download(url: &str, output: &Path) -> io::Result<()> {
    let output = create_staged_file(output)?;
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
        ])
        .stdout(output)
        .arg("--")
        .arg(url)
        .status()
        .and_then(|status| checked(status, "download verified installation material"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_script_publication_rolls_back_archive() {
        for had_previous in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let mut staged = tempfile::tempdir_in(directory.path()).unwrap();
            let script = NamedTempFile::new_in(staged.path()).unwrap();
            let archive = staged.path().join("resources.tar.zst");
            fs::write(&archive, b"new archive").unwrap();
            let output = directory.path().join("install.sh");
            let resources = directory.path().join("install.tar.zst");
            if had_previous {
                fs::write(&resources, b"previous archive").unwrap();
            }

            // Simulate a directory appearing after the output type check.
            fs::create_dir(&output).unwrap();
            assert!(publish_pair(&mut staged, script, &output, &archive, &resources).is_err());

            assert!(output.is_dir());
            if had_previous {
                assert_eq!(fs::read(&resources).unwrap(), b"previous archive");
            } else {
                assert!(!resources.exists());
            }
        }
    }

    #[test]
    fn replaceable_output_rejects_trailing_slash_and_missing_file_name() {
        for invalid in ["nonexistent/", "nested/nonexistent/", "", ".", "..", "/"] {
            let error = replaceable_output(Path::new(invalid))
                .expect_err(&format!("expected {invalid:?} to be rejected"));
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(
                error
                    .to_string()
                    .contains("输出路径必须是常规文件或符号链接"),
                "{error}"
            );
        }
    }

    #[test]
    fn check_resource_conflicts_detects_systemd_unit_environment_drop_in() {
        let workspace = tempfile::tempdir().unwrap();
        let hosts = workspace.path().join("hosts");
        fs::create_dir(&hosts).unwrap();
        fs::write(
            hosts.join("lab.rb"),
            concat!(
                "disks do\n",
                "  disk :system, device: :runtime, preset: :gpt_btrfs\n",
                "end\n",
                "systemd.env 'systemd-repart.service', { 'FOO' => 'bar' }\n",
            ),
        )
        .unwrap();

        let mut scripts = ScriptSources::default();
        let evaluated =
            match disk_cli::evaluate_layout(workspace.path(), "lab", Some(DSL), &mut scripts) {
                Ok(evaluated) => evaluated,
                Err(DiskError::Configuration { message, .. }) => {
                    panic!("layout config error: {message}")
                }
                Err(DiskError::Io(error)) => panic!("layout io error: {error}"),
            };
        let mut built =
            bundle::encode_installation(workspace.path(), "lab", &evaluated.disks).unwrap();
        let extra_owned = &[(
            "/etc/systemd/system/systemd-repart.service.d/",
            "systemd-repart image ordering drop-in",
        )];

        let error = check_resource_conflicts(
            &built.verified,
            &evaluated.layout,
            &[],
            evaluated.layout_source.as_deref().unwrap(),
            extra_owned,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("installation path conflict"), "{error}");
        assert!(
            error.contains("/etc/systemd/system/systemd-repart.service.d/60-dotm-environment.conf"),
            "{error}"
        );

        let index = built
            .verified
            .manifest
            .declarations
            .iter()
            .position(|item| item.kind == "systemd_unit")
            .unwrap();

        // User-scoped environment does not write to /etc/systemd/system/.
        built.verified.manifest.declarations[index]
            .attributes
            .insert("scope".to_owned(), json!("user"));
        check_resource_conflicts(
            &built.verified,
            &evaluated.layout,
            &[],
            evaluated.layout_source.as_deref().unwrap(),
            extra_owned,
        )
        .unwrap();

        // System-scoped systemd_unit with environment on a managed mount unit conflicts too.
        built.verified.manifest.declarations[index]
            .attributes
            .insert("scope".to_owned(), json!("system"));
        built.verified.manifest.declarations[index].arguments = vec![json!("home.mount")];
        let mount_error = check_resource_conflicts(
            &built.verified,
            &evaluated.layout,
            &[],
            evaluated.layout_source.as_deref().unwrap(),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(
            mount_error.contains("installation path conflict"),
            "{mount_error}"
        );
        assert!(
            mount_error.contains("/etc/systemd/system/home.mount.d/60-dotm-environment.conf"),
            "{mount_error}"
        );

        built.verified.manifest.declarations[index]
            .attributes
            .insert("enabled".to_owned(), json!(false));
        built.verified.manifest.declarations[index].arguments =
            vec![json!("dotm-disk-directories.service")];
        let protected_unit = (
            "/etc/systemd/system/dotm-disk-directories.service",
            "image disk directory initialization",
        );
        let service_error = check_resource_conflicts(
            &built.verified,
            &evaluated.layout,
            &[],
            evaluated.layout_source.as_deref().unwrap(),
            &[protected_unit],
        )
        .unwrap_err()
        .to_string();
        assert!(service_error.contains(protected_unit.0), "{service_error}");
        built.verified.manifest.declarations[index]
            .attributes
            .remove("enabled");

        // System-scoped systemd_unit without environment does not conflict.
        built.verified.manifest.declarations[index]
            .attributes
            .remove("environment");
        built.verified.manifest.declarations[index].arguments =
            vec![json!("systemd-repart.service")];
        check_resource_conflicts(
            &built.verified,
            &evaluated.layout,
            &[],
            evaluated.layout_source.as_deref().unwrap(),
            extra_owned,
        )
        .unwrap();
    }
}
