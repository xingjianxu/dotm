use super::*;
use nix::errno::Errno;
use nix::fcntl::{RenameFlags, renameat2};

const OLD_DATABASE: &str = "/var/lib/dotm/state.db";
const OLD_LOGIN_SHELLS: &str = "/var/lib/dotm-login-shells/state.db";
const OLD_BOOT_BINDING: &str = "/etc/dotm-install/boot-binding.json";
const OLD_INSTALL_LOCK: &str = "/var/lib/dotm-install/apply.lock";
const OLD_SNAPPER: &str = "/var/lib/dotm-disk";
const OLD_RESOURCES: &str = "/var/lib/dotm-install-resources";

fn moves() -> [(&'static str, PathBuf, u32, bool); 6] {
    let root = Path::new(SYSTEM_STATE_ROOT);
    [
        (OLD_LOGIN_SHELLS, root.join("login-shells.db"), 0o644, false),
        (
            OLD_BOOT_BINDING,
            root.join("boot-binding.json"),
            0o600,
            false,
        ),
        (OLD_INSTALL_LOCK, root.join("install.lock"), 0o600, false),
        (OLD_SNAPPER, root.join("snapper"), 0o700, true),
        (OLD_RESOURCES, root.join("install-resources"), 0o755, true),
        (OLD_DATABASE, PathBuf::from(SYSTEM_DATABASE), 0o664, false),
    ]
}

pub(super) fn has_legacy_state() -> io::Result<bool> {
    for (source, ..) in moves() {
        if metadata(Path::new(source))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn has_legacy_conflict() -> io::Result<bool> {
    for (source, destination, ..) in moves() {
        if metadata(Path::new(source))?.is_some() && metadata(&destination)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn require_migrated() -> io::Result<()> {
    if metadata(Path::new(OLD_DATABASE))?.is_some() {
        return Err(io::Error::other(
            "existing dotm state needs migration; finish any running apply, then run sudo dotm __initialize-state",
        ));
    }
    Ok(())
}

// Called only under the host apply lock by the privileged package hook.
pub(super) fn migrate() -> io::Result<()> {
    let dotm_group = Group::from_name("dotm")?.ok_or_else(|| {
        io::Error::other("the dotm group must be installed before initializing state")
    })?;
    let root = Path::new(SYSTEM_STATE_ROOT);
    let state = Path::new(SYSTEM_DATABASE)
        .parent()
        .expect("database parent");
    for (path, gid, mode) in [(root, 0, 0o755), (state, dotm_group.gid.as_raw(), 0o2775)] {
        let file = ensure_directory(path, mode)?;
        let owner = file.metadata()?;
        if ![0, dotm_group.gid.as_raw()].contains(&owner.gid()) {
            return Err(io::Error::other(format!(
                "unexpected group on {}",
                path.display()
            )));
        }
        if owner.gid() != gid {
            fchown(&file, None, Some(nix::unistd::Gid::from_raw(gid)))?;
        }
        if file.metadata()?.mode() & 0o7777 != mode {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            file.sync_all()?;
        }
    }

    let mut pending = Vec::new();
    for (source, destination, mode, directory) in moves() {
        let source = Path::new(source);
        let Some(info) = metadata(source)? else {
            continue;
        };
        let parent = source.parent().expect("legacy state parent");
        let parent_file = checked_directory(parent)?;
        if parent_file.metadata()?.mode() & 0o022 != 0
            || info.uid() != 0
            || (directory && !info.is_dir())
            || (!directory && (!info.is_file() || info.nlink() != 1))
            || (source != Path::new(OLD_DATABASE) && info.mode() & 0o022 != 0)
        {
            return Err(io::Error::other(format!(
                "unsafe legacy state: {}",
                source.display()
            )));
        }
        if metadata(&destination)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "both {} and {} exist; retain both and resolve the state conflict before migration",
                    source.display(),
                    destination.display()
                ),
            ));
        }
        pending.push((source, destination, mode, directory));
    }

    // Preserve the install lock inode as well as the persistent state. A live
    // installer must finish before paths used by its embedded script are moved.
    let _install_lock = if pending
        .iter()
        .any(|(p, ..)| *p == Path::new(OLD_INSTALL_LOCK))
    {
        let path = Path::new(OLD_INSTALL_LOCK);
        let lock = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(path)?;
        lock.try_lock().map_err(io::Error::from)?;
        Some(lock)
    } else {
        None
    };
    for (source, destination, mode, directory) in pending {
        if matches!(source.to_str(), Some(OLD_DATABASE | OLD_LOGIN_SHELLS)) {
            checkpoint_database(source)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(source)?;
        if source != Path::new(OLD_DATABASE) {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            if file.metadata()?.gid() != 0 {
                fchown(&file, None, Some(nix::unistd::Gid::from_raw(0)))?;
            }
        }
        file.sync_all()?;
        let source_parent = source.parent().expect("legacy state parent");
        let destination_parent = destination.parent().expect("state parent");
        match renameat2(
            AT_FDCWD,
            source,
            AT_FDCWD,
            &destination,
            RenameFlags::RENAME_NOREPLACE,
        ) {
            Ok(()) => {}
            Err(Errno::EXDEV) if !directory && source == Path::new(OLD_BOOT_BINDING) => {
                // /etc may be a different mount. A durable, no-clobber
                // publication preserves the binding across the boundary.
                let mut temporary = tempfile::NamedTempFile::new_in(destination_parent)?;
                io::copy(&mut &file, &mut temporary)?;
                temporary
                    .as_file()
                    .set_permissions(fs::Permissions::from_mode(mode))?;
                temporary.as_file().sync_all()?;
                temporary
                    .persist_noclobber(&destination)
                    .map_err(|error| error.error)?;
                File::open(destination_parent)?.sync_all()?;
                fs::remove_file(source)?;
            }
            Err(error) => {
                return Err(io::Error::new(
                    io::Error::from(error).kind(),
                    format!(
                        "迁移 {} 至 {} 失败: {error}",
                        source.display(),
                        destination.display()
                    ),
                ));
            }
        }
        File::open(destination_parent)?.sync_all()?;
        File::open(source_parent)?.sync_all()?;
    }
    Ok(())
}

pub(super) fn ensure_directory(path: &Path, mode: u32) -> io::Result<File> {
    let created = match DirBuilder::new().mode(mode).create(path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error),
    };
    let directory = checked_directory(path)?;
    if created {
        directory.set_permissions(fs::Permissions::from_mode(mode))?;
        File::open(path.parent().expect("state parent"))?.sync_all()?;
    }
    Ok(directory)
}

fn checked_directory(path: &Path) -> io::Result<File> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW)
        .open(path)?;
    if directory.metadata()?.uid() != 0 {
        return Err(io::Error::other(format!(
            "{} is not owned by root",
            path.display()
        )));
    }
    Ok(directory)
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn checkpoint_database(path: &Path) -> io::Result<()> {
    let mut sidecars = Vec::new();
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let sidecar = PathBuf::from(name);
        if let Some(info) = metadata(&sidecar)?
            && (!info.is_file() || info.nlink() != 1)
        {
            return Err(io::Error::other(format!(
                "unsafe legacy SQLite sidecar: {}",
                sidecar.display()
            )));
        }
        sidecars.push(sidecar);
    }
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    let mode: String = connection
        .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
        .map_err(io::Error::other)?;
    if mode != "delete" {
        return Err(io::Error::other(format!(
            "unable to checkpoint legacy SQLite state: {}",
            path.display()
        )));
    }
    drop(connection);
    for sidecar in sidecars {
        if metadata(&sidecar)?.is_some() {
            return Err(io::Error::other(format!(
                "legacy SQLite sidecar still exists after checkpoint: {}",
                sidecar.display()
            )));
        }
    }
    Ok(())
}
