use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use dotm::bundle::{self, BlobData, BlobFragment, VerifiedBundle};
use dotm::daemon::Client;
use dotm::daemon::protocol::{
    BuildImageIdentitySource, BuildImageRequest, MAX_BUILD_IMAGE_BUNDLE_BYTES,
    MAX_BUILD_IMAGE_HEADER_BYTES, MAX_BUILD_IMAGE_IDENTITY_BYTES,
    MAX_BUILD_IMAGE_INITIAL_PASSWORD_BYTES, MAX_BUILD_IMAGE_REPOSITORY_BYTES, MAX_REQUEST_BYTES,
};
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};
use nix::sys::statfs::{TMPFS_MAGIC, statfs};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::{Builder, TempDir};
use zeroize::Zeroizing;

use super::BuildImageArgs;
use super::generate::{
    DEFAULT_ARCH_MIRROR, DSL, MODULES, REPOSITORY_ARCHIVE, SYSTEM_UNIT_ROOTS, bash, boot_query,
    check_inputs, check_repository_inputs, check_resource_conflicts, checked, create_staged_file,
    default_esp_masks, file_sha256, installation_layout_json, lock_publication, native_arch,
    normalize_arch_mirror, prepare_resources, recheck_evaluators, recheck_repository,
    record_repository, replaceable_output, report_bundle_error, repository_identity, requirements,
    secret_blobs, set_boot_options, validate_repository, write_json,
};
use super::repository::RepositoryPayload;
use crate::disk_cli::{self, DiskError, Layout, ScriptSources};
use crate::runtime::RuntimeContext;

const BUILD_IMAGE_PY: &str = "src/install_cli/build_image.py";
const DISK_DIRECTORIES_UNIT: &str = "dotm-disk-directories.service";
const EXTRA_OWNED: &[(&str, &str)] = &[
    ("/etc/repart.d/", "systemd-repart image configuration"),
    (
        "/etc/systemd/system/systemd-repart.service.d/",
        "systemd-repart image ordering drop-in",
    ),
];
const IDENTITY_WARNING: &str = "提示：生成的裸盘镜像将包含明文工作区 age 私钥（/etc/dotm/.current/age.txt，root:root 0600），镜像文件权限将设为 0600，请妥善保管";

