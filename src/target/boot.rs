use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::bundle::{BootConfig, VerifiedBundle};
use crate::state::ManagedResources;

use super::resolve::ResolvedResource;
use super::{DesiredKind, DesiredResource, Issue, Plan, ResourceKind, Source};

const MAX_KERNEL_CMDLINE_BYTES: usize = 2047;
const BINDING: &str = "/var/lib/dotm/boot-binding.json";
const ESP: &str = "/boot";
const LOADER: &str = "/boot/EFI/systemd/systemd-bootx64.efi";
const DEFAULT: &str = "/boot/loader/loader.conf";
const LOADER_DIRS: [&str; 2] = ["/boot/loader", "/boot/loader/entries"];
const KERNELS: [&str; 4] = ["linux", "linux-lts", "linux-zen", "linux-hardened"];

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    schema: u32,
    root_uuid: String,
    root_subvol: String,
    esp_uuid: String,
    esp_partuuid: String,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Mount {
    target: String,
    fstype: String,
    fsroot: String,
    id: u64,
    uuid: Option<String>,
    partuuid: Option<String>,
    #[serde(rename = "vfs-options")]
    vfs_options: String,
    #[serde(rename = "fs-options")]
    fs_options: Option<String>,
}

#[derive(Debug)]
pub(crate) struct BootPlan {
    binding: Binding,
    root_id: u64,
    esp_id: u64,
    kernels: Vec<String>,
    source: Source,
}

impl BootPlan {
    fn new(config: &BootConfig<'_>, source: Source, installing: bool) -> io::Result<Self> {
        let binding = read_binding()?;
        let (root_id, esp_id) = verify_mounts(&binding, installing)?;
        let plan = Self {
            binding,
            root_id,
            esp_id,
            kernels: config.kernels.iter().map(ToString::to_string).collect(),
            source,
        };
        if !installing {
            require_artifact(Path::new(LOADER), esp_id)?;
        }
        Ok(plan)
    }

    pub(crate) fn verify(&self, installing: bool, check_images: bool) -> Result<(), Issue> {
        let check = || {
            let binding = read_binding()?;
            if binding != self.binding
                || verify_mounts(&binding, installing)? != (self.root_id, self.esp_id)
            {
                return Err(invalid(
                    "boot mount or installation binding changed during apply",
                ));
            }
            if !installing {
                require_artifact(Path::new(LOADER), self.esp_id)?;
            }
            if check_images {
                for kernel in &self.kernels {
                    verify_kernel(kernel, self.esp_id)?;
                    verify_initramfs(kernel, self.esp_id)?;
                }
            }
            Ok(())
        };
        check().map_err(|error| boot_issue(ESP, &self.source, error))
    }

    pub(super) fn contains(&self, path: &Path) -> bool {
        LOADER_DIRS.into_iter().any(|dir| path == Path::new(dir))
            || path == Path::new(DEFAULT)
            || self.kernels.iter().any(|kernel| entry_path(kernel) == path)
    }

    pub(super) fn mount_id(&self) -> u64 {
        self.esp_id
    }

    fn files(&self, params: &[&str]) -> io::Result<Vec<(PathBuf, Vec<u8>)>> {
        let mut command_line = format!("root=UUID={}", self.binding.root_uuid);
        if !self.binding.root_subvol.is_empty() {
            command_line.push_str(" rootflags=subvol=");
            command_line.push_str(&self.binding.root_subvol);
        }
        command_line.push_str(" rw");
        for param in params {
            command_line.push(' ');
            command_line.push_str(param);
        }
        if command_line.len() > MAX_KERNEL_CMDLINE_BYTES {
            return Err(invalid(format!(
                "kernel command line exceeds {MAX_KERNEL_CMDLINE_BYTES} bytes"
            )));
        }
        let mut files = Vec::new();
        for kernel in &self.kernels {
            let title = if kernel == "linux" {
                "Arch Linux".to_owned()
            } else {
                format!("Arch Linux ({kernel})")
            };
            files.push((
                entry_path(kernel),
                format!(
                    "title   {title}\nlinux   /vmlinuz-{kernel}\ninitrd  /initramfs-{kernel}.img\noptions {command_line}\n"
                )
                .into_bytes(),
            ));
        }
        let default = entry_path(&self.kernels[0]);
        let default = default.file_name().expect("entry has a file name");
        files.push((
            DEFAULT.into(),
            loader_conf(default.to_str().expect("ASCII entry name"), self.esp_id)?.into_bytes(),
        ));
        Ok(files)
    }
}

