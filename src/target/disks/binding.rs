use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, openat};
use nix::sys::stat::{Mode, major, minor};
use nix::unistd::{AccessFlags, Gid, Uid, faccessat, fchown};
use serde::{Deserialize, Serialize};

use crate::bundle::DisksPartition;

use super::{Device, invalid};

pub(super) const BLKID: &str = "/usr/bin/blkid";
const BINDING: &str = "/var/lib/dotm/disk-binding.json";
const BINDING_NAME: &str = "disk-binding.json";
const MAX_BINDING_BYTES: u64 = 2 * 1024 * 1024;

pub(super) trait BlockProbe {
    fn scan(&self, tag: &str, value: &str) -> io::Result<Vec<String>>;
    fn metadata(&self, path: &str) -> io::Result<Device>;
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    schema: u32,
    host: String,
    partitions: Vec<Partition>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Partition {
    pub(super) disk: String,
    pub(super) partition: String,
    pub(super) fs: String,
    #[serde(default)]
    pub(super) uuid: String,
    pub(super) partuuid: Option<String>,
}

impl Binding {
    pub(super) fn partition(&self, disk: &str, partition: &str) -> Option<&Partition> {
        self.partitions
            .iter()
            .find(|entry| entry.disk == disk && entry.partition == partition)
    }
}

pub(super) fn read_binding(host: &str) -> io::Result<Option<Binding>> {
    let Some(parent) = binding_parent()? else {
        return Ok(None);
    };
    Ok(read_binding_file(&parent, host)?.map(|file| file.binding))
}

fn binding_parent() -> io::Result<Option<File>> {
    let Some(parent) = super::super::open_parent(Path::new(BINDING))? else {
        return Ok(None);
    };
    let metadata = parent.metadata()?;
    if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(invalid(format!(
            "{BINDING} must reside in a protected root:root directory"
        )));
    }
    Ok(Some(parent))
}

fn check_binding_writable(parent: &File) -> io::Result<()> {
    faccessat(parent, ".", AccessFlags::W_OK, AtFlags::AT_EACCESS).map_err(|error| {
        io::Error::new(io::Error::from(error).kind(), format!("{BINDING}: {error}"))
    })
}

struct BindingFile {
    binding: Binding,
    bytes: Vec<u8>,
    identity: (u64, u64),
}

fn verify_binding_snapshot(
    expected: Option<&BindingFile>,
    current: Option<&BindingFile>,
) -> io::Result<()> {
    match (expected, current) {
        (None, None) => Ok(()),
        (Some(expected), Some(current))
            if expected.identity == current.identity && expected.bytes == current.bytes =>
        {
            Ok(())
        }
        _ => Err(invalid(format!(
            "{BINDING} changed during disk provisioning"
        ))),
    }
}