static SERVE_TERMINATED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_serve_signal(_signal: std::ffi::c_int) {
    SERVE_TERMINATED.store(true, Ordering::SeqCst);
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildImagePayloadHeader {
    layout: Layout,
    install: Value,
    rust_toolchains: Vec<Value>,
    bundle_len: u64,
    repository_len: u64,
    identity_len: u64,
    initial_password_len: u64,
}

enum ExecutionMode {
    LocalRoot,
    Daemon(Client),
}

pub(super) fn run(options: BuildImageArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let (workspace, _) = match crate::prepare_build(false, ctx) {
        Ok(result) => result,
        Err(error) => return crate::handle_config(Err(error), ctx.color),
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
        crate::output::eprint_error(ctx.color, format!("安装主机名 {host:?} 无效"));
        return Ok(2);
    }
    let cli_mirror = match mirror {
        Some(value) => match normalize_arch_mirror(&value) {
            Ok(normalized) => Some(normalized),
            Err(message) => {
                crate::output::eprint_error(ctx.color, message);
                return Ok(2);
            }
        },
        None => match std::env::var("DOTM_ARCH_MIRROR") {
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
    };
    let default_output = format!("install-{host}.raw");
    let output = output
        .as_deref()
        .unwrap_or_else(|| Path::new(&default_output));
    replaceable_output(output)?;
    if let Err(error) = native_arch() {
        let message = error.to_string().replace(
            "--offline requires a native Arch Linux x86_64 management machine",
            "installer image build 需要在原生 Arch Linux x86_64 管理机上运行",
        );
        crate::output::eprint_error(ctx.color, message);
        return Ok(1);
    }
    let mode = if nix::unistd::geteuid().is_root() {
        ExecutionMode::LocalRoot
    } else if let Some(client) = Client::connect()? {
        ExecutionMode::Daemon(client)
    } else {
        crate::output::eprint_error(
            ctx.color,
            "installer image build 需要 root 权限，或启用 dotm.socket 并将当前账号加入 dotm 组（也可使用 sudo 运行）",
        );
        return Ok(1);
    };
    let parent = fs::canonicalize(
        output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(".")),
    )?;
    let staged = Builder::new()
        .prefix(".dotm-image-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)?;
    let image_staged = staged.path().join("image.raw");
    let repository_archive = staged.path().join(REPOSITORY_ARCHIVE);
    let excluded = [
        parent.join(output.file_name().unwrap()),
        staged.path().to_owned(),
    ];
    let private_identity = repository_identity(identity.as_deref());
    let repository = RepositoryPayload::capture(
        &workspace,
        &repository_archive,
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
    if identity.is_some() && built.verified.manifest.age_recipient.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--identity requires a workspace public key",
        ));
    }
    let secrets = secret_blobs(&built.verified);
    install["secret_blobs"] = json!(secrets);

    let (summary, image_sha) = match mode {
        ExecutionMode::LocalRoot => {
            let secret_stage = create_sensitive_tempdir()?;
            let description = secret_stage.path().join("description");
            DirBuilder::new().mode(0o700).create(&description)?;
            stage_description(
                &description,
                &mut scripts,
                layout,
                &install,
                &built.verified,
                &built.bytes,
            )?;
            copy_repository(&repository_archive, &description)?;
            let boot_packages = validate_description(
                &description,
                &built.verified,
                layout,
                evaluated.layout_source.as_deref().unwrap(),
            )?;

            let embedded_key = if let Some(recipient) = &built.verified.manifest.age_recipient {
                if no_identities {
                    if !secrets.is_empty() {
                        crate::output::eprint_error(
                            ctx.color,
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
                            format!(
                                "无法读取工作区私钥: {error}；如无敏感项可加上 --no-identities"
                            ),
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
                crate::output::eprint_warning(ctx.color, IDENTITY_WARNING);
            }

            let channel = install["dotm_channel"].as_str().expect("install channel");
            let (requirements, _sources) = requirements(
                &built.verified,
                layout,
                boot_packages,
                &built.rust_toolchains,
                channel,
                &arch_mirror,
                repository.git,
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

            let summary = run_build_image_script(&description, &resources_dir, &image_staged)?;
            fs::set_permissions(&image_staged, fs::Permissions::from_mode(0o600))?;
            let image_sha = file_sha256(&image_staged)?;
            (summary, image_sha)
        }
        ExecutionMode::Daemon(client) => {
            let client_stage = Builder::new()
                .prefix(".dotm-image-client-")
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()?;
            let description = client_stage.path().join("description");
            DirBuilder::new().mode(0o700).create(&description)?;
            stage_description(
                &description,
                &mut scripts,
                layout,
                &install,
                &built.verified,
                &built.bytes,
            )?;
            copy_repository(&repository_archive, &description)?;
            let _boot_packages = validate_description(
                &description,
                &built.verified,
                layout,
                evaluated.layout_source.as_deref().unwrap(),
            )?;

            let (identity_source, identity_bytes) = if let Some(recipient) =
                &built.verified.manifest.age_recipient
            {
                if no_identities {
                    if !secrets.is_empty() {
                        crate::output::eprint_error(
                            ctx.color,
                            "当前主机配置引用了敏感密文，构建镜像需要工作区私钥以完成配置应用；请移除 --no-identities",
                        );
                        return Ok(1);
                    }
                    (BuildImageIdentitySource::None, None)
                } else if let Some(identity_path) = identity.as_deref() {
                    let raw = dotm::secrets::management::read_for_image(
                        &workspace,
                        recipient,
                        Some(identity_path),
                    )
                    .map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "无法读取工作区私钥: {error}；如无敏感项可加上 --no-identities"
                            ),
                        )
                    })?;
                    (BuildImageIdentitySource::ProvidedInStream, Some(raw))
                } else {
                    (BuildImageIdentitySource::System, None)
                }
            } else {
                (BuildImageIdentitySource::None, None)
            };

            if identity_source != BuildImageIdentitySource::None {
                crate::output::eprint_warning(ctx.color, IDENTITY_WARNING);
            }

            let initial_password_bytes = collect_initial_password_if_needed(&description)?;
            let channel = install["dotm_channel"]
                .as_str()
                .expect("install channel")
                .to_owned();
            let request = BuildImageRequest {
                host: host.to_owned(),
                channel,
                cli_mirror: cli_mirror.clone(),
                host_mirror: host_mirror.clone(),
                bundle_sha256: bundle_sha.to_owned(),
                age_recipient: built.verified.manifest.age_recipient.clone(),
                identity_source,
                has_initial_password: initial_password_bytes.is_some(),
            };
            let header = BuildImagePayloadHeader {
                layout: clone_layout(layout)?,
                install: install.clone(),
                rust_toolchains: built.rust_toolchains.clone(),
                bundle_len: built.bytes.len() as u64,
                repository_len: fs::metadata(&repository_archive)?.len(),
                identity_len: identity_bytes.as_ref().map_or(0, |raw| raw.len() as u64),
                initial_password_len: initial_password_bytes
                    .as_ref()
                    .map_or(0, |raw| raw.len() as u64),
            };
            if header.bundle_len > MAX_BUILD_IMAGE_BUNDLE_BYTES as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "build-image bundle exceeds size limit",
                ));
            }
            if header.identity_len > MAX_BUILD_IMAGE_IDENTITY_BYTES as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "build-image identity exceeds size limit",
                ));
            }
            if header.initial_password_len > MAX_BUILD_IMAGE_INITIAL_PASSWORD_BYTES as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "build-image initial password exceeds size limit",
                ));
            }
            let header_bytes = serde_json::to_vec(&header).map_err(io::Error::other)?;
            let header_len: u32 = header_bytes.len().try_into().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "build-image payload header exceeds size limit",
                )
            })?;
            if header_len as usize > MAX_BUILD_IMAGE_HEADER_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "build-image payload header exceeds size limit",
                ));
            }
            drop(client_stage);

            let identity_slice: Zeroizing<Vec<u8>> =
                identity_bytes.unwrap_or_else(|| Zeroizing::new(Vec::new()));
            let password_slice: Zeroizing<Vec<u8>> =
                initial_password_bytes.unwrap_or_else(|| Zeroizing::new(Vec::new()));
            let payload = Cursor::new(header_len.to_be_bytes())
                .chain(Cursor::new(header_bytes))
                .chain(Cursor::new(built.bytes.as_slice()))
                .chain(File::open(&repository_archive)?)
                .chain(Cursor::new(identity_slice.as_slice()))
                .chain(Cursor::new(password_slice.as_slice()));

            let (ready, mut remote_image) =
                client.build_image(request, payload, io::stderr().lock())?;
            let (copied, image_sha) = copy_with_sha256(&mut remote_image, &image_staged)?;
            if copied != ready.size_bytes || image_sha != ready.sha256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "接收到的裸盘镜像大小或 SHA-256 与服务端摘要不一致",
                ));
            }
            (ready.summary, image_sha)
        }
    };

    {
        let (directory, _reader) = lock_publication(&workspace, reader, &parent)?;
        check_inputs(&workspace, &built, &evaluated)?;
        recheck_evaluators(&workspace, host, &built, &evaluated, &mut scripts)?;
        scripts.check_current()?;
        recheck_repository(
            &repository,
            &workspace,
            &repository_archive,
            &excluded,
            private_identity.as_deref(),
        )?;
        fs::File::open(&image_staged)?.sync_all()?;
        publish_image(&staged, &image_staged, output)?;
        directory.sync_all()?;
    }

    let ui = crate::output::Output::new(ctx.color, false);
    let mut stdout = io::stdout().lock();
    writeln!(
        stdout,
        "{}",
        format_summary(&ui, output, &image_sha, &summary),
    )?;
    Ok(0)
}

