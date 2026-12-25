use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use nix::errno::Errno;
use nix::fcntl::{OFlag, open, openat};
use nix::sys::stat::{Mode, mkdirat};
use nix::unistd::{Gid, Uid, fchown};
use serde::{Deserialize, Serialize};

use crate::build::systemd_path_escape;
use crate::target::systemd::Manager;

use super::{Entry, EntryKind, FSTAB, fstab, invalid};

const FINDMNT: &str = "/usr/bin/findmnt";
const MOUNT: &str = "/usr/bin/mount";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Activation {
    pub(crate) entry_key: String,
    pub(crate) unit: String,
    pub(crate) mountpoint: Option<String>,
    pub(crate) create_directory: bool,
    #[serde(skip)]
    entry: Entry,
}

#[derive(Deserialize)]
struct Mounts {
    filesystems: Vec<Mounted>,
}

#[derive(Deserialize)]
struct Mounted {
    target: String,
    uuid: Option<String>,
    fstype: String,
    fsroot: String,
    #[serde(default)]
    options: String,
}

pub(super) struct LiveMounts {
    mounts: Vec<Mounted>,
    swaps: BTreeSet<PathBuf>,
}

impl LiveMounts {
    pub(super) fn read() -> io::Result<Self> {
        let output = findmnt()
            .args([
                "--json",
                "--kernel",
                "--list",
                "--output",
                "TARGET,UUID,FSTYPE,FSROOT,OPTIONS",
            ])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cannot read mounted filesystems: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let mounts: Mounts = serde_json::from_slice(&output.stdout)
            .map_err(|error| invalid(format!("invalid findmnt response: {error}")))?;
        let swaps = read_swaps()?;
        Ok(Self {
            mounts: mounts.filesystems,
            swaps,
        })
    }