fn read_binding_file(parent: &File, host: &str) -> io::Result<Option<BindingFile>> {
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file: File = match openat(parent, BINDING_NAME, flags, Mode::empty()) {
        Ok(file) => file.into(),
        Err(Errno::ENOENT) => return Ok(None),
        Err(Errno::ELOOP) => return Err(invalid(format!("{BINDING} must not be a symbolic link"))),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != 0
        || metadata.gid() != 0
        || metadata.mode() & 0o7777 != 0o600
        || metadata.len() > MAX_BINDING_BYTES
    {
        return Err(invalid(format!(
            "{BINDING} must be a root:root regular file with mode 0600 and at most {MAX_BINDING_BYTES} bytes"
        )));
    }
    let mut data = Vec::new();
    file.take(MAX_BINDING_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BINDING_BYTES {
        return Err(invalid(format!(
            "{BINDING} exceeds {MAX_BINDING_BYTES} bytes"
        )));
    }
    Ok(Some(BindingFile {
        binding: parse_binding(&data, host)?,
        bytes: data,
        identity: (metadata.dev(), metadata.ino()),
    }))
}

/// A binding check for one selected whole disk. The caller holds the host apply lock.
pub struct DiskProvisionBinding {
    host: String,
    disk: String,
    device: PathBuf,
    identity: ProvisionDisk,
    previous: Option<BindingFile>,
}

/// One partition verified by the disk runtime before the binding update.
pub struct DiskProvisionPartition {
    pub name: String,
    pub fs: String,
    pub path: PathBuf,
    pub uuid: String,
    pub partuuid: String,
}

#[derive(Eq, PartialEq)]
struct ProvisionDisk {
    sysfs: PathBuf,
    sequence: u64,
}

impl ProvisionDisk {
    fn read(device: &Path) -> io::Result<Self> {
        let sysfs = block_sysfs(device)?;
        if sysfs.join("partition").try_exists()? {
            return Err(invalid(format!("{} is not a whole disk", device.display())));
        }
        let sequence = fs::read_to_string(sysfs.join("diskseq"))?
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|seq| *seq > 0)
            .ok_or_else(|| invalid(format!("invalid disk sequence for {}", device.display())))?;
        Ok(Self { sysfs, sequence })
    }

    fn contains(&self, path: &Path) -> io::Result<PathBuf> {
        let part = block_sysfs(path)?;
        if part.parent() != Some(self.sysfs.as_path()) || !part.join("partition").try_exists()? {
            return Err(invalid(format!(
                "{} is not a partition of the selected disk",
                path.display()
            )));
        }
        Ok(part)
    }
}

fn block_sysfs(path: &Path) -> io::Result<PathBuf> {
    let canonical = fs::canonicalize(path)?;
    let metadata = fs::metadata(&canonical)?;
    if !canonical.starts_with("/dev/") || !metadata.file_type().is_block_device() {
        return Err(invalid(format!("{} is not a block device", path.display())));
    }
    let device = metadata.rdev();
    fs::canonicalize(format!(
        "/sys/dev/block/{}:{}",
        major(device),
        minor(device)
    ))
}

impl DiskProvisionBinding {
    /// Check that the existing binding can be published and does not identify a different disk.
    pub fn prepare(host: &str, disk: &str, device: &Path) -> io::Result<Self> {
        if !nix::unistd::geteuid().is_root() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "disk provisioning requires root",
            ));
        }
        if !valid_name(disk) {
            return Err(invalid(format!("invalid logical disk name {disk:?}")));
        }
        let identity = ProvisionDisk::read(device)?;
        let previous = if let Some(parent) = binding_parent()? {
            let previous = read_binding_file(&parent, host)?;
            if let Some(previous) = &previous {
                check_binding_writable(&parent)?;
                check_previous_bindings(&previous.binding, disk, &identity)?;
            }
            previous
        } else {
            None
        };
        Ok(Self {
            host: host.into(),
            disk: disk.into(),
            device: device.into(),
            identity,
            previous,
        })
    }

    pub fn will_update(&self) -> bool {
        self.previous.is_some()
    }

    /// Recheck current bindings after confirmation and after acquiring the whole-disk lock.
    /// Call immediately before the first destructive write.
    pub fn verify_before_write(&self) -> io::Result<()> {
        self.verify_device()?;
        if let Some(previous) = &self.previous {
            check_previous_bindings(&previous.binding, &self.disk, &self.identity)?;
        }
        let parent = binding_parent()?;
        let current = parent
            .as_ref()
            .map(|parent| read_binding_file(parent, &self.host))
            .transpose()?
            .flatten();
        verify_binding_snapshot(self.previous.as_ref(), current.as_ref())?;
        if let Some(parent) = parent.filter(|_| current.is_some()) {
            check_binding_writable(&parent)?;
        }
        self.verify_device()
    }

    /// Re-read the real partition identities and replace just this disk's records.
    /// The caller still holds both the host apply lock and the whole-disk lock.
    pub fn publish(self, partitions: &[DiskProvisionPartition]) -> io::Result<()> {
        self.verify_device()?;
        let mut seen = BTreeSet::new();
        let mut records = Vec::new();
        for partition in partitions {
            let (sysfs, record) = self.verified_partition(partition)?;
            if !seen.insert(sysfs) {
                return Err(invalid(
                    "a provisioned partition was supplied more than once",
                ));
            }
            records.push(record);
        }
        let mut actual = BTreeSet::new();
        for entry in fs::read_dir(&self.identity.sysfs)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.path().join("partition").try_exists()? {
                actual.insert(entry.path());
            }
        }
        if seen.is_empty() || seen != actual {
            return Err(invalid(
                "verified results do not cover the selected disk's partitions",
            ));
        }

        let parent = binding_parent()?;
        let current = parent
            .as_ref()
            .map(|parent| read_binding_file(parent, &self.host))
            .transpose()?
            .flatten();
        verify_binding_snapshot(self.previous.as_ref(), current.as_ref())?;
        let (Some(current), Some(parent)) = (current, parent) else {
            return self.verify_device();
        };
        let bytes = replacement_binding(current.binding, &self.disk, records)?;
        let directory: File = openat(
            &parent,
            ".",
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
            Mode::empty(),
        )?
        .into();
        let parent_path = super::super::descriptor_path(&directory);
        let mut temporary = tempfile::NamedTempFile::new_in(&parent_path)?;
        fchown(
            temporary.as_file(),
            Some(Uid::from_raw(0)),
            Some(Gid::from_raw(0)),
        )?;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        self.verify_device()?;
        let current_parent = binding_parent()?.ok_or_else(|| {
            invalid(format!(
                "{BINDING} parent disappeared during disk provisioning"
            ))
        })?;
        let expected_parent = directory.metadata()?;
        let actual_parent = current_parent.metadata()?;
        if (expected_parent.dev(), expected_parent.ino())
            != (actual_parent.dev(), actual_parent.ino())
        {
            return Err(invalid(format!(
                "{BINDING} parent changed during disk provisioning"
            )));
        }
        let rechecked = read_binding_file(&current_parent, &self.host)?;
        verify_binding_snapshot(self.previous.as_ref(), rechecked.as_ref())?;
        temporary
            .persist(parent_path.join(BINDING_NAME))
            .map_err(|error| error.error)?;
        directory.sync_all().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("{BINDING} was replaced, but directory synchronization failed: {error}"),
            )
        })
    }

    fn verified_partition(
        &self,
        partition: &DiskProvisionPartition,
    ) -> io::Result<(PathBuf, Partition)> {
        let path = fs::canonicalize(&partition.path)?;
        let sysfs = self.identity.contains(&path)?;
        let path = path
            .to_str()
            .ok_or_else(|| invalid("non-UTF-8 partition path"))?;
        let actual = LiveProbe.metadata(path)?;
        let partuuid = actual
            .partuuid
            .as_deref()
            .ok_or_else(|| invalid(format!("{path} is missing its partition identifier")))?;
        if actual.fs != partition.fs
            || !actual.uuid.eq_ignore_ascii_case(&partition.uuid)
            || !partuuid.eq_ignore_ascii_case(&partition.partuuid)
            || !valid_name(&partition.name)
            || !valid_uuid(&actual.uuid, &actual.fs)
            || !valid_partuuid(partuuid)
            || unique(&LiveProbe, "UUID", &actual.uuid)? != path
            || unique(&LiveProbe, "PARTUUID", partuuid)? != path
            || self.identity.contains(Path::new(path))? != sysfs
        {
            return Err(invalid(format!("{path} changed after formatting")));
        }
        Ok((
            sysfs,
            Partition {
                disk: self.disk.clone(),
                partition: partition.name.clone(),
                fs: actual.fs,
                uuid: actual.uuid,
                partuuid: actual.partuuid,
            },
        ))
    }

    fn verify_device(&self) -> io::Result<()> {
        if ProvisionDisk::read(&self.device)? != self.identity {
            return Err(invalid("selected disk changed during provisioning"));
        }
        Ok(())
    }
}