pub(super) fn resources(
    bundle: &VerifiedBundle,
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    managed: Option<&ManagedResources>,
    report: &mut Plan,
) {
    let config = match bundle.manifest.boot_config() {
        Ok(Some(config)) => config,
        Ok(None) => return,
        Err(error) => {
            report.errors.push(Issue::message(error));
            return;
        }
    };
    let source = Source {
        path: config.source.path.clone(),
        line: config.source.line,
        feature_calls: Vec::new(),
        module_origin: None,
        content_origin: None,
    };
    let paths = desired
        .iter()
        .map(|(path, resource)| {
            let kind = match resource {
                Some(ResolvedResource::Complete(resource)) => Some(resource.kind.kind()),
                Some(ResolvedResource::TypeOnly(shape)) => shape.kind,
                None => None,
            };
            (path, kind != Some(ResourceKind::Directory))
        })
        .chain(
            report
                .deferred_resources
                .iter()
                .map(|item| (&item.path, true)),
        );
    for (path, blocks_descendants) in paths {
        if native_boot_conflicts(path, blocks_descendants) {
            report.errors.push(boot_issue(
                path,
                &source,
                "path conflicts with the systemd-boot configuration",
            ));
        }
    }
    if !report.errors.is_empty() {
        return;
    }
    let prepare = || {
        let boot = BootPlan::new(&config, source.clone(), report.installing)?;
        for directory in LOADER_DIRS {
            let current = inspect_object(Path::new(directory), boot.esp_id)?;
            if current.is_some_and(|state| !state.is_dir()) {
                return Err(invalid(format!("{directory} must be a directory")));
            }
        }
        let files = boot.files(&config.kernel_params)?;
        for (path, content) in &files {
            if let Some(previous) = read_file(path, boot.esp_id)?
                && previous != *content
                && managed.and_then(|state| state.get(path)) != Some(&ResourceKind::File)
            {
                return Err(invalid(format!(
                    "{} exists with unmanaged boot configuration",
                    path.display()
                )));
            }
        }
        Ok((boot, files))
    };
    let (boot, files) = match prepare() {
        Ok(prepared) => prepared,
        Err(error) => {
            let issue = boot_issue(ESP, &source, &error);
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
            ) {
                report.errors.push(issue);
            } else {
                report.incomplete(issue, error.kind() == io::ErrorKind::PermissionDenied);
            }
            return;
        }
    };

    let paths = LOADER_DIRS
        .into_iter()
        .map(|path| (PathBuf::from(path), DesiredKind::Directory))
        .chain(files.into_iter().map(|(path, content)| {
            (
                path,
                DesiredKind::File {
                    content: Some(content),
                },
            )
        }));
    for (path, kind) in paths {
        desired.insert(
            path.clone(),
            Some(ResolvedResource::Complete(DesiredResource {
                path,
                kind,
                user: None,
                mode: None,
                uid: None,
                gid: None,
                validate: None,
                hidden_backup: false,
                sources: [
                    ("type", vec![source.clone()]),
                    ("content", vec![source.clone()]),
                ]
                .into(),
            })),
        );
    }
    report.boot = Some(boot);
}

pub(super) fn retained_path(path: &Path) -> bool {
    LOADER_DIRS
        .into_iter()
        .chain([DEFAULT])
        .any(|name| path == Path::new(name))
        || KERNELS.into_iter().any(|kernel| path == entry_path(kernel))
}