    fn mounted_entry(&self, entry: &Entry) -> io::Result<Option<&Mounted>> {
        let mut exact = self
            .mounts
            .iter()
            .filter(|mount| mount.target == entry.target);
        let Some(current) = exact.next() else {
            return Ok(None);
        };
        let root = entry
            .subvol
            .as_ref()
            .map_or_else(|| "/".to_owned(), |subvol| format!("/{subvol}"));
        if exact.next().is_some()
            || current.fstype != entry.device.fs
            || current.fsroot != root
            || !current
                .uuid
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&entry.device.uuid))
        {
            return Err(invalid(format!(
                "{} is already mounted from a different filesystem or subvolume",
                entry.target
            )));
        }
        Ok(Some(current))
    }

    pub(super) fn mounted(&self, entry: &Entry) -> io::Result<bool> {
        match entry.managed.kind {
            EntryKind::Swap => Ok(self.swaps.contains(Path::new(&entry.device.path))),
            EntryKind::Mount => Ok(self.mounted_entry(entry)?.is_some()),
        }
    }

    pub(super) fn remount(
        &self,
        entry: &Entry,
        before: &[String],
        after: &[String],
    ) -> io::Result<()> {
        if self.mounted_entry(entry)?.is_none() {
            return Err(invalid("mount point is no longer mounted"));
        }
        let options_arg = remount_options_arg(&entry.device.fs, before, after);
        let output = mount_command()
            .args([
                "--options-source=fstab",
                "-o",
                &options_arg,
                "--target",
                &entry.target,
            ])
            .output()?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            let detail = detail.trim();
            return Err(io::Error::other(if detail.is_empty() {
                format!("mount exited with {}", output.status)
            } else {
                detail.to_owned()
            }));
        }
        let refreshed = Self::read()?;
        let Some(active) = refreshed.mounted_entry(entry)? else {
            return Err(invalid("mount point is not mounted after remount"));
        };
        verify_remount_options(&active.options, &entry.device.fs, before, after)
    }

    pub(super) fn validate_ancestors(
        &self,
        entries: &[Entry],
        external_mountpoints: &[String],
    ) -> io::Result<()> {
        let filesystems = entries
            .iter()
            .filter(|entry| entry.managed.kind == EntryKind::Mount);
        let mut unmounted = BTreeSet::new();
        for entry in filesystems.clone() {
            if !self.mounted(entry)? {
                unmounted.insert(Path::new(&entry.target));
            }
        }
        unmounted.extend(
            external_mountpoints
                .iter()
                .filter(|target| !self.mounts.iter().any(|mount| mount.target == **target))
                .map(Path::new),
        );
        for entry in filesystems {
            let path = Path::new(&entry.target);
            if let Some(parent) = path
                .ancestors()
                .skip(1)
                .find(|parent| unmounted.contains(parent))
            {
                return Err(invalid(format!(
                    "cannot verify mount point {} until its parent filesystem at {} is mounted; apply or mount the parent first, then retry with the child",
                    path.display(),
                    parent.display()
                )));
            }
        }
        Ok(())
    }

    pub(super) fn validate_native_ancestors(
        &self,
        entries: &[Entry],
        planned_units: &BTreeSet<String>,
        inventory: impl FnOnce() -> io::Result<BTreeSet<String>>,
    ) -> io::Result<()> {
        let active: BTreeSet<_> = self
            .mounts
            .iter()
            .map(|mount| mount.target.as_str())
            .collect();
        let mut candidates = BTreeMap::new();
        for entry in entries
            .iter()
            .filter(|entry| entry.managed.kind == EntryKind::Mount)
        {
            if self.mounted(entry)? {
                continue;
            }
            for parent in Path::new(&entry.target).ancestors().skip(1) {
                let parent = parent.to_str().expect("ancestor of a UTF-8 mount path");
                if active.contains(parent) {
                    continue;
                }
                let unit = format!("{}.mount", systemd_path_escape(parent));
                candidates
                    .entry(unit)
                    .or_insert((entry.target.as_str(), parent));
            }
        }
        if candidates.is_empty() {
            return Ok(());
        }
        let check = |names: &BTreeSet<String>| {
            if let Some((unit, (child, parent))) =
                candidates.iter().find(|(unit, _)| names.contains(*unit))
            {
                return Err(invalid(format!(
                    "cannot verify mount point {child} until its parent filesystem at {parent} ({unit}) is mounted; apply or mount the parent first, then retry with the child"
                )));
            }
            Ok(())
        };
        check(planned_units)?;
        check(&inventory()?)
    }

    pub(super) fn forecast(&self, entry: &Entry, source: &str) -> io::Result<Option<Activation>> {
        let mounted = self.mounted(entry)?;
        if entry.managed.is_system_disk {
            return Ok(None);
        }
        let (unit, mountpoint, missing) = match entry.managed.kind {
            EntryKind::Mount => {
                let path = Path::new(&entry.target);
                if self
                    .mounts
                    .iter()
                    .any(|mount| mount.fstype == "autofs" && path.starts_with(&mount.target))
                {
                    return Err(invalid(format!(
                        "{} traverses an existing automount",
                        entry.target
                    )));
                }
                let missing = check_directory(Path::new("/"), path, !mounted, false)?;
                (
                    format!("{}.mount", systemd_path_escape(&entry.target)),
                    Some(entry.target.clone()),
                    missing,
                )
            }
            EntryKind::Swap if mounted => return Ok(None),
            EntryKind::Swap => (swap_unit(source)?, None, false),
        };
        if mounted {
            return Ok(None);
        }
        Ok(Some(Activation {
            entry_key: entry.managed.entry_key.clone(),
            unit,
            mountpoint,
            create_directory: missing,
            entry: entry.clone(),
        }))
    }
}

pub(super) fn ensure_no_new_starts(
    planned: &[Activation],
    needed: &[Activation],
) -> io::Result<()> {
    if let Some(action) = needed.iter().find(|action| {
        !planned
            .iter()
            .any(|prior| prior.entry_key == action.entry_key && prior.unit == action.unit)
    }) {
        return Err(invalid(format!(
            "{} now requires activation; rerun dotm plan or apply",
            action.entry_key
        )));
    }
    Ok(())
}

pub(super) fn system_mount_units() -> io::Result<BTreeSet<String>> {
    let manager = Manager::system();
    let mut units = BTreeSet::new();
    for (command, options) in [
        ("list-unit-files", &[][..]),
        ("list-units", &["--all", "--state=loaded"][..]),
    ] {
        let output = manager
            .command(false)?
            .args(["--no-legend", "--plain", "--full", "--type=mount"])
            .args(options)
            .arg(command)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cannot read systemd mount inventory with {command}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let rows = std::str::from_utf8(&output.stdout)
            .map_err(|_| invalid("invalid systemd mount inventory"))?;
        units.extend(mount_unit_names(rows));
    }
    Ok(units)
}

