use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::build::{Declaration, SourceLocation, systemd_path_escape};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisksConfig {
    pub source: SourceLocation,
    pub disks: Vec<DisksDisk>,
}

impl DisksConfig {
    pub(crate) fn uses_directories(&self) -> bool {
        self.disks
            .iter()
            .flat_map(|disk| &disk.partitions)
            .flat_map(|partition| &partition.mounts)
            .any(|mount| !mount.directories.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisksDisk {
    pub name: String,
    pub is_system_disk: bool,
    pub partitions: Vec<DisksPartition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisksPartition {
    pub name: String,
    pub fs: String,
    pub label: Option<String>,
    pub fslabel: Option<String>,
    pub mounts: Vec<DisksMount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisksMount {
    /// Absolute mountpoint, or no path for swap.
    pub path: Option<String>,
    pub subvol: Option<String>,
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<DisksDirectory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisksDirectory {
    /// Normalized path relative to the mountpoint, or "." for the mount root.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<DirectoryIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<DirectoryIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum DirectoryIdentity {
    Name(String),
    Id(u32),
}

impl DirectoryIdentity {
    fn valid(&self) -> bool {
        match self {
            Self::Name(name) => !name.is_empty() && !name.contains('\0'),
            Self::Id(id) => *id != u32::MAX,
        }
    }
}

pub(super) fn read_disks_config<C>(
    host: &str,
    declarations: &[Declaration<C>],
) -> Result<Option<DisksConfig>, String> {
    let mut matches = declarations.iter().filter(|entry| entry.kind == "disks");
    let Some(entry) = matches.next() else {
        return Ok(None);
    };
    let location = |entry: &Declaration<C>| format!("{}:{}", entry.source.path, entry.source.line);
    let at = location(entry);
    let issue = |message: &str| format!("{at}: {message}");
    if let Some(second) = matches.next() {
        return Err(issue(&format!(
            "disks already declared at {}",
            location(second)
        )));
    }
    let source = &entry.source;
    if !entry.arguments.is_empty()
        || entry.target_user.is_some()
        || entry.content.is_some()
        || !entry.feature_calls.is_empty()
        || entry.module_origin.is_some()
        || source.builtin
        || source.line == 0
        || (source.path != format!("hosts/{host}.rb")
            && source.path != format!("hosts/{host}/host.rb")
            && !(source.path == format!("hosts/{host}/disks.rb") && source.line == 1))
    {
        return Err(issue("invalid host disks declaration"));
    }
    let attributes = entry
        .attributes
        .get("disks")
        .filter(|_| entry.attributes.len() == 1)
        .ok_or_else(|| issue("missing or invalid disks attributes"))?;
    let disks = Vec::<DisksDisk>::deserialize(attributes)
        .map_err(|error| issue(&format!("invalid disks attributes: {error}")))?;
    let paths = validate_disks(&disks).map_err(|error| issue(&error))?;
    let directories = validate_directories(&disks, &paths).map_err(|error| issue(&error))?;
    check_conflicts(declarations, paths, &directories).map_err(|error| issue(&error))?;
    Ok(Some(DisksConfig {
        source: source.clone(),
        disks,
    }))
}

fn validate_disks(disks: &[DisksDisk]) -> Result<BTreeSet<&str>, String> {
    if disks.is_empty() {
        return Err("no disk declarations".to_owned());
    }
    let mut disk_names = BTreeSet::new();
    let mut partition_labels = BTreeSet::new();
    let mut filesystem_labels = BTreeSet::new();
    let mut paths = BTreeSet::new();
    for disk in disks {
        if !valid_name(&disk.name) || !disk_names.insert(&disk.name) {
            return Err(format!("invalid or duplicate disk name {:?}", disk.name));
        }
        if !(1..=128).contains(&disk.partitions.len()) {
            return Err(format!("invalid partition count for disk {:?}", disk.name));
        }
        let mut partition_names = BTreeSet::new();
        let mut system_disk = false;
        for partition in &disk.partitions {
            let issue = |message| {
                format!(
                    "disk {:?}, partition {:?}: {message}",
                    disk.name, partition.name
                )
            };
            if !valid_name(&partition.name) || !partition_names.insert(&partition.name) {
                return Err(issue("invalid or duplicate partition name"));
            }
            let fs = partition.fs.as_str();
            let label_limit = match fs {
                "xfs" => 12,
                "ext4" => 16,
                "btrfs" => 255,
                "vfat" => 11,
                "swap" => 15,
                _ => return Err(issue("unsupported filesystem")),
            };
            if partition.label.as_deref().is_some_and(|label| {
                !valid_label(label)
                    || label.contains('"')
                    || label.chars().count() > 36
                    || label.chars().any(|character| character > '\u{ffff}')
                    || !partition_labels.insert(label)
            }) {
                return Err(issue("invalid or duplicate partition label"));
            }
            if partition.fslabel.as_deref().is_some_and(|label| {
                !valid_label(label)
                    || label.len() > label_limit
                    || (fs == "vfat"
                        && (label == "NO NAME"
                            || !label.bytes().all(|byte| {
                                byte.is_ascii_uppercase()
                                    || byte.is_ascii_digit()
                                    || b" _-".contains(&byte)
                            })))
                    || !filesystem_labels.insert(label)
            }) {
                return Err(issue("invalid or duplicate filesystem label"));
            }
            if (fs == "swap" && partition.mounts.len() != 1)
                || (!matches!(fs, "btrfs" | "swap") && partition.mounts.len() > 1)
            {
                return Err(issue("invalid number of mount entries"));
            }
            for mount in &partition.mounts {
                match mount.path.as_deref() {
                    None if fs == "swap" => (),
                    Some(path) if fs != "swap" && valid_mount_path(path) && paths.insert(path) => {
                        system_disk |= path == "/";
                    }
                    _ => return Err(issue("invalid or duplicate mountpoint")),
                }
                match (fs, mount.subvol.as_deref()) {
                    ("btrfs", Some(name)) if valid_subvolume(name) => (),
                    (fs, None) if fs != "btrfs" => (),
                    _ => return Err(issue("invalid Btrfs subvolume name")),
                }
                if !valid_options(fs, &mount.options) {
                    return Err(issue("invalid filesystem mount options"));
                }
            }
        }
        if disk.is_system_disk != system_disk {
            return Err(format!(
                "invalid system disk marker for disk {:?}",
                disk.name
            ));
        }
    }
    Ok(paths)
}

fn validate_directories(
    disks: &[DisksDisk],
    mounts: &BTreeSet<&str>,
) -> Result<BTreeSet<PathBuf>, String> {
    let mut paths = BTreeSet::new();
    for partition in disks.iter().flat_map(|disk| &disk.partitions) {
        for mount in partition
            .mounts
            .iter()
            .filter(|mount| !mount.directories.is_empty())
        {
            let Some(mountpoint) = mount.path.as_deref() else {
                return Err("directories require a mounted filesystem".into());
            };
            if !matches!(partition.fs.as_str(), "ext4" | "xfs" | "btrfs")
                || mount.options.iter().any(|option| option == "ro")
            {
                return Err(format!(
                    "directories at {mountpoint:?} require a writable ext4, XFS or Btrfs filesystem"
                ));
            }
            let root = Path::new(mountpoint);
            for directory in &mount.directories {
                let relative = directory.path.as_str();
                if relative != "."
                    && (relative
                        .split('/')
                        .any(|part| matches!(part, "" | "." | ".."))
                        || relative.chars().any(char::is_control))
                {
                    return Err(format!(
                        "invalid directory path {relative:?} at {mountpoint:?}"
                    ));
                }
                if directory.mode.is_some_and(|mode| mode > 0o7777)
                    || [&directory.owner, &directory.group]
                        .into_iter()
                        .flatten()
                        .any(|identity| !identity.valid())
                {
                    return Err(format!(
                        "invalid attributes for directory {relative:?} at {mountpoint:?}"
                    ));
                }

                let path = if relative == "." {
                    root.to_owned()
                } else {
                    root.join(relative)
                };
                for ancestor in path.ancestors().take_while(|&path| path != root) {
                    if ancestor.to_str().is_some_and(|path| mounts.contains(path)) {
                        return Err(format!(
                            "directory {relative:?} at {mountpoint:?} crosses mount {ancestor:?}"
                        ));
                    }
                }
                if !paths.insert(path) {
                    return Err(format!(
                        "duplicate directory {relative:?} at {mountpoint:?}"
                    ));
                }
            }
        }
    }
    Ok(paths)
}

fn check_conflicts<C>(
    declarations: &[Declaration<C>],
    paths: BTreeSet<&str>,
    directories: &BTreeSet<PathBuf>,
) -> Result<(), String> {
    let mut mount_units = BTreeMap::new();
    for path in paths {
        let escaped = systemd_path_escape(path);
        mount_units.insert(format!("{escaped}.mount"), path);
        mount_units.insert(format!("{escaped}.automount"), path);
    }
    for entry in declarations {
        let Some(argument) = entry.arguments.first() else {
            continue;
        };
        // File paths may carry a default or force modifier. Either is still
        // a declaration that independently owns /etc/fstab.
        let argument = match argument.get("$dotm").and_then(Value::as_str) {
            Some("default" | "force") => argument.get("value"),
            _ => Some(argument),
        };
        let Some(argument) = argument.and_then(Value::as_str) else {
            continue;
        };
        let collision = match entry.kind.as_str() {
            "file" | "directory" | "symlink" if Path::new(argument) == Path::new("/etc/fstab") => {
                Some(format!("{} {argument:?}", entry.kind))
            }
            "file" | "directory" | "directory_tree" | "symlink"
                if directories.contains(Path::new(argument)) =>
            {
                Some(format!("{} {argument:?}", entry.kind))
            }
            "systemd_unit_file"
                if entry.attributes.get("scope").and_then(Value::as_str) == Some("system") =>
            {
                mount_units.get(argument).map(|path| {
                    let unit_file = match entry.arguments.get(1).and_then(Value::as_str) {
                        Some(fragment) => format!("/etc/systemd/system/{argument}.d/{fragment}"),
                        None => format!("/etc/systemd/system/{argument}"),
                    };
                    format!("systemd unit file {unit_file:?} for {path:?}")
                })
            }
            _ => None,
        };
        if let Some(collision) = collision {
            return Err(format!(
                "disks conflicts with {collision} declared at {}:{}",
                entry.source.path, entry.source.line
            ));
        }
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    name.len() <= 255
        && name
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.trim() == label
        && !label.contains(['/', '\\'])
        && !label.chars().any(char::is_control)
}

fn valid_mount_path(path: &str) -> bool {
    path == "/"
        || path.strip_prefix('/').is_some_and(|parts| {
            parts
                .split('/')
                .all(|part| !matches!(part, "" | "." | ".."))
                && !path.chars().any(char::is_control)
                && systemd_path_escape(path).len() + ".mount".len() <= 255
        })
}

fn valid_subvolume(name: &str) -> bool {
    name.as_bytes().split_first().is_some_and(|(&first, rest)| {
        let basic = |byte: u8| byte.is_ascii_alphanumeric() || b"_@".contains(&byte);
        name.len() <= 255
            && basic(first)
            && rest
                .iter()
                .all(|&byte| basic(byte) || b".-".contains(&byte))
    })
}

fn valid_options(fs: &str, options: &[String]) -> bool {
    if options == ["defaults"] {
        return true;
    }
    let mut groups = BTreeSet::new();
    fs != "swap"
        && !options.is_empty()
        && options.iter().all(|option| {
            let option = option.as_str();
            let (key, value) = option.split_once('=').unwrap_or((option, ""));
            let group = match (fs, key, value) {
                (_, "ro" | "rw", "") => "read/write",
                (_, "noatime" | "relatime" | "strictatime", "") => "access time",
                (_, "nodev" | "nosuid" | "noexec", "") => key,
                ("btrfs", "ssd" | "nossd", "") => "ssd policy",
                ("xfs" | "ext4" | "btrfs", "discard", "")
                | ("btrfs", "discard", "async" | "sync")
                | ("btrfs", "space_cache", "v2") => key,
                ("btrfs", "compress" | "compress-force", value) if valid_compression(value) => {
                    "compression"
                }
                ("vfat", "umask" | "fmask" | "dmask", value)
                    if (3..=4).contains(&value.len())
                        && value.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) =>
                {
                    key
                }
                _ => return false,
            };
            !option.ends_with('=') && groups.insert(group)
        })
}

fn valid_compression(value: &str) -> bool {
    match value.split_once(':') {
        None => matches!(value, "zstd" | "zlib" | "lzo"),
        Some(("zstd", level)) => matches!(level.as_bytes(), [b'1'..=b'9'] | [b'1', b'0'..=b'5']),
        Some(("zlib", level)) => matches!(level.as_bytes(), [b'1'..=b'9']),
        _ => false,
    }
}