fn read_binding() -> io::Result<Binding> {
    let path = Path::new(BINDING);
    let parent = super::open_parent(path)?
        .ok_or_else(|| invalid("this system has no native systemd-boot installation binding"))?;
    let metadata = parent.metadata()?;
    if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o7777 != 0o755 {
        return Err(invalid(
            "the boot binding directory must be root:root with mode 0755",
        ));
    }
    let file = super::open_regular(&super::descriptor_path(&parent).join("boot-binding.json"))
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                invalid("this system has no native systemd-boot installation binding")
            } else {
                error
            }
        })?;
    let metadata = file.metadata()?;
    if metadata.uid() != 0
        || metadata.gid() != 0
        || metadata.nlink() != 1
        || metadata.mode() & 0o7777 != 0o600
        || metadata.len() > 4096
    {
        return Err(invalid(
            "the boot binding must be a root-owned mode 0600 file",
        ));
    }
    let binding: Binding =
        serde_json::from_reader(file.take(4096)).map_err(|error| invalid(error.to_string()))?;
    if binding.schema != 1
        || !valid_uuid(&binding.root_uuid, &[8, 4, 4, 4, 12])
        || !valid_uuid(&binding.esp_uuid, &[4, 4])
        || !valid_uuid(&binding.esp_partuuid, &[8, 4, 4, 4, 12])
        || !valid_subvolume(&binding.root_subvol)
    {
        return Err(invalid("invalid native systemd-boot installation binding"));
    }
    Ok(binding)
}