fn format_summary(
    ui: &crate::output::Output,
    output: &Path,
    image_sha: &str,
    summary: &Value,
) -> String {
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
    let shell_output = if display_output
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-/".contains(&byte))
    {
        display_output.clone()
    } else {
        disk_cli::shell_display(OsStr::new(&display_output))
    };
    format!(
        "{ok} 已生成 {display_output}\n  {sha_label}  {image_sha}\n  {size_label}  {total_mib} MiB\n  {repart_label}  {repart_files}\n  写入磁盘  dd if={shell_output} of=/dev/<目标盘> bs=4M status=progress conv=fsync\n  远程写入  dotm installer image write {shell_output} --ssh <目标> --device /dev/<目标盘>",
    )
}

pub(super) fn serve(output: &Path) -> io::Result<u8> {
    if !nix::unistd::geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dotm __build-image requires root privileges",
        ));
    }
    native_arch()?;
    install_serve_signal_handlers()?;

    let mut stdin = io::stdin().lock();
    let request_bytes = read_length_prefixed(&mut stdin, MAX_REQUEST_BYTES, "build-image request")?;
    let request: BuildImageRequest = serde_json::from_slice(&request_bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if !super::valid_host_name(&request.host) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("安装主机名 {:?} 无效", request.host),
        ));
    }
    let cli_mirror = match request.cli_mirror.as_deref() {
        Some(value) => Some(
            normalize_arch_mirror(value)
                .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?,
        ),
        None => None,
    };
    let host_mirror = match request.host_mirror.as_deref() {
        Some(value) => Some(
            normalize_arch_mirror(value)
                .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?,
        ),
        None => None,
    };

    let header_bytes = read_length_prefixed(
        &mut stdin,
        MAX_BUILD_IMAGE_HEADER_BYTES,
        "build-image payload header",
    )?;
    let header: BuildImagePayloadHeader = serde_json::from_slice(&header_bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if header.bundle_len > MAX_BUILD_IMAGE_BUNDLE_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image bundle exceeds size limit",
        ));
    }
    if !(1..=MAX_BUILD_IMAGE_REPOSITORY_BYTES).contains(&header.repository_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image repository payload is missing or exceeds the size limit",
        ));
    }
    if header.identity_len > MAX_BUILD_IMAGE_IDENTITY_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image identity exceeds size limit",
        ));
    }
    if header.initial_password_len > MAX_BUILD_IMAGE_INITIAL_PASSWORD_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image initial password exceeds size limit",
        ));
    }
    if (request.identity_source == BuildImageIdentitySource::ProvidedInStream)
        != (header.identity_len > 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image identity length does not match identity_source",
        ));
    }
    if request.has_initial_password != (header.initial_password_len > 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image initial password length does not match request",
        ));
    }

    let mut bundle_bytes = vec![0u8; header.bundle_len as usize];
    stdin.read_exact(&mut bundle_bytes)?;
    let secret_stage = create_sensitive_tempdir()?;
    let description = secret_stage.path().join("description");
    DirBuilder::new().mode(0o700).create(&description)?;
    let mut repository_file = create_staged_file(&description.join(REPOSITORY_ARCHIVE))?;
    if io::copy(
        &mut stdin.by_ref().take(header.repository_len),
        &mut repository_file,
    )? != header.repository_len
    {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete build-image repository payload",
        ));
    }
    drop(repository_file);
    let mut identity_bytes = Zeroizing::new(vec![0u8; header.identity_len as usize]);
    if !identity_bytes.is_empty() {
        stdin.read_exact(&mut identity_bytes)?;
    }
    let mut initial_password_bytes =
        Zeroizing::new(vec![0u8; header.initial_password_len as usize]);
    if !initial_password_bytes.is_empty() {
        stdin.read_exact(&mut initial_password_bytes)?;
    }
    let mut trailing = [0u8; 1];
    if stdin.read(&mut trailing)? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected trailing bytes in build-image payload",
        ));
    }

    let verified = match bundle::read_verified(&bundle_bytes, &request.bundle_sha256) {
        Ok(verified) => verified,
        Err(error) => return report_bundle_error(error, crate::output::Color::Auto),
    };
    if verified.manifest.host != request.host {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image request host does not match bundle manifest",
        ));
    }
    if verified.manifest.age_recipient != request.age_recipient {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image request age_recipient does not match bundle manifest",
        ));
    }

    let stage_dir = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "build-image stage output must reside inside a directory",
            )
        })?;
    let mut layout = header.layout;
    default_esp_masks(&mut layout);
    let mut install = header.install;
    if !install.is_object() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "build-image install metadata must be a JSON object",
        ));
    }
    if let Err(message) = set_boot_options(&mut install, &verified) {
        crate::output::eprint_error(crate::output::Color::Auto, message);
        return Ok(2);
    }
    let arch_mirror = cli_mirror
        .as_deref()
        .or(host_mirror.as_deref())
        .unwrap_or(DEFAULT_ARCH_MIRROR)
        .to_owned();
    let secrets = secret_blobs(&verified);
    install["schema"] = json!(1);
    install["host"] = json!(&request.host);
    install["arch_mirror"] = json!(&arch_mirror);
    install["bundle_sha256"] = json!(verified.sha256());
    install["age_recipient"] = json!(&verified.manifest.age_recipient);
    install["secret_blobs"] = json!(secrets);
    install["dotm_channel"] = json!(&request.channel);

    let mut scripts = ScriptSources::default();
    stage_description(
        &description,
        &mut scripts,
        &layout,
        &install,
        &verified,
        &bundle_bytes,
    )?;
    let boot_packages =
        validate_description(&description, &verified, &layout, "disk layout declaration")?;

    match request.identity_source {
        BuildImageIdentitySource::None => {
            if !secrets.is_empty() {
                crate::output::eprint_error(
                    crate::output::Color::Auto,
                    "当前主机配置引用了敏感密文，构建镜像需要工作区私钥以完成配置应用；请移除 --no-identities",
                );
                return Ok(1);
            }
        }
        BuildImageIdentitySource::System => {
            let recipient = verified.manifest.age_recipient.as_deref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "build-image requested system identity without workspace public key",
                )
            })?;
            let raw = dotm::secrets::load_system_identity_bytes().map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("无法读取系统私钥: {error}；如无敏感项可加上 --no-identities"),
                )
            })?;
            let parsed = dotm::secrets::read_identity(&raw)?;
            if parsed.recipient != recipient {
                return Err(io::Error::other("系统私钥与 keys/dotm.pub 不匹配"));
            }
            create_staged_file(&description.join("identity.txt"))?.write_all(&raw)?;
            decrypt_secret_blobs(&description, &verified, &raw)?;
        }
        BuildImageIdentitySource::ProvidedInStream => {
            let recipient = verified.manifest.age_recipient.as_deref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "build-image provided identity without workspace public key",
                )
            })?;
            let parsed = dotm::secrets::read_identity(&identity_bytes)?;
            if parsed.recipient != recipient {
                return Err(io::Error::other("提供的私钥与 keys/dotm.pub 不匹配"));
            }
            create_staged_file(&description.join("identity.txt"))?.write_all(&identity_bytes)?;
            decrypt_secret_blobs(&description, &verified, &identity_bytes)?;
        }
    }

    if request.has_initial_password {
        create_staged_file(&description.join("initial-password"))?
            .write_all(&initial_password_bytes)?;
    }

    if SERVE_TERMINATED.load(Ordering::Acquire) {
        return Ok(143);
    }

    let (requirements, _sources) = requirements(
        &verified,
        &layout,
        boot_packages,
        &header.rust_toolchains,
        &request.channel,
        &arch_mirror,
        install["repository_git"].as_bool().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid build-image repository type",
            )
        })?,
    )?;
    write_json(&description.join("requirements.json"), &requirements)?;

    let (resources_dir, _manifest_sha, _manifest, _selected) = prepare_resources(
        &description,
        stage_dir,
        &request.channel,
        cli_mirror.as_deref(),
        host_mirror.as_deref(),
        &requirements,
    )?;

    if SERVE_TERMINATED.load(Ordering::Acquire) {
        return Ok(143);
    }

    let summary = run_build_image_script(&description, &resources_dir, output)?;
    if SERVE_TERMINATED.load(Ordering::Acquire) {
        return Ok(143);
    }
    fs::set_permissions(output, fs::Permissions::from_mode(0o600))?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &summary).map_err(io::Error::other)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(0)
}

