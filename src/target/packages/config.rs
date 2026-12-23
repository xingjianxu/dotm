use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use nix::libc;
use nix::unistd::{Gid, Group, Uid, User};
use sha2::{Digest, Sha256};

use super::{PACMAN, command, failed, valid_name};
use crate::target::systemd::{Manager, concrete_service};

pub(crate) fn verify_default_config(package: &str, path: &Path, file: &File) -> io::Result<bool> {
    let Some(mtree) = installed_mtree(package)? else {
        return Ok(false);
    };
    if let Some(attributes) = archive_attributes(&mtree, path) {
        return archive_matches(&attributes, file);
    }
    tmpfiles_matches(&mtree, path, file)
}

fn installed_mtree(package: &str) -> io::Result<Option<String>> {
    if !valid_name(package) {
        return Ok(None);
    }
    let output = command(PACMAN).args(["-Q", "--", package]).output()?;
    if !output.status.success() {
        return Ok(None);
    }
    let version = std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .trim()
        .strip_prefix(package)
        .and_then(|line| line.strip_prefix(' '))
        .filter(|version| {
            !version.is_empty()
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".+_:-~".contains(&byte))
        });
    let Some(version) = version else {
        return Ok(None);
    };
    let output = command("/usr/bin/pacman-conf").arg("DBPath").output()?;
    if !output.status.success() {
        return Err(failed("read package database location", &output));
    }
    let db_path = std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .trim();
    if !Path::new(db_path).is_absolute() || db_path.contains('\n') {
        return Ok(None);
    }
    let path = Path::new(db_path)
        .join("local")
        .join(format!("{package}-{version}"))
        .join("mtree");
    // The installed database is retained for both repository and locally built packages.
    let Some(file) = trusted_file(&path)? else {
        return Ok(None);
    };
    let output = command("/usr/bin/gzip")
        .args(["--decompress", "--stdout"])
        .stdin(file)
        .output()?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8(output.stdout).map_err(io::Error::other)?;
    Ok(text.starts_with("#mtree\n").then_some(text))
}

fn trusted_file(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => {
            let metadata = file.metadata()?;
            Ok(
                (metadata.is_file() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0)
                    .then_some(file),
            )
        }
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ELOOP) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn archive_attributes<'a>(mtree: &'a str, path: &Path) -> Option<BTreeMap<&'a str, &'a str>> {
    let relative = path.strip_prefix("/").ok()?.to_str()?;
    let key = format!("./{relative}");
    let mut defaults = BTreeMap::new();
    for line in mtree.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("/set") => defaults.extend(words.filter_map(|word| word.split_once('='))),
            Some("/unset") => {
                for attribute in words {
                    if attribute == "all" {
                        defaults.clear();
                    } else {
                        defaults.remove(attribute);
                    }
                }
            }
            Some(entry) if entry == key => {
                defaults.extend(words.filter_map(|word| word.split_once('=')));
                return Some(defaults);
            }
            _ => {}
        }
    }
    None
}

fn archive_matches(attributes: &BTreeMap<&str, &str>, file: &File) -> io::Result<bool> {
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || attributes.get("type") != Some(&"file")
        || attributes.get("size").and_then(|value| value.parse().ok()) != Some(metadata.len())
        || attributes.get("uid").and_then(|value| value.parse().ok()) != Some(metadata.uid())
        || attributes.get("gid").and_then(|value| value.parse().ok()) != Some(metadata.gid())
        || attributes
            .get("mode")
            .and_then(|value| u32::from_str_radix(value, 8).ok())
            != Some(metadata.mode() & 0o7777)
    {
        return Ok(false);
    }
    let Some(expected) = attributes.get("sha256digest") else {
        return Ok(false);
    };
    let mut buffer = [0; 8192];
    let mut offset = 0;
    let mut digest = Sha256::new();
    while offset < metadata.len() {
        let bytes = file.read_at(&mut buffer, offset)?;
        if bytes == 0 {
            return Ok(false);
        }
        offset += bytes as u64;
        digest.update(&buffer[..bytes]);
    }
    Ok(offset == metadata.len() && format!("{:x}", digest.finalize()) == *expected)
}