fn check_previous_bindings(
    binding: &Binding,
    logical: &str,
    disk: &ProvisionDisk,
) -> io::Result<()> {
    for entry in &binding.partitions {
        check_previous_partition(entry, logical, disk)?;
    }
    Ok(())
}

fn check_previous_partition(
    entry: &Partition,
    logical: &str,
    disk: &ProvisionDisk,
) -> io::Result<()> {
    let mut matched = None;
    for (tag, id) in [
        ("UUID", Some(entry.uuid.as_str())),
        ("PARTUUID", entry.partuuid.as_deref()),
    ] {
        let Some(id) = id.filter(|value| !value.is_empty()) else {
            continue;
        };
        let paths = LiveProbe.scan(tag, id)?;
        if entry.disk != logical {
            for path in paths {
                let sysfs = block_sysfs(Path::new(&path))?;
                if sysfs == disk.sysfs || sysfs.parent() == Some(disk.sysfs.as_path()) {
                    return Err(invalid(format!(
                        "{path} on the selected disk is already bound to {}/{} via {tag}={id}",
                        entry.disk, entry.partition
                    )));
                }
            }
            continue;
        }
        let path = match paths.as_slice() {
            [] => continue,
            [path] => path,
            _ => {
                return Err(invalid(format!(
                    "existing {tag}={id} matches multiple devices"
                )));
            }
        };
        let partition = disk.contains(Path::new(path)).map_err(|error| {
            invalid(format!(
                "existing binding {}/{} via {tag}={id}: {error}",
                entry.disk, entry.partition
            ))
        })?;
        if matched
            .as_ref()
            .is_some_and(|previous| previous != &partition)
        {
            return Err(invalid(format!(
                "existing identifiers for {}/{} select different partitions",
                entry.disk, entry.partition
            )));
        }
        matched = Some(partition);
    }
    Ok(())
}

