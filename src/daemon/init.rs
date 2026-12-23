use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use nix::unistd::{Gid, fchown, geteuid};
use tar::{Archive, Builder, EntryType, Header};

use crate::config::{
    SYSTEM_WORKSPACE, WORKSPACE_CURRENT, ensure_current_dir, ensure_system_workspace_dir,
    system_workspace_group,
};
use crate::secrets::{self, SYSTEM_IDENTITY, workspace};
use crate::target::descriptor_path;

const ROOT_MODE: u32 = 0o771;
const DIR_MODE: u32 = 0o770;
const EXEC_MODE: u32 = 0o770;
const FILE_MODE: u32 = 0o660;
const MAX_ENTRIES: usize = 100_000;
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn check_system_workspace_empty(path: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name() != WORKSPACE_CURRENT {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} 已包含现有内容（{}），拒绝覆盖",
                    path.display(),
                    entry.file_name().to_string_lossy()
                ),
            ));
        }
    }
    Ok(())
}

pub fn check_custom_target_empty(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} 已存在且不是空目录，拒绝覆盖", path.display()),
        ));
    }
    if let Some(entry) = fs::read_dir(path)?.next() {
        let entry = entry?;
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{} 已包含现有内容（{}），拒绝覆盖",
                path.display(),
                entry.file_name().to_string_lossy()
            ),
        ));
    }
    Ok(())
}

pub fn write_workspace_tar(source_dir: &Path, writer: impl Write) -> io::Result<()> {
    let mut builder = Builder::new(writer);
    builder.follow_symlinks(false);
    append_dir_entries(&mut builder, source_dir, Path::new(""))?;
    builder.finish()
}

fn append_dir_entries<W: Write>(
    builder: &mut Builder<W>,
    root: &Path,
    relative: &Path,
) -> io::Result<()> {
    let current = if relative.as_os_str().is_empty() {
        root.to_owned()
    } else {
        root.join(relative)
    };
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let entry_rel = if relative.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            relative.join(&name)
        };
        if entry_rel.components().next() == Some(Component::Normal(WORKSPACE_CURRENT.as_ref())) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("仓库不能包含保留路径 {}", WORKSPACE_CURRENT),
            ));
        }
        let full = entry.path();
        let metadata = fs::symlink_metadata(&full)?;
        let file_type = metadata.file_type();
        let mut header = Header::new_gnu();
        if file_type.is_dir() {
            header.set_entry_type(EntryType::Directory);
            header.set_size(0);
            header.set_mode(DIR_MODE);
            header.set_cksum();
            builder.append_data(&mut header, &entry_rel, io::empty())?;
            append_dir_entries(builder, root, &entry_rel)?;
        } else if file_type.is_file() {
            let mode = if metadata.mode() & 0o111 != 0 {
                EXEC_MODE
            } else {
                FILE_MODE
            };
            header.set_entry_type(EntryType::Regular);
            header.set_size(metadata.len());
            header.set_mode(mode);
            header.set_cksum();
            let file = File::open(&full)?;
            builder.append_data(&mut header, &entry_rel, file)?;
        } else if file_type.is_symlink() {
            let target = fs::read_link(&full)?;
            if target.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "仓库包含绝对符号链接 {} -> {}",
                        entry_rel.display(),
                        target.display()
                    ),
                ));
            }
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            builder.append_link(&mut header, &entry_rel, &target)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("仓库包含不支持的文件类型：{}", entry_rel.display()),
            ));
        }
    }
    Ok(())
}

pub fn install_system_workspace_from_tar(reader: impl Read) -> io::Result<()> {
    if !geteuid().is_root() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let directory = ensure_system_workspace_dir()?;
    let target = descriptor_path(&directory);
    let gid = system_workspace_group()?;
    install_workspace_from_tar_into(&target, reader, Some(gid))?;
    let opened = File::open(&target)?;
    fchown(&opened, None, Some(gid))?;
    opened.set_permissions(fs::Permissions::from_mode(ROOT_MODE))?;
    opened.sync_all()
}