fn install_serve_signal_handlers() -> io::Result<()> {
    SERVE_TERMINATED.store(false, Ordering::SeqCst);
    let action = SigAction::new(
        SigHandler::Handler(handle_serve_signal),
        SaFlags::empty(),
        SigSet::empty(),
    );
    for signal in [Signal::SIGTERM, Signal::SIGHUP] {
        // SAFETY: `handle_serve_signal` only performs an async-signal-safe atomic store.
        unsafe { sigaction(signal, &action) }.map_err(io::Error::from)?;
    }
    Ok(())
}

fn stage_description(
    description: &Path,
    scripts: &mut ScriptSources,
    layout: &Layout,
    install: &Value,
    verified: &VerifiedBundle,
    bundle_bytes: &[u8],
) -> io::Result<()> {
    for (name, path) in MODULES {
        let source = scripts.read(path)?;
        create_staged_file(&description.join(name))?.write_all(source.as_bytes())?;
    }
    create_staged_file(&description.join("build_image.py"))?
        .write_all(scripts.read(BUILD_IMAGE_PY)?.as_bytes())?;

    let layout_json = installation_layout_json(layout, verified)?;
    write_json(&description.join("layout.json"), &layout_json)?;
    write_json(&description.join("install.json"), install)?;
    create_staged_file(&description.join("bundle.tar.zst"))?.write_all(bundle_bytes)?;
    Ok(())
}