fn replacement_binding(
    mut binding: Binding,
    disk: &str,
    partitions: Vec<Partition>,
) -> io::Result<Vec<u8>> {
    binding
        .partitions
        .retain(|partition| partition.disk != disk);
    binding.partitions.extend(partitions);
    let mut bytes = serde_json::to_vec_pretty(&binding).map_err(io::Error::other)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_BINDING_BYTES {
        return Err(invalid(format!(
            "{BINDING} exceeds {MAX_BINDING_BYTES} bytes"
        )));
    }
    parse_binding(&bytes, &binding.host)?;
    Ok(bytes)
}

fn parse_binding(data: &[u8], host: &str) -> io::Result<Binding> {
    let binding: Binding =
        serde_json::from_slice(data).map_err(|error| invalid(format!("{BINDING}: {error}")))?;
    if binding.schema != 1 || binding.host != host || binding.partitions.is_empty() {
        return Err(invalid(format!(
            "{BINDING}: invalid schema or host mismatch for {host:?}"
        )));
    }
    let mut keys = BTreeSet::new();
    let mut uuids = BTreeSet::new();
    let mut partuuids = BTreeSet::new();
    for entry in &binding.partitions {
        let uuid = entry.uuid.to_ascii_lowercase();
        let partuuid = entry.partuuid.as_ref().map(|id| id.to_ascii_lowercase());
        if !valid_name(&entry.disk)
            || !valid_name(&entry.partition)
            || !keys.insert((&entry.disk, &entry.partition))
            || !matches!(
                entry.fs.as_str(),
                "btrfs" | "ext4" | "xfs" | "vfat" | "swap"
            )
            || (!uuid.is_empty() && (!valid_uuid(&uuid, &entry.fs) || !uuids.insert(uuid.clone())))
            || partuuid
                .as_ref()
                .is_some_and(|id| !valid_partuuid(id) || !partuuids.insert(id.clone()))
            || (uuid.is_empty() && partuuid.is_none())
        {
            return Err(invalid(format!(
                "{BINDING}: invalid or duplicate partition {}:{}",
                entry.disk, entry.partition
            )));
        }
    }
    Ok(binding)
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || b"_-".contains(&ch))
}

fn valid_uuid(uuid: &str, fs: &str) -> bool {
    groups(
        uuid,
        if fs == "vfat" {
            &[4, 4]
        } else {
            &[8, 4, 4, 4, 12]
        },
    )
}

fn valid_partuuid(uuid: &str) -> bool {
    groups(uuid, &[8, 4, 4, 4, 12]) || groups(uuid, &[8, 2])
}

fn groups(value: &str, lengths: &[usize]) -> bool {
    let parts = value.split('-').collect::<Vec<_>>();
    parts.len() == lengths.len()
        && parts.iter().zip(lengths).all(|(part, length)| {
            part.len() == *length && part.bytes().all(|ch| ch.is_ascii_hexdigit())
        })
}