fn valid_uuid(uuid: &str, lengths: &[usize]) -> bool {
    let parts: Vec<_> = uuid.split('-').collect();
    parts.len() == lengths.len()
        && parts.iter().zip(lengths).all(|(part, length)| {
            part.len() == *length && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

fn valid_subvolume(subvolume: &str) -> bool {
    subvolume.is_empty()
        || subvolume.split('/').all(|part| {
            !part.is_empty()
                && !matches!(part, "." | "..")
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_@.-".contains(&byte))
        })
}

fn exact_mount(path: &str, installing: bool) -> io::Result<Mount> {
    let columns = if installing {
        // The installer has already probed the UUIDs in the LiveCD and hides
        // real block devices and sysfs from its configuration chroot.
        "TARGET,FSTYPE,FSROOT,ID,VFS-OPTIONS,FS-OPTIONS"
    } else {
        "TARGET,FSTYPE,FSROOT,ID,VFS-OPTIONS,FS-OPTIONS,UUID,PARTUUID"
    };
    let output = Command::new("/usr/bin/findmnt")
        .args([
            "--json",
            "--nocanonicalize",
            "--mountpoint",
            path,
            "--output",
            columns,
        ])
        .env("LC_ALL", "C")
        .output()?;
    if !output.status.success() {
        if output.status.code() == Some(1) && output.stderr.is_empty() {
            return Err(invalid(format!(
                "expected an exact boot filesystem mount at {path}"
            )));
        }
        return Err(io::Error::other(format!(
            "findmnt could not inspect {path}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    #[derive(Deserialize)]
    struct Table {
        filesystems: Vec<Mount>,
    }
    let mounts: Table = serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    let mut matches = mounts.filesystems.into_iter();
    let mount = matches
        .next()
        .filter(|mount| mount.target == path && matches.next().is_none());
    mount.ok_or_else(|| {
        invalid(format!(
            "expected a single exact boot filesystem mount at {path}"
        ))
    })
}

fn verify_mounts(binding: &Binding, installing: bool) -> io::Result<(u64, u64)> {
    let root = exact_mount("/", installing)?;
    let esp = exact_mount(ESP, installing)?;
    if !matches!(root.fstype.as_str(), "btrfs" | "ext4" | "xfs")
        || root.fsroot != format!("/{}", binding.root_subvol)
        || (!binding.root_subvol.is_empty() && root.fstype != "btrfs")
    {
        return Err(invalid(
            "the mounted root does not match its installed filesystem or subvolume",
        ));
    }
    if esp.fstype != "vfat"
        || esp.fsroot != "/"
        || !esp.vfs_options.split(',').any(|option| option == "rw")
    {
        return Err(invalid(
            "/boot must be the installed EFI system partition, mounted read-write",
        ));
    }
    if !esp.fs_options.as_deref().is_some_and(|options| {
        ["fmask=", "dmask="].into_iter().all(|key| {
            options
                .split(',')
                .find_map(|option| option.strip_prefix(key))
                .and_then(|mask| u32::from_str_radix(mask, 8).ok())
                .is_some_and(|mask| mask & 0o022 == 0o022)
        })
    }) {
        return Err(invalid(
            "/boot file and directory masks must prevent group and other writes",
        ));
    }
    if !installing
        && !(root
            .uuid
            .as_deref()
            .is_some_and(|uuid| uuid.eq_ignore_ascii_case(&binding.root_uuid))
            && esp
                .uuid
                .as_deref()
                .is_some_and(|uuid| uuid.eq_ignore_ascii_case(&binding.esp_uuid))
            && esp
                .partuuid
                .as_deref()
                .is_some_and(|uuid| uuid.eq_ignore_ascii_case(&binding.esp_partuuid)))
    {
        return Err(invalid(
            "mounted root or EFI partition UUID does not match the installation binding",
        ));
    }
    let mount = File::open(ESP)?;
    verify_fd_mount(&mount, esp.id)?;
    let metadata = mount.metadata()?;
    if !metadata.is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(invalid("/boot must be a protected directory owned by root"));
    }
    Ok((root.id, esp.id))
}

pub(crate) fn verify_fd_mount(file: &File, expected: u64) -> io::Result<()> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    if info.lines().any(|line| {
        line.strip_prefix("mnt_id:")
            .and_then(|value| value.trim().parse().ok())
            == Some(expected)
    }) {
        Ok(())
    } else {
        Err(invalid("boot file is outside the verified EFI mount"))
    }
}

fn inspect_object(path: &Path, esp_id: u64) -> io::Result<Option<fs::Metadata>> {
    let Some(parent) = super::open_parent(path)? else {
        return Ok(None);
    };
    verify_fd_mount(&parent, esp_id)?;
    let name = path.file_name().expect("boot object has a file name");
    let flags =
        nix::fcntl::OFlag::O_PATH | nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_CLOEXEC;
    let handle: File = match nix::fcntl::openat(&parent, name, flags, nix::sys::stat::Mode::empty())
    {
        Ok(handle) => handle.into(),
        Err(nix::errno::Errno::ENOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    verify_fd_mount(&handle, esp_id)?;
    Ok(Some(handle.metadata()?))
}

fn read_file(path: &Path, esp_id: u64) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = open_boot_file(path, esp_id)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 64 * 1024 {
        return Err(invalid(format!(
            "boot configuration too large at {}",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

fn open_boot_file(path: &Path, esp_id: u64) -> io::Result<Option<File>> {
    let Some(parent) = super::open_parent(path)? else {
        return Ok(None);
    };
    verify_fd_mount(&parent, esp_id)?;
    let name = path.file_name().expect("boot file has a file name");
    match super::open_regular(&super::descriptor_path(&parent).join(name)) {
        Ok(file) => {
            verify_fd_mount(&file, esp_id)?;
            Ok(Some(file))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn require_artifact(path: &Path, esp_id: u64) -> io::Result<File> {
    let file = open_boot_file(path, esp_id)?
        .ok_or_else(|| invalid(format!("required boot file missing at {}", path.display())))?;
    if file.metadata()?.len() == 0 {
        return Err(invalid(format!(
            "required boot file is empty at {}",
            path.display()
        )));
    }
    Ok(file)
}

fn verify_kernel(kernel: &str, esp_id: u64) -> io::Result<()> {
    let actual = require_artifact(&image_path("vmlinuz", kernel, ""), esp_id)?;
    let mut packaged = None;
    for directory in fs::read_dir("/usr/lib/modules")? {
        let directory = directory?;
        if !directory.file_type()?.is_dir() {
            continue;
        }
        let path = directory.path();
        match fs::read_to_string(path.join("pkgbase")) {
            Ok(package) if package.trim() == kernel => {
                if packaged.is_some() {
                    return Err(invalid(format!("multiple installed kernels for {kernel}")));
                }
                packaged = Some(super::open_regular(&path.join("vmlinuz"))?);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let packaged =
        packaged.ok_or_else(|| invalid(format!("installed kernel missing for {kernel}")))?;
    if super::sync::digest_reader(actual)? != super::sync::digest_reader(packaged)? {
        return Err(invalid(format!(
            "the EFI kernel image for {kernel} differs from the installed package"
        )));
    }
    Ok(())
}

fn verify_initramfs(kernel: &str, esp_id: u64) -> io::Result<()> {
    let path = image_path("initramfs", kernel, ".img");
    let image = require_artifact(&path, esp_id)?;
    // lsinitcpio opens its argument again. Keep it on the verified ESP inode
    // even if another process replaces the pathname once verification starts.
    let descriptor = format!("/proc/{}/fd/{}", std::process::id(), image.as_raw_fd());
    let output = Command::new("/usr/bin/lsinitcpio")
        .args(["--cpio", &descriptor])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdout(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(invalid(format!(
            "cannot verify initramfs at {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

fn entry_path(kernel: &str) -> PathBuf {
    let name = if kernel == "linux" {
        "arch.conf".to_owned()
    } else {
        format!("arch-{kernel}.conf")
    };
    Path::new("/boot/loader/entries").join(name)
}

fn image_path(kind: &str, kernel: &str, extension: &str) -> PathBuf {
    Path::new(ESP).join(format!("{kind}-{kernel}{extension}"))
}

fn loader_conf(default: &str, esp_id: u64) -> io::Result<String> {
    let setting = format!("default {default}\n");
    let Some(current) = read_file(Path::new(DEFAULT), esp_id)? else {
        return Ok(format!("{setting}timeout 5\n"));
    };
    let current = String::from_utf8(current)
        .map_err(|_| invalid("systemd-boot loader.conf must contain UTF-8 text"))?;
    let mut output = String::new();
    let mut found = false;
    for line in current.lines() {
        if line.split_ascii_whitespace().next() == Some("default") {
            if !found {
                output.push_str(&setting);
                found = true;
            }
        } else {
            output.push_str(line);
            output.push('\n');
        }
    }
    if !found {
        output.push_str(&setting);
    }
    Ok(output)
}

/// Check a declared path against native boot artifacts before installing or applying.
pub fn native_boot_conflicts(path: &Path, blocks_descendants: bool) -> bool {
    let system_paths = [
        BINDING,
        "/etc/systemd/system/sysinit.target.wants/systemd-boot-update.service",
        "/etc/pacman.d/hooks/60-mkinitcpio-remove.hook",
        "/etc/pacman.d/hooks/90-mkinitcpio-install.hook",
    ];
    if system_paths.into_iter().map(Path::new).any(|reserved| {
        path.starts_with(reserved) || (blocks_descendants && reserved.starts_with(path))
    }) {
        return true;
    }
    // The mount path is case-sensitive in the root filesystem. The paths below
    // it are case-insensitive on VFAT.
    let path = if let Ok(relative) = path.strip_prefix(ESP) {
        Path::new(ESP).join(relative.to_string_lossy().to_ascii_lowercase())
    } else {
        return blocks_descendants && Path::new(ESP).starts_with(path);
    };
    if LOADER_DIRS
        .into_iter()
        .any(|directory| path == Path::new(directory))
    {
        return true;
    }
    let reserved = [
        DEFAULT,
        "/boot/efi/systemd",
        "/boot/efi/boot/bootx64.efi",
        "/boot/loader/entries.srel",
        "/boot/loader/random-seed",
        "/boot/amd-ucode.img",
        "/boot/intel-ucode.img",
    ]
    .into_iter()
    .map(PathBuf::from)
    .chain(KERNELS.into_iter().flat_map(|kernel| {
        [
            entry_path(kernel),
            image_path("vmlinuz", kernel, ""),
            image_path("initramfs", kernel, ".img"),
            image_path("initramfs", kernel, "-fallback.img"),
        ]
    }));
    reserved.into_iter().any(|reserved| {
        path.starts_with(&reserved) || (blocks_descendants && reserved.starts_with(&path))
    })
}

fn boot_issue(path: impl AsRef<Path>, source: &Source, message: impl std::fmt::Display) -> Issue {
    let mut issue = Issue::at(path.as_ref(), "boot", message.to_string());
    issue.sources.push(source.clone());
    issue
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_paths_own_fat_aliases_and_conflicting_ancestors() {
        assert!(native_boot_conflicts(Path::new("/boot/LOADER"), false));
        assert!(native_boot_conflicts(
            Path::new("/boot/LOADER/ENTRIES/ARCH-LINUX-LTS.CONF"),
            true
        ));
        assert!(native_boot_conflicts(
            Path::new("/boot/EFI/SYSTEMD/systemd-boot-fallbackx64.efi"),
            true
        ));
        assert!(native_boot_conflicts(Path::new("/boot/efi"), true));
        assert!(!native_boot_conflicts(Path::new("/boot/efi"), false));
        assert!(!native_boot_conflicts(
            Path::new("/boot/loader/entries/other.conf"),
            true
        ));
        assert!(!native_boot_conflicts(
            Path::new("/Boot/LOADER/loader.conf"),
            true
        ));
        assert!(native_boot_conflicts(Path::new(BINDING), true));
    }
}