pub fn install_workspace_from_tar_into(
    target_dir: &Path,
    reader: impl Read,
    gid: Option<Gid>,
) -> io::Result<()> {
    check_system_workspace_empty(target_dir)?;

    let staging = tempfile::Builder::new()
        .prefix(".dotm-init-")
        .tempdir_in(target_dir)?;
    let staging_path = staging.path();
    let mut archive = Archive::new(reader);
    let mut entries = BTreeMap::new();
    let mut total_bytes: u64 = 0;

    for item in archive.entries()? {
        let mut entry = item?;
        if entries.len() >= MAX_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "仓库归档成员数量超过上限",
            ));
        }
        let raw_path = entry.path()?.into_owned();
        let relative = validate_archive_path(&raw_path)?;
        let entry_type = entry.header().entry_type();
        let mode = entry.header().mode()?;
        let size = entry.header().size()?;

        if entries.contains_key(&relative) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("仓库归档存在重复路径：{}", relative.display()),
            ));
        }

        let destination = staging_path.join(&relative);
        match entry_type {
            EntryType::Directory => {
                if size != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("仓库归档目录大小无效：{}", relative.display()),
                    ));
                }
                fs::create_dir_all(&destination)?;
                apply_dir_permissions(&destination, gid)?;
                entries.insert(relative, EntryType::Directory);
            }
            EntryType::Regular => {
                if size > MAX_ENTRY_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("仓库归档文件过大：{}", relative.display()),
                    ));
                }
                total_bytes = total_bytes
                    .checked_add(size)
                    .filter(|total| *total <= MAX_TOTAL_BYTES)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "仓库归档总大小超过上限")
                    })?;
                if let Some(parent) = destination.parent() {
                    fs::create_dir_all(parent)?;
                    apply_dir_permissions(parent, gid)?;
                }
                let file_mode = if mode & 0o111 != 0 {
                    EXEC_MODE
                } else {
                    FILE_MODE
                };
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&destination)?;
                io::copy(&mut entry, &mut out)?;
                if let Some(gid) = gid {
                    fchown(&out, None, Some(gid))?;
                }
                out.set_permissions(fs::Permissions::from_mode(file_mode))?;
                out.sync_all()?;
                entries.insert(relative, EntryType::Regular);
            }
            EntryType::Symlink => {
                if size != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("仓库归档符号链接大小无效：{}", relative.display()),
                    ));
                }
                let target = entry
                    .link_name()?
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("仓库归档符号链接缺少目标：{}", relative.display()),
                        )
                    })?
                    .into_owned();
                if target.as_os_str().is_empty()
                    || target.is_absolute()
                    || target.as_os_str().as_bytes().contains(&0)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("仓库归档包含无效的相对符号链接：{}", relative.display()),
                    ));
                }
                if let Some(parent) = destination.parent() {
                    fs::create_dir_all(parent)?;
                    apply_dir_permissions(parent, gid)?;
                }
                std::os::unix::fs::symlink(&target, &destination)?;
                entries.insert(relative, EntryType::Symlink);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("仓库归档包含不支持的条目类型：{}", relative.display()),
                ));
            }
        }
    }

    if entries.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "仓库归档为空"));
    }

    let staging_name = staging_path.file_name().map(ToOwned::to_owned);
    for entry in fs::read_dir(target_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name != WORKSPACE_CURRENT && Some(&name) != staging_name.as_ref() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} 已包含现有内容（{}），拒绝覆盖",
                    target_dir.display(),
                    name.to_string_lossy()
                ),
            ));
        }
    }

    for entry in fs::read_dir(staging_path)? {
        let entry = entry?;
        let dest = target_dir.join(entry.file_name());
        fs::rename(entry.path(), &dest)?;
    }
    File::open(target_dir)?.sync_all()
}

fn validate_archive_path(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("仓库归档包含无效路径：{}", path.display()),
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if part.as_bytes().contains(&0) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("仓库归档包含 NUL 路径：{}", path.display()),
                    ));
                }
                normalized.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("仓库归档包含越界路径：{}", path.display()),
                ));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("仓库归档包含空路径：{}", path.display()),
        ));
    }
    if normalized.components().next() == Some(Component::Normal(WORKSPACE_CURRENT.as_ref())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("仓库归档占用了保留路径：{}", normalized.display()),
        ));
    }
    Ok(normalized)
}

fn apply_dir_permissions(path: &Path, gid: Option<Gid>) -> io::Result<()> {
    let dir = File::open(path)?;
    if let Some(gid) = gid {
        fchown(&dir, None, Some(gid))?;
    }
    dir.set_permissions(fs::Permissions::from_mode(DIR_MODE))
}

pub fn install_system_identity(
    raw_key: &[u8],
    expected_recipient: Option<&str>,
) -> io::Result<String> {
    if !geteuid().is_root() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let current = ensure_current_dir()?;
    let target = descriptor_path(&current).join(
        Path::new(SYSTEM_IDENTITY)
            .file_name()
            .expect("fixed system identity file name"),
    );
    let workspace_path = Path::new(SYSTEM_WORKSPACE);
    let workspace_recipient = workspace::optional_public(workspace_path)?;
    install_identity_into(
        &target,
        raw_key,
        expected_recipient,
        workspace_recipient.as_deref(),
        true,
    )
}