fn mount_unit_names(rows: &str) -> impl Iterator<Item = String> + '_ {
    rows.lines().filter_map(|line| {
        let name = line.split_ascii_whitespace().next()?.rsplit('/').next()?;
        name.ends_with(".mount").then(|| name.to_owned())
    })
}

impl Activation {
    pub(super) fn run(&self) -> io::Result<()> {
        let entry = &self.entry;
        if LiveMounts::read()?.mounted(entry)? {
            return Ok(());
        }
        let manager = Manager::system();
        verify_generated_unit(&manager, self)?;
        if let Some(target) = self.mountpoint.as_deref() {
            check_directory(Path::new("/"), Path::new(target), true, true)?;
        }
        if LiveMounts::read()?.mounted(entry)? {
            return Ok(());
        }
        let output = manager
            .command(false)?
            .args(["start", "--", &self.unit])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cannot activate {}: {}",
                self.unit,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        if !LiveMounts::read()?.mounted(entry)? {
            return Err(invalid(format!(
                "{} started without activating the expected filesystem",
                self.unit
            )));
        }
        Ok(())
    }
}

fn read_swaps() -> io::Result<BTreeSet<PathBuf>> {
    let contents = fs::read_to_string("/proc/swaps")?;
    let mut swaps = BTreeSet::new();
    for line in contents.lines().skip(1) {
        let mut fields = line.split_ascii_whitespace();
        let Some(path) = fields.next() else {
            continue;
        };
        if fields.next() != Some("partition") {
            continue;
        }
        let path = PathBuf::from(fstab::decode(path)?);
        let canonical = fs::canonicalize(&path).unwrap_or(path);
        swaps.insert(canonical);
    }
    Ok(swaps)
}

fn swap_unit(source: &str) -> io::Result<String> {
    let path = if let Some(uuid) = source.strip_prefix("UUID=") {
        format!("/dev/disk/by-uuid/{}", fstab::unquote(uuid))
    } else if let Some(partuuid) = source.strip_prefix("PARTUUID=") {
        format!("/dev/disk/by-partuuid/{}", fstab::unquote(partuuid))
    } else {
        return Err(invalid(format!(
            "swap source {source:?} is missing a stable tag"
        )));
    };
    Ok(format!("{}.swap", systemd_path_escape(&path)))
}

fn verify_generated_unit(manager: &Manager, action: &Activation) -> io::Result<()> {
    let output = manager
        .command(false)?
        .args([
            "show",
            "--property=FragmentPath,SourcePath,What,Where,Type",
            "--",
            &action.unit,
        ])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "cannot inspect {}: {}",
            action.unit,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let raw =
        std::str::from_utf8(&output.stdout).map_err(|_| invalid("invalid systemctl response"))?;
    let properties: HashMap<&str, &str> = raw
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let fragment = properties.get("FragmentPath").map(Path::new);
    let generated = fragment.is_some_and(|path| {
        path.file_name()
            .is_some_and(|name| name == action.unit.as_str())
            && path.parent().is_some_and(|parent| {
                [
                    "/run/systemd/generator",
                    "/run/systemd/generator.early",
                    "/run/systemd/generator.late",
                ]
                .iter()
                .any(|dir| parent == Path::new(dir))
            })
    });
    let device = properties
        .get("What")
        .and_then(|what| fs::canonicalize(what).ok());
    let matches = match action.mountpoint.as_deref() {
        Some(target) => {
            properties.get("Where").copied() == Some(target)
                && properties.get("Type").copied() == Some(action.entry.device.fs.as_str())
        }
        None => true,
    };
    if !generated
        || properties.get("SourcePath").copied() != Some(FSTAB)
        || device.as_deref() != Some(Path::new(&action.entry.device.path))
        || !matches
    {
        return Err(invalid(format!(
            "{} is not the generated /etc/fstab unit for the expected device",
            action.unit
        )));
    }
    Ok(())
}