pub(super) fn resolve(
    disk: &str,
    partition: &DisksPartition,
    binding: Option<&Partition>,
    probe: &impl BlockProbe,
) -> io::Result<Device> {
    let result = (|| {
        let (path, fslabel, partlabel) = if let Some(bound) = binding {
            if bound.fs != partition.fs {
                return Err(invalid(format!(
                    "binding filesystem is {}, declaration is {}",
                    bound.fs, partition.fs
                )));
            }
            let path = if bound.uuid.is_empty() {
                let partuuid = bound
                    .partuuid
                    .as_deref()
                    .ok_or_else(|| invalid("binding lacks a PARTUUID"))?;
                unique(probe, "PARTUUID", partuuid)?
            } else {
                unique(probe, "UUID", &bound.uuid)?
            };
            (path, None, None)
        } else {
            let fslabel = partition.fslabel.as_deref();
            let partlabel = partition.label.as_deref();
            let by_label = fslabel
                .map(|label| unique(probe, "LABEL", label))
                .transpose()?;
            let by_partlabel = partlabel
                .map(|label| unique(probe, "PARTLABEL", label))
                .transpose()?;
            if let (Some(a), Some(b)) = (&by_label, &by_partlabel)
                && a != b
            {
                return Err(invalid("LABEL and PARTLABEL must match the same device"));
            }
            let path = by_label.or(by_partlabel).ok_or_else(|| invalid(
                "no installed disk binding, declare a unique label: or generate the binding during installation"
            ))?;
            (path, fslabel, partlabel)
        };
        let device = probe.metadata(&path)?;
        if device.fs != partition.fs {
            return Err(invalid(format!(
                "{path} has filesystem {}, expected {}",
                device.fs, partition.fs
            )));
        }
        if !valid_uuid(&device.uuid, &device.fs)
            || device
                .partuuid
                .as_deref()
                .is_some_and(|id| !valid_partuuid(id))
        {
            return Err(invalid(format!(
                "{path} has an invalid filesystem UUID or PARTUUID"
            )));
        }
        if let Some(bound) = binding {
            if (!bound.uuid.is_empty() && !bound.uuid.eq_ignore_ascii_case(&device.uuid))
                || bound.partuuid.as_deref().is_some_and(|expected| {
                    !device
                        .partuuid
                        .as_deref()
                        .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
                })
            {
                return Err(invalid(format!(
                    "{path} no longer matches the installation binding"
                )));
            }
        } else if fslabel.is_some_and(|expected| device.label.as_deref() != Some(expected))
            || partlabel.is_some_and(|expected| device.partlabel.as_deref() != Some(expected))
        {
            return Err(invalid(format!("{path} label changed during detection")));
        }

        // The fstab writer may use the filesystem UUID even when a label or PARTUUID
        // provided the initial lookup. Confirm the generator would resolve it uniquely.
        if unique(probe, "UUID", &device.uuid)? != path {
            return Err(invalid(format!("{path} UUID changed during detection")));
        }
        Ok(device)
    })();
    result.map_err(|error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("disk {disk:?}, partition {:?}: {error}", partition.name),
        )
    })
}

fn unique(probe: &impl BlockProbe, tag: &str, value: &str) -> io::Result<String> {
    let mut devices = probe.scan(tag, value)?;
    if devices.len() != 1 {
        return Err(invalid(format!(
            "{tag}={value:?} matched {} devices, expected exactly one",
            devices.len()
        )));
    }
    Ok(devices.remove(0))
}

pub(super) struct LiveProbe;