pub fn install_identity_into(
    destination: &Path,
    raw_key: &[u8],
    expected_recipient: Option<&str>,
    workspace_recipient: Option<&str>,
    chown_root: bool,
) -> io::Result<String> {
    let identity = secrets::read_identity(raw_key)?;
    if let Some(expected) = expected_recipient
        && identity.recipient != expected
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "私钥公钥（{}）与预期公钥（{expected}）不匹配",
                identity.recipient
            ),
        ));
    }
    if let Some(expected) = workspace_recipient
        && identity.recipient != expected
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "私钥公钥（{}）与工作区公钥（{expected}）不匹配",
                identity.recipient
            ),
        ));
    }
    match fs::symlink_metadata(destination) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} 已存在，拒绝覆盖现有私钥", destination.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("identity destination has no parent"))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(raw_key)?;
    if chown_root {
        fchown(
            temp.as_file(),
            Some(nix::unistd::Uid::from_raw(0)),
            Some(Gid::from_raw(0)),
        )?;
    }
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(destination).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} 已存在，拒绝覆盖现有私钥", destination.display()),
            )
        } else {
            error.error
        }
    })?;
    File::open(parent)?.sync_all()?;
    Ok(identity.recipient)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_system_workspace_empty_allows_only_current() {
        let dir = tempfile::tempdir().unwrap();
        check_system_workspace_empty(dir.path()).unwrap();

        fs::create_dir(dir.path().join(".current")).unwrap();
        check_system_workspace_empty(dir.path()).unwrap();

        fs::write(dir.path().join("hosts.rb"), "").unwrap();
        let err = check_system_workspace_empty(dir.path()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn install_workspace_from_tar_preserves_current_and_exec_bit() {
        let source = tempfile::tempdir().unwrap();
        fs::create_dir_all(source.path().join("hosts")).unwrap();
        fs::write(source.path().join("hosts/lab.rb"), "# host\n").unwrap();
        let script = source.path().join("run.sh");
        fs::write(&script, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mut tar_bytes = Vec::new();
        write_workspace_tar(source.path(), &mut tar_bytes).unwrap();

        let target = tempfile::tempdir().unwrap();
        fs::create_dir(target.path().join(".current")).unwrap();
        fs::write(
            target.path().join(".current/config.toml"),
            "host = \"lab\"\n",
        )
        .unwrap();

        install_workspace_from_tar_into(target.path(), tar_bytes.as_slice(), None).unwrap();

        assert_eq!(
            fs::read_to_string(target.path().join(".current/config.toml")).unwrap(),
            "host = \"lab\"\n"
        );
        assert_eq!(
            fs::metadata(target.path().join("hosts")).unwrap().mode() & 0o777,
            DIR_MODE
        );
        assert_eq!(
            fs::metadata(target.path().join("hosts/lab.rb"))
                .unwrap()
                .mode()
                & 0o777,
            FILE_MODE
        );
        assert_eq!(
            fs::metadata(target.path().join("run.sh")).unwrap().mode() & 0o777,
            EXEC_MODE
        );
    }

    #[test]
    fn install_workspace_from_tar_rejects_traversal_and_current() {
        let make_tar = |path: &str| {
            let mut buf = Vec::new();
            {
                let mut builder = Builder::new(&mut buf);
                let data = b"x";
                let mut header = Header::new_gnu();
                header.set_entry_type(EntryType::Regular);
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                let mut raw = header.as_bytes().to_vec();
                raw[0..path.len()].copy_from_slice(path.as_bytes());
                header = Header::from_byte_slice(&raw).clone();
                header.set_cksum();
                builder.append(&header, &data[..]).unwrap();
                builder.finish().unwrap();
            }
            buf
        };

        for bad in ["../escape", "/etc/passwd", ".current/age.txt"] {
            let target = tempfile::tempdir().unwrap();
            let err =
                install_workspace_from_tar_into(target.path(), make_tar(bad).as_slice(), None)
                    .unwrap_err();
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "path {bad} should fail"
            );
        }
    }

    #[test]
    fn install_identity_validates_recipient_and_refuses_overwrite() {
        use age::secrecy::ExposeSecret;
        let key1 = age::pq::Identity::generate();
        let pub1 = key1.to_public().to_string();
        let raw1 = format!("{}\n", key1.to_string().expose_secret());
        let key2 = age::pq::Identity::generate();
        let pub2 = key2.to_public().to_string();

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("age.txt");

        let err =
            install_identity_into(&dest, raw1.as_bytes(), Some(&pub2), None, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!dest.exists());

        let got =
            install_identity_into(&dest, raw1.as_bytes(), Some(&pub1), Some(&pub1), false).unwrap();
        assert_eq!(got, pub1);
        assert_eq!(fs::metadata(&dest).unwrap().mode() & 0o777, 0o600);

        let err =
            install_identity_into(&dest, raw1.as_bytes(), Some(&pub1), None, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }
}