/// Returns true when the last component is missing. In create mode, each absent
/// component is created relative to the verified directory descriptor.
fn check_directory(
    root: &Path,
    target: &Path,
    require_empty: bool,
    create: bool,
) -> io::Result<bool> {
    let flags = OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut directory: File = open(root, flags, Mode::empty())?.into();
    let mut current = PathBuf::from("/");
    let mut created = false;
    let trusted_uid = if root == Path::new("/") {
        0
    } else {
        nix::unistd::geteuid().as_raw()
    };
    for component in target.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        if require_empty {
            require_protected(&directory, &current, trusted_uid)?;
        }
        current.push(name);
        directory = match openat(&directory, name, flags, Mode::empty()) {
            Ok(file) => file.into(),
            Err(Errno::ENOENT) if !create => return Ok(true),
            Err(Errno::ENOENT) => {
                mkdirat(&directory, name, Mode::from_bits_truncate(0o755))?;
                let created_file: File = openat(&directory, name, flags, Mode::empty())?.into();
                let writable = File::open(crate::target::descriptor_path(&created_file))?;
                fchown(&writable, Some(Uid::from_raw(0)), Some(Gid::from_raw(0)))?;
                writable.set_permissions(Permissions::from_mode(0o755))?;
                created = true;
                created_file
            }
            Err(Errno::ENOTDIR | Errno::ELOOP) => {
                return Err(invalid(format!(
                    "{} is not a directory or is a symbolic link",
                    current.display()
                )));
            }
            Err(error) => return Err(error.into()),
        };
    }
    if require_empty {
        require_protected(&directory, &current, trusted_uid)?;
        if fs::read_dir(crate::target::descriptor_path(&directory))?
            .next()
            .transpose()?
            .is_some()
        {
            return Err(invalid(format!(
                "mount point {} is nonempty",
                target.display()
            )));
        }
    }
    Ok(created)
}

fn require_protected(directory: &File, path: &Path, trusted_uid: u32) -> io::Result<()> {
    let metadata = directory.metadata()?;
    if metadata.uid() != trusted_uid || metadata.mode() & 0o022 != 0 {
        return Err(invalid(format!(
            "{} must be protected against non-root writes before automatic mounting",
            path.display()
        )));
    }
    Ok(())
}