fn copy_repository(archive: &Path, description: &Path) -> io::Result<()> {
    let mut source = File::open(archive)?;
    let mut destination = create_staged_file(&description.join(REPOSITORY_ARCHIVE))?;
    io::copy(&mut source, &mut destination)?;
    Ok(())
}

fn validate_description(
    description: &Path,
    verified: &VerifiedBundle,
    layout: &Layout,
    layout_source: &str,
) -> io::Result<Vec<String>> {
    validate_repository(description)?;
    checked(
        std::process::Command::new("python3")
            .arg("-I")
            .arg(description.join("mounts.py"))
            .arg("layout")
            .arg(description.join("layout.json"))
            .stdout(Stdio::from(nix::unistd::dup(io::stderr())?))
            .status()?,
        "validate installation mount layout",
    )?;
    let plan_output = std::process::Command::new("python3")
        .arg("-I")
        .arg(description.join("build_image.py"))
        .arg("plan")
        .arg(description)
        .stderr(Stdio::inherit())
        .output()?;
    checked(plan_output.status, "validate raw disk image layout")?;

    let boot_packages = boot_query(description, "boot_packages")?;
    let protected_paths = boot_query(description, "boot_paths")?;
    let pending_directory_mounts = deferred_directory_mounts(verified, layout)?;
    let mut unit_paths = Vec::new();
    if pending_directory_mounts {
        for root in SYSTEM_UNIT_ROOTS {
            unit_paths.push(format!("{root}/{DISK_DIRECTORIES_UNIT}"));
            unit_paths.push(format!("{root}/{DISK_DIRECTORIES_UNIT}.d/"));
        }
        unit_paths.push(format!(
            "/etc/systemd/system/multi-user.target.wants/{DISK_DIRECTORIES_UNIT}"
        ));
    }
    let owned: Vec<_> = EXTRA_OWNED
        .iter()
        .copied()
        .chain(
            unit_paths
                .iter()
                .map(|path| (path.as_str(), "image disk directory initialization")),
        )
        .collect();
    check_resource_conflicts(verified, layout, &protected_paths, layout_source, &owned)?;
    Ok(boot_packages)
}