impl BlockProbe for LiveProbe {
    fn scan(&self, tag: &str, value: &str) -> io::Result<Vec<String>> {
        let filter = format!("{tag}={value}");
        let Some(output) = blkid(&["-t", &filter, "-o", "device"])? else {
            return Ok(Vec::new());
        };
        let mut paths = Vec::new();
        for line in output.lines() {
            let path = std::fs::canonicalize(line)?;
            if !path.starts_with("/dev/") || !fs::metadata(&path)?.file_type().is_block_device() {
                return Err(invalid(format!(
                    "blkid identified a non-block device {line:?}"
                )));
            }
            let path = path
                .into_os_string()
                .into_string()
                .map_err(|_| invalid("blkid returned a non-UTF-8 device path"))?;
            paths.push(path);
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    fn metadata(&self, path: &str) -> io::Result<Device> {
        let output = blkid(&["-o", "json", "--", path])?
            .ok_or_else(|| invalid(format!("blkid could not identify {path}")))?;
        parse_metadata(&output, path)
    }
}

fn parse_metadata(output: &str, path: &str) -> io::Result<Device> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Response {
        Listed { blkid: Vec<HashMap<String, String>> },
        Single(HashMap<String, String>),
    }
    let response: Response = serde_json::from_str(output)
        .map_err(|error| invalid(format!("invalid blkid response for {path}: {error}")))?;
    let fields = match response {
        Response::Listed { mut blkid } if blkid.len() == 1 => blkid.remove(0),
        Response::Listed { .. } => {
            return Err(invalid(format!(
                "blkid did not return one device for {path}"
            )));
        }
        Response::Single(fields) => fields,
    };
    let value = |key: &str| {
        fields
            .get(key)
            .or_else(|| fields.get(&key.to_ascii_uppercase()))
            .filter(|value| !value.is_empty())
            .cloned()
    };
    Ok(Device {
        path: path.into(),
        uuid: value("uuid").ok_or_else(|| invalid(format!("{path} has no filesystem UUID")))?,
        fs: value("type").ok_or_else(|| invalid(format!("{path} has no filesystem type")))?,
        partuuid: value("partuuid"),
        label: value("label"),
        partlabel: value("partlabel"),
    })
}

pub(super) fn verify_partuuid(device: &Device, partuuid: &str) -> io::Result<()> {
    if unique(&LiveProbe, "PARTUUID", partuuid)? != device.path {
        return Err(invalid(format!(
            "PARTUUID={partuuid} no longer selects {}",
            device.path
        )));
    }
    Ok(())
}

fn blkid(args: &[&str]) -> io::Result<Option<String>> {
    // Without permissions blkid can silently return an empty (uncached) result.
    if !nix::unistd::geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "block device discovery requires root",
        ));
    }
    let output = Command::new(BLKID)
        .args(["-c", "/dev/null", "-d"])
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    if output.status.success() {
        return String::from_utf8(output.stdout)
            .map(Some)
            .map_err(|_| invalid("blkid produced invalid UTF-8"));
    }
    if output.status.code() == Some(2) && output.stderr.is_empty() && output.stdout.is_empty() {
        return Ok(None);
    }
    Err(invalid(format!(
        "blkid failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const UUID: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
    const PARTUUID: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";

    #[derive(Default)]
    struct Scan {
        matches: HashMap<(&'static str, &'static str), Vec<String>>,
    }

    impl BlockProbe for Scan {
        fn scan(&self, tag: &str, value: &str) -> io::Result<Vec<String>> {
            Ok(self
                .matches
                .iter()
                .find(|((key, identifier), _)| *key == tag && *identifier == value)
                .map(|(_, values)| values.clone())
                .unwrap_or_default())
        }

        fn metadata(&self, path: &str) -> io::Result<Device> {
            Ok(Device {
                path: path.into(),
                uuid: UUID.into(),
                partuuid: Some(PARTUUID.into()),
                fs: "ext4".into(),
                label: Some("DATA".into()),
                partlabel: Some("Linux DATA".into()),
            })
        }
    }

    fn declared() -> DisksPartition {
        DisksPartition {
            name: "media".into(),
            fs: "ext4".into(),
            label: None,
            fslabel: None,
            mounts: Vec::new(),
        }
    }

    fn fixture() -> Scan {
        Scan {
            matches: [
                (("UUID", UUID), vec!["/dev/vda2".into()]),
                (("PARTUUID", PARTUUID), vec!["/dev/vda2".into()]),
                (("LABEL", "DATA"), vec!["/dev/vda2".into()]),
                (("PARTLABEL", "Linux DATA"), vec!["/dev/vda2".into()]),
            ]
            .into(),
        }
    }

    #[test]
    fn prefers_bound_uuid_then_resolves_deferred_partuuid() {
        let probe = fixture();
        let mut binding = Partition {
            disk: "storage".into(),
            partition: "media".into(),
            fs: "ext4".into(),
            uuid: UUID.into(),
            partuuid: Some(PARTUUID.into()),
        };
        assert_eq!(
            resolve("storage", &declared(), Some(&binding), &probe)
                .unwrap()
                .path,
            "/dev/vda2"
        );
        binding.uuid.clear();
        assert_eq!(
            resolve("storage", &declared(), Some(&binding), &probe)
                .unwrap()
                .uuid,
            UUID
        );
    }

    #[test]
    fn rejects_duplicate_and_disagreeing_explicit_labels() {
        let mut probe = fixture();
        let mut declaration = declared();
        declaration.label = Some("Linux DATA".into());
        declaration.fslabel = Some("DATA".into());
        assert_eq!(
            resolve("storage", &declaration, None, &probe).unwrap().uuid,
            UUID
        );
        probe.matches.insert(
            ("LABEL", "DATA"),
            vec!["/dev/vda2".into(), "/dev/vdb2".into()],
        );
        assert!(
            resolve("storage", &declaration, None, &probe)
                .unwrap_err()
                .to_string()
                .contains("2 devices")
        );
        probe
            .matches
            .insert(("LABEL", "DATA"), vec!["/dev/vdb2".into()]);
        assert!(
            resolve("storage", &declaration, None, &probe)
                .unwrap_err()
                .to_string()
                .contains("same device")
        );
    }

    #[test]
    fn unbound_partition_requires_label_and_bound_failure_does_not_fall_back() {
        let probe = fixture();
        let mut declaration = declared();
        assert!(
            resolve("storage", &declaration, None, &probe)
                .unwrap_err()
                .to_string()
                .contains("label:")
        );
        declaration.fslabel = Some("DATA".into());
        let binding = Partition {
            disk: "storage".into(),
            partition: "media".into(),
            fs: "ext4".into(),
            uuid: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into(),
            partuuid: None,
        };
        assert!(resolve("storage", &declaration, Some(&binding), &probe).is_err());
    }

    #[test]
    fn replacing_one_disk_preserves_other_records_and_rechecks_identifier_uniqueness() {
        let original = serde_json::json!({
            "schema": 1,
            "host": "lab",
            "partitions": [
                {"disk": "system", "partition": "esp", "fs": "vfat", "uuid": "FEED-ABCD", "partuuid": PARTUUID},
                {"disk": "data", "partition": "old", "fs": "ext4", "uuid": UUID, "partuuid": "01234def-01"},
                {"disk": "system", "partition": "deferred", "fs": "ext4", "partuuid": "dddddddd-dddd-dddd-dddd-dddddddddddd"}
            ]
        });
        let original = parse_binding(&serde_json::to_vec(&original).unwrap(), "lab").unwrap();
        let replacement = Partition {
            disk: "data".into(),
            partition: "swap".into(),
            fs: "swap".into(),
            uuid: "dddddddd-dddd-dddd-dddd-dddddddddddd".into(),
            partuuid: Some("1234abcd-01".into()),
        };
        let bytes =
            replacement_binding(original.clone(), "data", vec![replacement.clone()]).unwrap();
        let result = parse_binding(&bytes, "lab").unwrap();
        assert_eq!(
            result.partitions,
            [
                original.partitions[0].clone(),
                original.partitions[2].clone(),
                replacement.clone()
            ]
        );
        let duplicate = Partition {
            partuuid: Some(PARTUUID.into()),
            ..replacement
        };
        assert!(
            replacement_binding(original, "data", vec![duplicate])
                .unwrap_err()
                .to_string()
                .contains("invalid or duplicate partition data:swap")
        );
    }

    #[test]
    fn snapshot_recheck_detects_replacement_content_and_existence_changes() {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schema": 1,
            "host": "lab",
            "partitions": [
                {"disk": "data", "partition": "media", "fs": "ext4", "uuid": UUID, "partuuid": PARTUUID}
            ]
        })).unwrap();
        let before = BindingFile {
            binding: parse_binding(&bytes, "lab").unwrap(),
            bytes,
            identity: (1, 2),
        };
        let mut after = BindingFile {
            binding: before.binding.clone(),
            bytes: before.bytes.clone(),
            identity: before.identity,
        };
        assert!(verify_binding_snapshot(None, None).is_ok());
        assert!(verify_binding_snapshot(Some(&before), Some(&after)).is_ok());
        assert!(verify_binding_snapshot(None, Some(&before)).is_err());
        assert!(verify_binding_snapshot(Some(&before), None).is_err());
        after.identity = (1, 3);
        assert!(verify_binding_snapshot(Some(&before), Some(&after)).is_err());
        after.identity = before.identity;
        after.bytes.push(b'\n');
        assert!(verify_binding_snapshot(Some(&before), Some(&after)).is_err());
    }
}