fn tmpfiles_matches(mtree: &str, path: &Path, file: &File) -> io::Result<bool> {
    let Some(path) = path.to_str() else {
        return Ok(false);
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() != 0 {
        return Ok(false);
    }
    let output = command("/usr/bin/systemd-tmpfiles")
        .args(["--cat-config", "--no-pager"])
        .output()?;
    if !output.status.success() {
        return Ok(false);
    }
    let configuration = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
    let mut source = None;
    let mut matches = false;
    for line in configuration.lines() {
        if line.starts_with("# /") {
            // Only the packaged vendor rule is evidence. A higher-priority
            // local replacement can otherwise look like an installer output.
            source = Some(Path::new(&line[2..]));
        }
        let mut fields = line.split_ascii_whitespace();
        let Some(kind) = fields.next() else { continue };
        if kind.starts_with('#') || fields.next() != Some(path) {
            continue;
        }
        let mode = fields.next().unwrap_or("-");
        let user = fields.next().unwrap_or("-");
        let group = fields.next().unwrap_or("-");
        let age = fields.next().unwrap_or("-");
        let argument = fields.next().unwrap_or("-");
        if kind == "f" && age == "-" && argument == "-" && fields.next().is_none() {
            if matches || !tmpfiles_attrs_match(&metadata, mode, user, group)? {
                return Ok(false);
            }
            let Some(path) =
                source.filter(|path| path.parent() == Some(Path::new("/usr/lib/tmpfiles.d")))
            else {
                return Ok(false);
            };
            let (Some(attributes), Some(mut rule)) =
                (archive_attributes(mtree, path), trusted_file(path)?)
            else {
                return Ok(false);
            };
            if !archive_matches(&attributes, &rule)? {
                return Ok(false);
            }
            let mut contents = String::new();
            rule.read_to_string(&mut contents)?;
            matches = contents.lines().any(|entry| entry.trim() == line.trim());
        } else if kind != "z" || !tmpfiles_attrs_match(&metadata, mode, user, group)? {
            // An exact conflicting rule makes the result ambiguous.
            return Ok(false);
        }
    }
    Ok(matches)
}

fn tmpfiles_attrs_match(
    metadata: &fs::Metadata,
    mode: &str,
    user: &str,
    group: &str,
) -> io::Result<bool> {
    let mode = if mode == "-" {
        Some(0o644)
    } else {
        u32::from_str_radix(mode, 8).ok()
    };
    let uid = if user == "-" {
        Some(0)
    } else {
        lookup_user(user)?.map(|user| user.uid.as_raw())
    };
    let gid = if group == "-" {
        Some(0)
    } else {
        lookup_group(group)?
    };
    Ok(mode == Some(metadata.mode() & 0o7777)
        && uid == Some(metadata.uid())
        && gid == Some(metadata.gid()))
}

pub(crate) fn service_config_attributes(
    service: &str,
    installing: bool,
) -> io::Result<Option<(u32, u32, u32)>> {
    if !concrete_service(service) {
        return Ok(None);
    }
    let identity = if installing {
        disk_service_identity(service)?
    } else {
        let output = Manager::system().command(false)?
            .args([
                "show",
                "--property=LoadState,NeedDaemonReload,User,Group,DynamicUser,RootDirectory,RootImage,PrivateUsers",
                "--", service,
            ])
            .output()?;
        let properties: BTreeMap<_, _> = std::str::from_utf8(&output.stdout)
            .map_err(io::Error::other)?
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        match (
            output.status.success(),
            properties.get("LoadState"),
            properties.get("NeedDaemonReload"),
        ) {
            (true, Some(&"loaded"), Some(&"no")) => ServiceIdentity::from_properties(&properties),
            (_, Some(&"not-found"), _) | (true, Some(&"loaded"), Some(&"yes")) => {
                disk_service_identity(service)?
            }
            _ => None,
        }
    };
    let Some(identity) = identity else {
        return Ok(None);
    };
    if identity.user.is_empty() || identity.user == "root" || identity.user == "0" {
        if !identity.group.is_empty() && lookup_group(&identity.group)?.is_none() {
            return Ok(None);
        }
        return Ok(Some((0, 0, 0o600)));
    }
    let Some(user) = lookup_user(&identity.user)? else {
        return Ok(None);
    };
    let gid = if identity.group.is_empty() {
        Some(user.gid.as_raw())
    } else {
        lookup_group(&identity.group)?
    };
    Ok(gid.map(|gid| (0, gid, 0o640)))
}

fn lookup_user(value: &str) -> io::Result<Option<User>> {
    value
        .parse()
        .map_or_else(
            |_| User::from_name(value),
            |uid| User::from_uid(Uid::from_raw(uid)),
        )
        .map_err(io::Error::other)
}

fn lookup_group(value: &str) -> io::Result<Option<u32>> {
    let group = value.parse().map_or_else(
        |_| Group::from_name(value),
        |gid| Group::from_gid(Gid::from_raw(gid)),
    )?;
    Ok(group.map(|group| group.gid.as_raw()))
}

#[derive(Default)]
struct ServiceIdentity {
    user: String,
    group: String,
}

const IDENTITY_KEYS: &[&str] = &[
    "User",
    "Group",
    "DynamicUser",
    "RootDirectory",
    "RootImage",
    "PrivateUsers",
];

impl ServiceIdentity {
    fn from_properties(properties: &BTreeMap<&str, &str>) -> Option<Self> {
        for key in ["DynamicUser", "PrivateUsers"] {
            if let Some(value) = properties.get(key)
                && !["", "no", "off", "false", "0"].contains(value)
            {
                return None;
            }
        }
        if ["RootImage", "RootDirectory"]
            .iter()
            .any(|key| properties.get(key).is_some_and(|value| !value.is_empty()))
        {
            return None;
        }
        let literal = |key| {
            let name = properties.get(key).copied().unwrap_or_default();
            name.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
                .then(|| name.to_owned())
        };
        Some(Self {
            user: literal("User")?,
            group: literal("Group")?,
        })
    }
}

fn disk_service_identity(service: &str) -> io::Result<Option<ServiceIdentity>> {
    // Ask systemd for the target's search path. Reading files also works inside
    // the installer chroot, where the manager has no runtime bus.
    let output = command("/usr/bin/systemd-analyze")
        .arg("unit-paths")
        .output()?;
    if !output.status.success() {
        return Ok(None);
    }
    let search: Vec<_> = std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .lines()
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .collect();
    // Resolve ordinary concrete units from disk. Aliases and instance templates
    // require manager resolution before a safe fallback can be inferred.
    if service.contains('@') || has_disk_alias(&search, service)? {
        return Ok(None);
    }
    let mut fragments = Vec::new();
    for directory in &search {
        let path = directory.join(service);
        if exists_without_following(&path)? {
            fragments.push(path);
            break;
        }
    }
    if fragments.is_empty() {
        return Ok(None);
    }

    let stem = service
        .strip_suffix(".service")
        .expect("validated service name");
    let mut directories = vec![format!("{service}.d")];
    for (index, _) in stem.rmatch_indices('-') {
        directories.push(format!("{}.service.d", &stem[..=index]));
    }
    directories.push("service.d".to_owned());
    let mut dropins = BTreeMap::new();
    for suffix in directories {
        for directory in &search {
            let entries = match fs::read_dir(directory.join(&suffix)) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                let path = entry.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "conf")
                {
                    dropins.entry(entry.file_name()).or_insert(path);
                }
            }
        }
    }
    for path in dropins.into_values() {
        if fs::read_link(&path).is_ok_and(|target| target == Path::new("/dev/null")) {
            continue;
        }
        fragments.push(path);
    }

    let mut properties = BTreeMap::new();
    let mut saw_service = false;
    for path in fragments {
        let Some(file) = trusted_file(&path)? else {
            return Ok(None);
        };
        let mut text = String::new();
        file.take(1024 * 1024 + 1).read_to_string(&mut text)?;
        if text.len() > 1024 * 1024 {
            return Ok(None);
        }
        if !read_service_fragment(&text, &mut properties, &mut saw_service) {
            return Ok(None);
        }
    }
    let effective = properties
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    Ok(saw_service
        .then(|| ServiceIdentity::from_properties(&effective))
        .flatten())
}