pub(super) fn validate(path: &Path, starts: &[Activation]) -> io::Result<()> {
    let output = match findmnt()
        .args(["--verify", "--tab-file"])
        .arg(path)
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if output.status.success() {
        return Ok(());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut pending = BTreeSet::new();
    for action in starts.iter().filter(|action| action.create_directory) {
        if let Some(target) = action.mountpoint.as_deref()
            && check_directory(Path::new("/"), Path::new(target), true, false)?
        {
            pending.insert(target);
        }
    }
    if output.status.code() == Some(1) && only_pending_targets(&stdout, &stderr, &pending) {
        return Ok(());
    }
    Err(invalid(format!(
        "findmnt rejected the staged /etc/fstab: {} {}",
        stderr.trim(),
        stdout.trim()
    )))
}

pub(super) fn findmnt() -> Command {
    let mut command = Command::new(FINDMNT);
    command
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin")
        .stdin(Stdio::null());
    command
}

fn mount_command() -> Command {
    let mut command = Command::new(MOUNT);
    command
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/bin")
        .stdin(Stdio::null());
    command
}

fn remount_options_arg(fs: &str, before: &[String], after: &[String]) -> String {
    let before_set: BTreeSet<&str> = before.iter().map(String::as_str).collect();
    let after_set: BTreeSet<&str> = after.iter().map(String::as_str).collect();
    let mut args = vec!["remount"];

    let has_after_atime = after_set
        .iter()
        .any(|option| matches!(*option, "noatime" | "relatime" | "strictatime" | "atime"));
    let has_after_compress = after_set
        .iter()
        .any(|option| option.starts_with("compress=") || option.starts_with("compress-force="));

    for option in before_set.difference(&after_set) {
        match *option {
            "ro" if !after_set.contains("rw") => args.push("rw"),
            "noatime" if !has_after_atime => args.push("relatime"),
            "nodev" => args.push("dev"),
            "nosuid" => args.push("suid"),
            "noexec" => args.push("exec"),
            _ if fs == "btrfs"
                && !has_after_compress
                && (option.starts_with("compress=") || option.starts_with("compress-force=")) =>
            {
                args.push("compress=none");
            }
            _ => {}
        }
    }

    args.dedup();
    args.join(",")
}

fn verify_remount_options(
    live_options: &str,
    fs: &str,
    before: &[String],
    after: &[String],
) -> io::Result<()> {
    let live: BTreeSet<&str> = live_options
        .split(',')
        .filter(|option| !option.is_empty())
        .collect();
    let before_set: BTreeSet<&str> = before.iter().map(String::as_str).collect();
    let after_set: BTreeSet<&str> = after.iter().map(String::as_str).collect();

    for option in after_set.difference(&before_set) {
        if is_userspace_option(option) || *option == "strictatime" {
            continue;
        }
        if !option_active(&live, fs, option) {
            return Err(invalid(format!(
                "expected mount option {option} is not active after remount (active: {live_options})"
            )));
        }
    }

    let has_after_compress = after_set
        .iter()
        .any(|option| option.starts_with("compress=") || option.starts_with("compress-force="));
    for option in before_set.difference(&after_set) {
        let should_clear = matches!(*option, "nodev" | "nosuid" | "noexec" | "ro" | "noatime")
            || (!has_after_compress
                && (option.starts_with("compress=") || option.starts_with("compress-force=")));
        if should_clear && option_active(&live, fs, option) {
            return Err(invalid(format!(
                "removed mount option {option} is still active after remount (active: {live_options})"
            )));
        }
    }

    Ok(())
}

fn is_userspace_option(option: &str) -> bool {
    matches!(
        option,
        "" | "defaults"
            | "auto"
            | "noauto"
            | "nofail"
            | "user"
            | "nouser"
            | "users"
            | "owner"
            | "group"
    ) || option.starts_with("x-")
        || option.starts_with("comment=")
        || option.starts_with("subvol=")
        || option.starts_with("subvolid=")
}

fn option_active(live: &BTreeSet<&str>, fs: &str, option: &str) -> bool {
    if fs == "vfat"
        && let Some(mask) = option.strip_prefix("umask=")
    {
        return live.contains(format!("fmask={mask}").as_str())
            && live.contains(format!("dmask={mask}").as_str());
    }
    if fs == "btrfs" {
        if matches!(option, "compress=none" | "compress=no") {
            return !live
                .iter()
                .any(|item| item.starts_with("compress=") || item.starts_with("compress-force="));
        }
        if let Some(value) = option
            .strip_prefix("compress=")
            .or_else(|| option.strip_prefix("compress-force="))
            && !value.contains(':')
        {
            let prefix = format!("{option}:");
            return live.contains(option) || live.iter().any(|item| item.starts_with(&prefix));
        }
    }
    if option == "discard" {
        return live.contains("discard") || live.iter().any(|item| item.starts_with("discard="));
    }
    live.contains(option)
}

fn only_pending_targets(stdout: &str, stderr: &str, pending: &BTreeSet<&str>) -> bool {
    let summary = stderr.trim();
    let Some((errors, _warnings)) = summary
        .strip_prefix("0 parse errors, ")
        .and_then(|end| end.split_once(", "))
    else {
        return false;
    };
    let Some(count) = errors
        .strip_suffix(" errors")
        .or_else(|| errors.strip_suffix(" error"))
        .and_then(|number| number.parse::<usize>().ok())
    else {
        return false;
    };
    let mut target = None;
    let mut accepted = BTreeSet::new();
    let mut lines = stdout.lines();
    while let Some(line) = lines.next() {
        match line {
            "" => {}
            "none" => target = None, // The fstab mount field for swap.
            "   [E] unreachable on boot required target: No such file or directory" => {
                let Some(path) = target.filter(|path| pending.contains(path)) else {
                    return false;
                };
                if !accepted.insert(path) {
                    return false;
                }
            }
            heading if heading.starts_with('/') => target = Some(heading),
            "   [W] your fstab has been modified, but systemd still uses the old version;" => {
                if lines.next() != Some("       use 'systemctl daemon-reload' to reload") {
                    return false;
                }
            }
            warning if warning.starts_with("   [W] ") => {}
            _ => return false,
        }
    }
    count != 0 && accepted.len() == count
}
#[cfg(test)]
mod tests {
    use super::*;

    fn mount_entry(target: &str, system: bool) -> Entry {
        use crate::target::disks::{Device, ManagedEntry};
        Entry {
            managed: ManagedEntry {
                entry_key: target.into(),
                disk_name: if system { "system" } else { "storage" }.into(),
                is_system_disk: system,
                kind: EntryKind::Mount,
            },
            target: target.into(),
            subvol: Some("@data".into()),
            options: Vec::new(),
            device: Device {
                path: "/dev/vda2".into(),
                uuid: "cccccccc-cccc-cccc-cccc-cccccccccccc".into(),
                partuuid: None,
                fs: "btrfs".into(),
                label: None,
                partlabel: None,
            },
        }
    }

    #[test]
    fn rejects_a_different_mounted_system_btrfs_subvolume() {
        let mut mounts = LiveMounts {
            mounts: vec![Mounted {
                target: "/".into(),
                uuid: Some("cccccccc-cccc-cccc-cccc-cccccccccccc".into()),
                fstype: "btrfs".into(),
                fsroot: "/".into(),
                options: String::new(),
            }],
            swaps: BTreeSet::new(),
        };
        let entry = mount_entry("/", true);
        assert!(mounts.mounted(&entry).is_err());
        mounts.mounts[0].fsroot = "/@data".into();
        assert!(mounts.mounted(&entry).unwrap());
    }

    #[test]
    fn refuses_child_mount_until_future_parent_filesystem_is_available_for_checks() {
        let child = mount_entry("/media/parent/child", false);
        for parent_system_disk in [false, true] {
            let parent = mount_entry("/media/parent", parent_system_disk);
            let mut mounts = LiveMounts {
                mounts: Vec::new(),
                swaps: BTreeSet::new(),
            };
            assert!(
                mounts
                    .validate_ancestors(std::slice::from_ref(&parent), &[])
                    .is_ok()
            );
            let entries = [child.clone(), parent];
            let error = mounts
                .validate_ancestors(&entries, &[])
                .unwrap_err()
                .to_string();
            assert!(error.contains("/media/parent/child"));
            assert!(error.contains("first"));
            mounts.mounts.push(Mounted {
                target: "/media/parent".into(),
                uuid: Some("cccccccc-cccc-cccc-cccc-cccccccccccc".into()),
                fstype: "btrfs".into(),
                fsroot: "/@data".into(),
                options: String::new(),
            });
            assert!(mounts.validate_ancestors(&entries, &[]).is_ok());
        }
    }

    #[test]
    fn forecast_only_permits_starts_planned_before_publication() {
        let first = Activation {
            entry_key: "/media/first".into(),
            unit: "media-first.mount".into(),
            mountpoint: Some("/media/first".into()),
            create_directory: false,
            entry: mount_entry("/media/first", false),
        };
        let second = Activation {
            entry_key: "swap:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".into(),
            unit: "dev-disk-by-uuid-swap.swap".into(),
            mountpoint: None,
            create_directory: false,
            entry: mount_entry("/unused", false),
        };
        assert!(ensure_no_new_starts(std::slice::from_ref(&first), &[]).is_ok());
        assert!(
            ensure_no_new_starts(std::slice::from_ref(&first), std::slice::from_ref(&first))
                .is_ok()
        );
        assert!(
            ensure_no_new_starts(&[first], &[second])
                .unwrap_err()
                .to_string()
                .contains("rerun")
        );
    }

    #[test]
    fn refuses_child_of_an_unmounted_external_fstab_mountpoint_even_with_noauto() {
        let child = mount_entry("/media/parent/child", false);
        let entries = [child];
        let external = "tmpfs  /media//parent/  tmpfs  noauto,mode=0755  0  0  # existing\n";
        let merged = fstab::merge(external, Some(&entries), &[], |_| None).unwrap();
        assert!(merged.contents.contains(external));
        assert_eq!(merged.external_mountpoints, ["/media/parent"]);

        let mut mounts = LiveMounts {
            mounts: Vec::new(),
            swaps: BTreeSet::new(),
        };
        let error = mounts
            .validate_ancestors(&entries, &merged.external_mountpoints)
            .unwrap_err()
            .to_string();
        assert!(error.contains("/media/parent/child"));
        assert!(error.contains("first"));
        mounts.mounts.push(Mounted {
            target: "/media/parent".into(),
            uuid: None,
            fstype: "tmpfs".into(),
            fsroot: "/".into(),
            options: String::new(),
        });
        assert!(
            mounts
                .validate_ancestors(&entries, &merged.external_mountpoints)
                .is_ok()
        );
    }

    #[test]
    fn rejects_dormant_native_ancestors_but_never_queries_without_a_pending_mount() {
        let child = mount_entry("/media/data space/child", false);
        let parent = String::from(r"media-data\x20space.mount");
        let no_units = BTreeSet::new();
        let mut mounts = LiveMounts {
            mounts: Vec::new(),
            swaps: BTreeSet::new(),
        };
        let installed = BTreeSet::from([parent.clone()]);
        let error = mounts
            .validate_native_ancestors(std::slice::from_ref(&child), &no_units, || {
                Ok(installed.clone())
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("/media/data space/child"));
        assert!(error.contains("first"));

        let error = mounts
            .validate_native_ancestors(std::slice::from_ref(&child), &installed, || {
                panic!("planned parent conflict needs no systemctl inventory")
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains(r"media-data\x20space.mount"));

        mounts.mounts.push(Mounted {
            target: "/media/data space".into(),
            uuid: None,
            fstype: "tmpfs".into(),
            fsroot: "/".into(),
            options: String::new(),
        });
        assert!(
            mounts
                .validate_native_ancestors(std::slice::from_ref(&child), &installed, || Ok(
                    installed.clone()
                ),)
                .is_ok()
        );

        mounts.mounts.push(Mounted {
            target: child.target.clone(),
            uuid: Some(child.device.uuid.clone()),
            fstype: "btrfs".into(),
            fsroot: "/@data".into(),
            options: String::new(),
        });
        assert!(
            mounts
                .validate_native_ancestors(&[child], &no_units, || panic!(
                    "no pending mount needs no systemctl inventory"
                ))
                .is_ok()
        );
    }

    #[test]
    fn mount_inventory_keeps_systemd_escaped_unit_names() {
        let inventory = concat!(
            "run-media.mount loaded inactive dead /run/media\n",
            r"media-data\x20space.mount disabled disabled",
            "\n",
            "/etc/systemd/system/var-lib.mount enabled enabled\n",
            "ignored.service loaded active running Ignored\n",
        );
        assert_eq!(
            mount_unit_names(inventory).collect::<Vec<_>>(),
            [
                "run-media.mount",
                r"media-data\x20space.mount",
                "var-lib.mount"
            ]
        );
    }

    #[test]
    fn rejects_a_nonempty_directory_and_symlink_ancestor() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("media");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), b"local file").unwrap();
        assert!(
            check_directory(root.path(), Path::new("/media"), true, false)
                .unwrap_err()
                .to_string()
                .contains("nonempty")
        );
        std::os::unix::fs::symlink(path, root.path().join("alias")).unwrap();
        assert!(
            check_directory(root.path(), Path::new("/alias/data"), true, false)
                .unwrap_err()
                .to_string()
                .contains("symbolic link")
        );
        assert_eq!(
            std::fs::read(root.path().join("media/keep")).unwrap(),
            b"local file"
        );
    }

    #[test]
    fn builds_explicit_negation_options_for_removed_flags() {
        let s = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            remount_options_arg("btrfs", &[], &s(&["compress=zstd:3"])),
            "remount"
        );
        assert_eq!(
            remount_options_arg(
                "btrfs",
                &s(&[
                    "compress=zstd:3",
                    "noatime",
                    "nodev",
                    "nosuid",
                    "noexec",
                    "ro"
                ]),
                &[],
            ),
            "remount,compress=none,relatime,dev,exec,suid,rw"
        );
        assert_eq!(
            remount_options_arg(
                "btrfs",
                &s(&["compress=zstd:3", "noatime"]),
                &s(&["compress=zstd:1", "strictatime"]),
            ),
            "remount"
        );
    }

    #[test]
    fn verifies_kernel_options_after_remount() {
        let s = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

        assert!(
            verify_remount_options(
                "rw,relatime,compress=zstd:3,ssd,space_cache=v2,subvol=/@home",
                "btrfs",
                &[],
                &s(&["compress=zstd:3"]),
            )
            .is_ok()
        );
        assert!(
            verify_remount_options(
                "rw,relatime,compress=zstd:3,subvol=/@home",
                "btrfs",
                &[],
                &s(&["compress=zstd"]),
            )
            .is_ok()
        );
        assert!(
            verify_remount_options(
                "rw,relatime,ssd,subvol=/@home",
                "btrfs",
                &s(&["compress=zstd:3"]),
                &s(&["compress=none"]),
            )
            .is_ok()
        );
        assert!(
            verify_remount_options(
                "rw,relatime,ssd,subvol=/@home",
                "btrfs",
                &[],
                &s(&["compress=zstd:3"]),
            )
            .unwrap_err()
            .to_string()
            .contains("compress=zstd:3")
        );
        assert!(
            verify_remount_options(
                "rw,relatime,nodev,subvol=/@data",
                "btrfs",
                &s(&["nodev"]),
                &[],
            )
            .unwrap_err()
            .to_string()
            .contains("nodev")
        );
        assert!(
            verify_remount_options(
                "rw,relatime,fmask=0077,dmask=0077",
                "vfat",
                &[],
                &s(&["umask=0077"]),
            )
            .is_ok()
        );
        assert!(
            verify_remount_options(
                "rw,relatime,nodev",
                "ext4",
                &s(&["noatime"]),
                &s(&["nodev", "x-systemd.automount"]),
            )
            .is_ok()
        );
    }

    #[test]
    fn detects_missing_directory_without_creating_it() {
        let root = tempfile::tempdir().unwrap();
        assert!(check_directory(root.path(), Path::new("/media/archive"), true, false).unwrap());
        assert!(!root.path().join("media").exists());
    }

    #[test]
    fn findmnt_swapfile_warnings_do_not_hide_a_pending_mount_error() {
        let approved = BTreeSet::from(["/run/dotm fstab probe absent"]);
        let summary = "0 parse errors, 1 error, 1 warning";
        let diagnostic = "none\n   [W] non-bind mount source /swap/swapfile is a directory or regular file\n/run/dotm fstab probe absent\n   [E] unreachable on boot required target: No such file or directory\n";
        assert!(only_pending_targets(diagnostic, summary, &approved));
        let wrong_target = "/run/dotm fstab probe absent\nnone\n   [W] non-bind mount source /swap/swapfile is a directory or regular file\n   [E] unreachable on boot required target: No such file or directory\n";
        assert!(!only_pending_targets(wrong_target, summary, &approved));
    }

    #[test]
    fn allows_findmnt_reload_hint_only_as_its_known_warning_continuation() {
        let approved = BTreeSet::from(["/mnt/dotm fstab data"]);
        let summary = "0 parse errors, 1 error, 3 warnings";
        let diagnostic = "none\n   [W] target specified more than once\n   [W] non-bind mount source /swap/swapfile is a directory or regular file\n/mnt/dotm fstab data\n   [E] unreachable on boot required target: No such file or directory\n   [W] your fstab has been modified, but systemd still uses the old version;\n       use 'systemctl daemon-reload' to reload\n";
        assert!(only_pending_targets(diagnostic, summary, &approved));
        assert!(!only_pending_targets(
            &diagnostic.replace(
                "your fstab has been modified, but systemd still uses the old version;",
                "another warning"
            ),
            summary,
            &approved
        ));
        assert!(!only_pending_targets(&diagnostic.replace("       use 'systemctl daemon-reload' to reload", "   [E] unreachable on boot required source: UUID=00000000-0000-0000-0000-000000000001"), "0 parse errors, 2 errors, 3 warnings", &approved));
    }

    #[test]
    fn only_allows_findmnt_errors_for_approved_missing_targets() {
        let approved = BTreeSet::from(["/media/data disk", "/media/data disk/nested"]);
        let diagnostic = "/media/data disk\n   [E] unreachable on boot required target: No such file or directory\n/media/data disk/nested\n   [E] unreachable on boot required target: No such file or directory\n";
        assert!(only_pending_targets(
            diagnostic,
            "\n0 parse errors, 2 errors, 0 warnings\n",
            &approved
        ));
        assert!(!only_pending_targets(
            diagnostic,
            "0 parse errors, 3 errors, 0 warnings\n",
            &approved
        ));
        assert!(!only_pending_targets(
            &diagnostic.replace("/media/data disk/nested", "/external"),
            "0 parse errors, 2 errors, 0 warnings\n",
            &approved
        ));
        assert!(!only_pending_targets(
            &diagnostic.replace("required target", "required source"),
            "0 parse errors, 2 errors, 0 warnings\n",
            &approved
        ));
    }
}
