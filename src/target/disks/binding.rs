use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::Mode;
use serde::Deserialize;

use crate::bundle::DisksPartition;

use super::{Device, invalid};

pub(super) const BLKID: &str = "/usr/bin/blkid";
const BINDING: &str = "/var/lib/dotm/disk-binding.json";
const MAX_BINDING_BYTES: u64 = 2 * 1024 * 1024;

pub(super) trait BlockProbe {
    fn scan(&self, tag: &str, value: &str) -> io::Result<Vec<String>>;
    fn metadata(&self, path: &str) -> io::Result<Device>;
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    schema: u32,
    host: String,
    partitions: Vec<Partition>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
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
    let path = Path::new(BINDING);
    let Some(parent) = super::super::open_parent(path)? else {
        return Ok(None);
    };
    let metadata = parent.metadata()?;
    if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(invalid(format!(
            "{BINDING} must reside in a protected root:root directory"
        )));
    }
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file: File = match openat(&parent, "disk-binding.json", flags, Mode::empty()) {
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
    parse_binding(&data, host).map(Some)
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
            if !path.starts_with("/dev/")
                || !std::os::unix::fs::FileTypeExt::is_block_device(
                    &std::fs::metadata(&path)?.file_type(),
                )
            {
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
}
