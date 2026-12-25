mod binding;
mod directories;
pub(crate) mod first_boot;
mod fstab;
mod mount;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::Mode;

use crate::bundle::{DisksConfig, DisksDisk, DisksPartition};

use self::binding::{Binding, LiveProbe, Partition};
pub use self::binding::{DiskProvisionBinding, DiskProvisionPartition};
pub(crate) use self::directories::{
    DirectoryPlan, DiskDirectoryTask, apply_pending_disk_directories,
};
pub(crate) use self::mount::Activation;
use self::mount::LiveMounts;

pub const FSTAB: &str = "/etc/fstab";
const MAX_FSTAB_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Mount,
    Swap,
}

impl EntryKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Mount => "mount",
            Self::Swap => "swap",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ManagedEntry {
    pub entry_key: String,
    pub disk_name: String,
    pub is_system_disk: bool,
    pub kind: EntryKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Device {
    path: String,
    uuid: String,
    partuuid: Option<String>,
    fs: String,
    label: Option<String>,
    partlabel: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    managed: ManagedEntry,
    target: String,
    subvol: Option<String>,
    options: Vec<String>,
    device: Device,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemountMode {
    Always,
    Never,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RemountPolicy {
    Always,
    Never,
    Approved { mountpoints: Vec<String> },
}

impl RemountPolicy {
    pub fn allows(&self, mountpoint: &str) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Approved { mountpoints } => mountpoints.iter().any(|path| path == mountpoint),
        }
    }
}

impl From<RemountMode> for RemountPolicy {
    fn from(mode: RemountMode) -> Self {
        match mode {
            RemountMode::Always => Self::Always,
            RemountMode::Never => Self::Never,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct RemountCandidate {
    pub entry_key: String,
    pub mountpoint: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemountStatus {
    Remounted,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct RemountResult {
    pub mountpoint: String,
    pub status: RemountStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug)]
pub(crate) struct DisksPlan {
    pub(crate) original: Option<Vec<u8>>,
    pub(crate) contents: Vec<u8>,
    pub(crate) entries: Vec<ManagedEntry>,
    pub(crate) starts: Vec<Activation>,
    pub(crate) remounts: Vec<RemountCandidate>,
    pub(crate) remount_results: Vec<RemountResult>,
    pub(crate) notices: Vec<String>,
    pub(crate) kept: Vec<String>,
    pub(crate) removed: Vec<String>,
    pub(crate) withdrawing: bool,
    config: Option<DisksConfig>,
    host: String,
    binding: Option<Binding>,
    expected: Vec<Entry>,
    sources: Vec<String>,
    external_mountpoints: Vec<String>,
    planned_native_units: BTreeSet<String>,
}

#[derive(serde::Serialize)]
pub struct DiskReport<'a> {
    withdrawing: bool,
    activations: &'a [Activation],
    #[serde(skip_serializing_if = "<[RemountCandidate]>::is_empty")]
    remounts: &'a [RemountCandidate],
    #[serde(skip_serializing_if = "<[RemountResult]>::is_empty")]
    remount_results: &'a [RemountResult],
    notices: &'a [String],
    kept: &'a [String],
    removed: &'a [String],
    #[serde(skip_serializing_if = "<[directories::DirectoryReport]>::is_empty")]
    directories: &'a [directories::DirectoryReport],
}

impl<'a> DiskReport<'a> {
    pub(super) fn installation(plan: &'a DirectoryPlan) -> Option<Self> {
        (!plan.reports.is_empty()).then_some(Self {
            withdrawing: false,
            activations: &[],
            remounts: &[],
            remount_results: &[],
            notices: &[],
            kept: &[],
            removed: &[],
            directories: &plan.reports,
        })
    }
}

impl DisksPlan {
    pub(super) fn report<'a>(&'a self, plan: &'a DirectoryPlan) -> DiskReport<'a> {
        DiskReport {
            withdrawing: self.withdrawing,
            activations: &self.starts,
            remounts: &self.remounts,
            remount_results: &self.remount_results,
            notices: &self.notices,
            kept: &self.kept,
            removed: &self.removed,
            directories: &plan.reports,
        }
    }

    pub(super) fn directory_plan(&self) -> io::Result<DirectoryPlan> {
        let Some(config) = &self.config else {
            return Ok(DirectoryPlan::default());
        };
        let directories = DirectoryPlan::from_layout(config, &self.expected, false)?;
        directories.check_other_mounts(&self.external_mountpoints, &self.planned_native_units)?;
        Ok(directories)
    }

    pub(crate) fn verify(&self) -> io::Result<()> {
        if read_fstab()? != self.original {
            return Err(invalid("/etc/fstab changed after disk planning"));
        }
        self.verify_devices()?;
        self.recheck_starts().map(|_| ())
    }

    pub(crate) fn validate(&self, path: &Path) -> io::Result<()> {
        // Check both existing directories and missing ancestors again just before the
        // staged file becomes visible. Earlier resource writes may have populated them.
        let starts = self.recheck_starts()?;
        mount::validate(path, &starts)
    }

    pub(crate) fn activate(&mut self, remount: Option<&RemountPolicy>) -> io::Result<()> {
        if read_fstab()?.as_deref() != Some(&self.contents) {
            return Err(invalid("/etc/fstab changed before disk activation"));
        }
        self.verify_devices()?;
        for action in self.recheck_starts()? {
            action.run().map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", action.entry_key))
            })?;
        }
        if let Some(action) = self.recheck_starts()?.first() {
            return Err(invalid(format!(
                "{} became inactive during apply; rerun dotm apply",
                action.entry_key
            )));
        }
        self.apply_remounts(remount)
    }

    fn apply_remounts(&mut self, policy: Option<&RemountPolicy>) -> io::Result<()> {
        self.remount_results.clear();
        if self.remounts.is_empty() {
            return Ok(());
        }
        let live = LiveMounts::read()?;
        let mut failures = Vec::new();
        for candidate in &self.remounts {
            if !policy.is_some_and(|policy| policy.allows(&candidate.mountpoint)) {
                self.remount_results.push(RemountResult {
                    mountpoint: candidate.mountpoint.clone(),
                    status: RemountStatus::Skipped,
                    error: None,
                });
                continue;
            }
            let result = self
                .expected
                .iter()
                .find(|entry| entry.managed.entry_key == candidate.entry_key)
                .ok_or_else(|| invalid("remount entry is missing from disk plan"))
                .and_then(|entry| live.remount(entry, &candidate.before, &candidate.after));
            match result {
                Ok(()) => self.remount_results.push(RemountResult {
                    mountpoint: candidate.mountpoint.clone(),
                    status: RemountStatus::Remounted,
                    error: None,
                }),
                Err(error) => {
                    let message = error.to_string();
                    failures.push(format!("{}: {message}", candidate.mountpoint));
                    self.remount_results.push(RemountResult {
                        mountpoint: candidate.mountpoint.clone(),
                        status: RemountStatus::Failed,
                        error: Some(message),
                    });
                }
            }
        }
        if !failures.is_empty() {
            return Err(io::Error::other(format!(
                "remount failed: {}",
                failures.join("; ")
            )));
        }
        Ok(())
    }

    fn recheck_starts(&self) -> io::Result<Vec<Activation>> {
        let needed = forecast(
            &self.expected,
            &self.sources,
            &self.external_mountpoints,
            &self.planned_native_units,
        )?
        .0;
        mount::ensure_no_new_starts(&self.starts, &needed)?;
        Ok(needed)
    }

    fn verify_devices(&self) -> io::Result<()> {
        if let Some(config) = &self.config {
            let (binding, expected) = resolve_live(config, &self.host)?;
            if self.binding != binding || self.expected != expected {
                return Err(invalid(
                    "disk binding or filesystem identity changed after planning",
                ));
            }
            verify_selectors(&expected, &self.sources)?;
        }
        Ok(())
    }
}

pub(crate) fn plan(
    config: Option<&DisksConfig>,
    host: &str,
    previous: &[ManagedEntry],
    planned_native_units: BTreeSet<String>,
) -> io::Result<DisksPlan> {
    let original = read_fstab()?;
    let existing = as_fstab_text(original.as_deref())?;
    if config.is_none() && !previous.is_empty() && original.is_none() {
        return Err(invalid(
            "/etc/fstab is missing while disks uses a recorded fence",
        ));
    }
    let (binding, expected) = config.map_or_else(
        || Ok((None, Vec::new())),
        |config| resolve_live(config, host),
    )?;
    let merged = fstab::merge(
        existing,
        config.map(|_| expected.as_slice()),
        previous,
        canonical_device_path,
    )?;
    verify_selectors(&expected, &merged.sources)?;
    let (starts, mounted) = forecast(
        &expected,
        &merged.sources,
        &merged.external_mountpoints,
        &planned_native_units,
    )?;
    let mut remounts = Vec::new();
    let mut notices = Vec::new();
    for change in merged.option_changes {
        if mounted.iter().any(|mount| mount == &change.mountpoint) {
            notices.push(format!(
                "{} is already mounted; changed options take effect on remount or reboot",
                change.mountpoint
            ));
            remounts.push(RemountCandidate {
                entry_key: change.entry_key,
                mountpoint: change.mountpoint,
                before: change.before,
                after: change.after,
            });
        }
    }
    for change in merged.identity_changes {
        if mounted.iter().any(|mount| mount == &change.mountpoint) {
            notices.push(format!(
                "{} changed {}; handle separately instead of remounting",
                change.mountpoint,
                change.reasons.join(", ")
            ));
        }
    }
    notices.extend(merged.removed.iter().map(|key| {
        format!("{key} will be removed from /etc/fstab; an active mount or swap remains until manually deactivated or rebooted")
    }));
    Ok(DisksPlan {
        original,
        contents: merged.contents.into_bytes(),
        entries: merged.entries,
        starts,
        remounts,
        remount_results: Vec::new(),
        notices,
        kept: merged.released,
        removed: merged.removed,
        withdrawing: config.is_none(),
        config: config.cloned(),
        host: host.to_owned(),
        binding,
        expected,
        sources: merged.sources,
        external_mountpoints: merged.external_mountpoints,
        planned_native_units,
    })
}

pub(crate) fn read_fstab() -> io::Result<Option<Vec<u8>>> {
    let path = Path::new(FSTAB);
    let Some(parent) = super::open_parent(path)? else {
        return Ok(None);
    };
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file: File = match openat(&parent, "fstab", flags, Mode::empty()) {
        Ok(file) => file.into(),
        Err(Errno::ENOENT) => return Ok(None),
        Err(Errno::ELOOP) => return Err(invalid("/etc/fstab must not be a symbolic link")),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FSTAB_BYTES {
        return Err(invalid(format!(
            "/etc/fstab must be a regular file up to {MAX_FSTAB_BYTES} bytes"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FSTAB_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FSTAB_BYTES {
        return Err(invalid(format!(
            "/etc/fstab exceeds {MAX_FSTAB_BYTES} bytes"
        )));
    }
    Ok(Some(bytes))
}

pub(crate) fn installed_entries(
    config: &DisksConfig,
    host: &str,
) -> io::Result<(Vec<ManagedEntry>, DirectoryPlan)> {
    let binding = binding::read_binding(host)?
        .ok_or_else(|| invalid("disk installation binding is missing"))?;
    let expected = layout(config, Some(&binding), |disk, partition, bound| {
        let bound = bound
            .filter(|bound| bound.fs == partition.fs)
            .ok_or_else(|| {
                invalid(format!(
                    "installation binding is missing or mismatched for {}:{}",
                    disk.name, partition.name
                ))
            })?;
        Ok(Device {
            path: String::new(),
            uuid: bound.uuid.clone(),
            partuuid: bound.partuuid.clone(),
            fs: bound.fs.clone(),
            label: None,
            partlabel: None,
        })
    })?;
    let original = read_fstab()?;
    let existing = as_fstab_text(original.as_deref())?;
    let entries = fstab::installed_ownership(existing, &expected)?;
    let directories = DirectoryPlan::from_layout(config, &expected, true)?;
    Ok((entries, directories))
}

fn canonical_device_path(source: &str) -> Option<String> {
    let path = Path::new(source);
    if !path.starts_with("/dev/") {
        return None;
    }
    std::fs::canonicalize(path)
        .ok()?
        .into_os_string()
        .into_string()
        .ok()
}

fn as_fstab_text(contents: Option<&[u8]>) -> io::Result<&str> {
    std::str::from_utf8(contents.unwrap_or_default())
        .map_err(|_| invalid("/etc/fstab must be UTF-8"))
}

fn resolve_live(config: &DisksConfig, host: &str) -> io::Result<(Option<Binding>, Vec<Entry>)> {
    let binding = binding::read_binding(host)?;
    let mut devices = BTreeMap::new();
    let entries = layout(config, binding.as_ref(), |disk, partition, bound| {
        let device = binding::resolve(&disk.name, partition, bound, &LiveProbe)?;
        if let Some((other_disk, other_partition)) =
            devices.insert(device.path.clone(), (&disk.name, &partition.name))
        {
            return Err(invalid(format!(
                "{}:{} and {other_disk}:{other_partition} resolve to the same block device",
                disk.name, partition.name
            )));
        }
        Ok(device)
    })?;
    Ok((binding, entries))
}

fn layout<'a>(
    config: &'a DisksConfig,
    binding: Option<&Binding>,
    mut identify: impl FnMut(
        &'a DisksDisk,
        &'a DisksPartition,
        Option<&Partition>,
    ) -> io::Result<Device>,
) -> io::Result<Vec<Entry>> {
    let mut result = Vec::new();
    for disk in &config.disks {
        for partition in &disk.partitions {
            let bound = binding.and_then(|binding| binding.partition(&disk.name, &partition.name));
            let device = identify(disk, partition, bound)?;
            for mount in &partition.mounts {
                let (target, entry_key, kind) = match &mount.path {
                    Some(path) => (path.clone(), path.clone(), EntryKind::Mount),
                    None => {
                        let key = if device.uuid.is_empty() {
                            format!(
                                "swap-partuuid:{}",
                                device
                                    .partuuid
                                    .as_deref()
                                    .expect("validated binding")
                                    .to_ascii_lowercase()
                            )
                        } else {
                            format!("swap:{}", device.uuid.to_ascii_lowercase())
                        };
                        ("none".into(), key, EntryKind::Swap)
                    }
                };
                let mut options = mount.options.clone();
                if target == "/boot" && device.fs == "vfat" {
                    install_boot_masks(&mut options)?;
                }
                result.push(Entry {
                    managed: ManagedEntry {
                        entry_key,
                        disk_name: disk.name.clone(),
                        is_system_disk: disk.is_system_disk,
                        kind,
                    },
                    target,
                    subvol: mount.subvol.clone(),
                    options,
                    device: device.clone(),
                });
            }
        }
    }
    Ok(result)
}

fn install_boot_masks(options: &mut Vec<String>) -> io::Result<()> {
    if options.iter().any(|option| option == "ro") {
        return Err(invalid("the /boot ESP must be writable"));
    }
    let mut masks = BTreeMap::new();
    for option in options.iter() {
        let Some((name, value)) = option.split_once('=') else {
            continue;
        };
        if !matches!(name, "umask" | "fmask" | "dmask") {
            continue;
        }
        let mask = u16::from_str_radix(value, 8)
            .ok()
            .filter(|_| {
                (3..=4).contains(&value.len())
                    && value.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
            })
            .ok_or_else(|| invalid(format!("invalid /boot ESP permission mask {option:?}")))?;
        if masks.insert(name, mask).is_some() {
            return Err(invalid(format!(
                "duplicate /boot ESP permission mask {name}"
            )));
        }
    }
    if masks.contains_key("umask") && masks.len() > 1 {
        return Err(invalid(
            "the /boot ESP cannot combine umask with fmask or dmask",
        ));
    }
    if masks.values().any(|mask| mask & 0o022 != 0o022) {
        return Err(invalid(
            "the /boot ESP masks must prevent group and other writes (0022)",
        ));
    }
    let default = match (masks.contains_key("fmask"), masks.contains_key("dmask")) {
        _ if masks.contains_key("umask") => return Ok(()),
        (false, false) => "umask=0077",
        (false, true) => "fmask=0077",
        (true, false) => "dmask=0077",
        (true, true) => return Ok(()),
    };
    options.push(default.into());
    Ok(())
}

fn verify_selectors(expected: &[Entry], sources: &[String]) -> io::Result<()> {
    let mut verified = BTreeMap::new();
    for (entry, source) in expected.iter().zip(sources) {
        if let Some(partuuid) = source.strip_prefix("PARTUUID=") {
            let partuuid = fstab::unquote(partuuid);
            if verified.insert(partuuid, &entry.device.path).is_none() {
                binding::verify_partuuid(&entry.device, partuuid)?;
            }
        }
    }
    Ok(())
}

fn forecast(
    entries: &[Entry],
    sources: &[String],
    external_mountpoints: &[String],
    planned_native_units: &BTreeSet<String>,
) -> io::Result<(Vec<Activation>, Vec<String>)> {
    if entries.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mounts = LiveMounts::read()?;
    mounts.validate_ancestors(entries, external_mountpoints)?;
    mounts.validate_native_ancestors(entries, planned_native_units, mount::system_mount_units)?;
    let mut starts = Vec::new();
    let mut mounted = Vec::new();
    for (entry, source) in entries.iter().zip(sources) {
        if let Some(action) = mounts.forecast(entry, source)? {
            starts.push(action);
        } else if entry.managed.kind == EntryKind::Mount && mounts.mounted(entry)? {
            mounted.push(entry.target.clone());
        }
    }
    // Parent mountpaths precede children. Swap jobs have no path dependencies.
    starts.sort_by(|a, b| a.mountpoint.cmp(&b.mountpoint));
    Ok((starts, mounted))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unbound_fat_boot_requires_safe_masks_but_other_fat_mountpoints_do_not() {
        use crate::build::SourceLocation;
        use crate::bundle::DisksMount;

        let mut config = DisksConfig {
            source: SourceLocation {
                path: "hosts/old/disks.rb".into(),
                line: 1,
                builtin: false,
            },
            disks: vec![DisksDisk {
                name: "old".into(),
                is_system_disk: true,
                partitions: vec![DisksPartition {
                    name: "esp".into(),
                    fs: "vfat".into(),
                    label: Some("OLD ESP".into()),
                    fslabel: None,
                    mounts: vec![DisksMount {
                        path: Some("/boot".into()),
                        subvol: None,
                        options: vec!["umask=0000".into()],
                        directories: Vec::new(),
                    }],
                }],
            }],
        };
        let identify = |_: &DisksDisk, _: &DisksPartition, bound: Option<&Partition>| {
            assert!(bound.is_none());
            Ok(Device {
                path: "/dev/vda1".into(),
                uuid: "1234-ABCD".into(),
                partuuid: None,
                fs: "vfat".into(),
                label: None,
                partlabel: Some("OLD ESP".into()),
            })
        };
        let error = layout(&config, None, identify).unwrap_err();
        assert!(error.to_string().contains("/boot"));

        config.disks[0].partitions[0].mounts[0].options.clear();
        assert_eq!(
            layout(&config, None, identify).unwrap()[0].options,
            ["umask=0077"]
        );

        let mount = &mut config.disks[0].partitions[0].mounts[0];
        mount.path = Some("/media/storage".into());
        mount.options.push("umask=0000".into());
        assert_eq!(
            layout(&config, None, identify).unwrap()[0].options,
            ["umask=0000"]
        );
    }

    #[test]
    fn esp_does_not_accept_readonly_writable_or_conflicting_masks() {
        for rejected in [
            ["ro", "umask=0077"],
            ["rw", "umask=0000"],
            ["umask=0077", "fmask=0022"],
            ["fmask=0022", "dmask=0002"],
        ] {
            let mut options = rejected.map(str::to_owned).to_vec();
            assert!(
                install_boot_masks(&mut options)
                    .unwrap_err()
                    .to_string()
                    .contains("/boot")
            );
        }
        let mut partial = vec!["fmask=0022".to_owned()];
        install_boot_masks(&mut partial).unwrap();
        assert_eq!(partial, ["fmask=0022", "dmask=0077"]);
        let mut plain = Vec::new();
        install_boot_masks(&mut plain).unwrap();
        assert_eq!(plain, ["umask=0077"]);
    }
}