fn deferred_directory_mounts(bundle: &VerifiedBundle, layout: &Layout) -> io::Result<bool> {
    let disks = bundle.manifest.disks_config().map_err(io::Error::other)?;
    Ok(disks.is_some_and(|config| {
        config
            .disks
            .iter()
            .flat_map(|disk| &disk.partitions)
            .flat_map(|partition| &partition.mounts)
            .any(|mount| {
                !mount.directories.is_empty()
                    && mount.path.as_deref().is_some_and(|path| {
                        layout.mounts.iter().any(|image_mount| {
                            image_mount.path == path && layout.partitions[image_mount.part].num > 2
                        })
                    })
            })
    }))
}

fn collect_initial_password_if_needed(
    description: &Path,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let output = std::process::Command::new("python3")
        .arg("-I")
        .arg(description.join("installer.py"))
        .arg("login-plan")
        .arg(description)
        .stderr(Stdio::inherit())
        .output()?;
    checked(output.status, "determine console login account")?;
    let text = String::from_utf8(output.stdout).map_err(io::Error::other)?;
    let mut parts = text.split_whitespace();
    let (Some(account), Some(mode), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid login-plan output",
        ));
    };
    if mode != "initial" {
        return Ok(None);
    }
    let status = std::process::Command::new("python3")
        .arg("-I")
        .arg(description.join("installer.py"))
        .arg("password")
        .arg(description)
        .arg(account)
        .status()?;
    checked(status, "set initial console password")?;
    let pw_path = description.join("initial-password");
    let data = Zeroizing::new(fs::read(&pw_path)?);
    let _ = fs::remove_file(&pw_path);
    Ok(Some(data))
}