fn exists_without_following(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn has_disk_alias(search: &[&Path], service: &str) -> io::Result<bool> {
    let mut seen = BTreeSet::new();
    let unit = OsStr::new(service);
    for directory in search {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name != unit
                && Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext == "service")
                && seen.insert(name)
                && entry.file_type()?.is_symlink()
                && fs::read_link(entry.path())?.file_name() == Some(unit)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn read_service_fragment(
    text: &str,
    properties: &mut BTreeMap<&'static str, String>,
    saw_service: &mut bool,
) -> bool {
    let mut service = false;
    let mut continued = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', ';']) || line.is_empty() {
            continue;
        }
        let continues = line.ends_with('\\');
        if continued {
            continued = continues;
            continue;
        }
        if line.starts_with('[') {
            service = line == "[Service]";
            *saw_service |= service;
        }
        if service
            && let Some((key, value)) = line.split_once('=')
            && let Some(&key) = IDENTITY_KEYS.iter().find(|name| **name == key.trim())
        {
            if continues {
                return false;
            }
            properties.insert(key, value.trim().to_owned());
        }
        continued = continues;
    }
    !continued
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn mtree_requires_the_packaged_bytes_and_file_metadata() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let mut file = temp.as_file();
        file.write_all(b"packaged").unwrap();
        let metadata = file.metadata().unwrap();
        let digest = Sha256::digest(b"packaged");
        let mtree = format!(
            "#mtree\n/set type=file mode=600 uid={} gid={}\n./etc type=dir mode=755\n\
             ./etc/test.conf size=8 sha256digest={digest:x}\n",
            metadata.uid(),
            metadata.gid(),
        );
        let attributes = archive_attributes(&mtree, Path::new("/etc/test.conf")).unwrap();
        assert!(archive_matches(&attributes, file).unwrap());
        file.write_at(b"modified", 0).unwrap();
        assert!(!archive_matches(&attributes, file).unwrap());
        assert!(archive_attributes(&mtree, Path::new("/etc/other.conf")).is_none());
    }

    #[test]
    fn static_service_identity_follows_overrides_and_rejects_dynamic_users() {
        let mut properties = BTreeMap::new();
        let mut saw_service = false;
        assert!(read_service_fragment(
            "[Unit]\nUser=ignored\n[Service]\nUser=daemon\nExecStart=/bin/command \\\n User=ignored\n",
            &mut properties,
            &mut saw_service,
        ));
        assert!(read_service_fragment(
            "[Service]\nGroup = service-group\n",
            &mut properties,
            &mut saw_service,
        ));
        let extracted = |properties: &BTreeMap<&str, String>| {
            ServiceIdentity::from_properties(
                &properties
                    .iter()
                    .map(|(key, value)| (*key, value.as_str()))
                    .collect(),
            )
        };
        let identity = extracted(&properties).unwrap();
        assert_eq!(identity.user, "daemon");
        assert_eq!(identity.group, "service-group");
        assert!(read_service_fragment(
            "[Service]\nDynamicUser=yes\n",
            &mut properties,
            &mut saw_service,
        ));
        assert!(extracted(&properties).is_none());
    }
}