fn run_build_image_script(
    description: &Path,
    resources_dir: &Path,
    image_path: &Path,
) -> io::Result<Value> {
    let build_output = bash()
        .args([
            "-c",
            "unshare --mount --propagation private -- python3 -I \"$1/build_image.py\" build \"$1\" \"$2\" \"$3\"",
            "dotm-image-build",
        ])
        .arg(description)
        .arg(resources_dir)
        .arg(image_path)
        .stderr(Stdio::inherit())
        .output()?;
    checked(build_output.status, "build raw disk image")?;
    serde_json::from_slice(&build_output.stdout).map_err(io::Error::other)
}

fn read_length_prefixed(reader: &mut impl Read, limit: usize, label: &str) -> io::Result<Vec<u8>> {
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes)?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} exceeds size limit"),
        ));
    }
    let mut bytes = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut bytes)?;
    }
    Ok(bytes)
}

fn copy_with_sha256(reader: &mut File, destination: &Path) -> io::Result<(u64, String)> {
    if !reader.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "服务端返回的裸盘镜像不是普通文件",
        ));
    }
    reader.seek(SeekFrom::Start(0))?;
    let mut output = create_staged_file(destination)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut total = 0u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                output.write_all(&buffer[..count])?;
                digest.update(&buffer[..count]);
                total += count as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    output.flush()?;
    Ok((total, format!("{:x}", digest.finalize())))
}

fn clone_layout(layout: &Layout) -> io::Result<Layout> {
    serde_json::from_value(serde_json::to_value(layout)?).map_err(io::Error::other)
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
                "-B",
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

    #[test]
    fn format_summary_includes_local_and_remote_write_commands() {
        let ui = crate::output::Output::new(crate::output::Color::Never, false);
        let summary = serde_json::json!({
            "total_mib": 2048,
            "repart_files": ["20-root.conf", "30-home.conf"],
        });
        let text = format_summary(&ui, Path::new("ros lab.raw"), "deadbeef", &summary);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], "✓ 已生成 ros lab.raw");
        assert_eq!(
            lines[4],
            "  写入磁盘  dd if='ros lab.raw' of=/dev/<目标盘> bs=4M status=progress conv=fsync"
        );
        assert_eq!(
            lines[5],
            "  远程写入  dotm installer image write 'ros lab.raw' --ssh <目标> --device /dev/<目标盘>"
        );
    }
}
