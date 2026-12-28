use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
use nix::libc::{O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK};
use tempfile::{Builder, TempDir};

const EXCLUDE_CURRENT: &[u8] = b"/.current/";
const HOST_SAMPLE: &str = r#"dsl 2

# 在这里声明本机资源。取消注释前，请根据实际用途修改路径和内容。
# file "/etc/example.conf", content: "example\n"
"#;

pub(super) fn create(target: &Path, hostname: &str) -> io::Result<Vec<String>> {
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(occupied(target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(target)?,
        Err(error) => return Err(error),
    }
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW)
        .open(target)?;
    directory.lock()?;
    let root = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
    let hosts = root.join("hosts");
    let registry = root.join("hosts.rb");
    require_absent(&hosts, &target.join("hosts"))?;
    require_absent(&registry, &target.join("hosts.rb"))?;

    let mut staging = Builder::new().prefix(".dotm-scaffold-").tempdir_in(&root)?;
    let staged_hosts = staging.path().join("hosts");
    fs::create_dir(&staged_hosts)?;
    let filename = format!("{hostname}.rb");
    let staged_host = staged_hosts.join(&filename);
    write_staged_file(&staged_host, HOST_SAMPLE.as_bytes(), None)?;
    let host_identity = file_identity(&fs::metadata(&staged_host)?);
    let directory_identity = file_identity(&fs::metadata(&staged_hosts)?);

    let ignore = root.join(".gitignore");
    let ignore_label = target.join(".gitignore");
    let previous = read_ignore(&ignore, &ignore_label)?;
    let mut updated = previous
        .as_ref()
        .map_or_else(Vec::new, |file| file.bytes.clone());
    let needs_rule = !updated
        .split(|&byte| byte == b'\n')
        .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == EXCLUDE_CURRENT);
    let staged_ignore = staging.path().join(".gitignore");
    if needs_rule {
        if !updated.is_empty() && !updated.ends_with(b"\n") {
            updated.push(b'\n');
        }
        updated.extend_from_slice(EXCLUDE_CURRENT);
        updated.push(b'\n');
        write_staged_file(
            &staged_ignore,
            &updated,
            previous.as_ref().map(|file| file.mode),
        )?;
    }

    require_absent(&registry, &target.join("hosts.rb"))?;
    rename_new(&staged_hosts, &hosts, &target.join("hosts"))?;
    let finish = require_absent(&registry, &target.join("hosts.rb")).and_then(|()| {
        if needs_rule {
            publish_ignore(&mut staging, &ignore, &ignore_label, previous.as_ref())?;
        }
        Ok(())
    });
    if let Err(error) = finish {
        let new_host = hosts.join(&filename);
        if fs::symlink_metadata(&hosts).is_ok_and(|meta| file_identity(&meta) == directory_identity)
            && fs::symlink_metadata(&new_host)
                .is_ok_and(|meta| file_identity(&meta) == host_identity)
            && fs::read(&new_host).is_ok_and(|bytes| bytes == HOST_SAMPLE.as_bytes())
        {
            let _ = fs::remove_file(new_host);
            let _ = fs::remove_dir(&hosts);
        }
        return Err(error);
    }

    let mut written = vec![format!("hosts/{filename}")];
    if needs_rule {
        written.push(".gitignore".to_owned());
    }
    Ok(written)
}

fn occupied(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("已存在或被占用，无法初始化工作区: {}", path.display()),
    )
}

fn require_absent(path: &Path, label: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(occupied(label)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn file_identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

#[derive(PartialEq, Eq)]
struct IgnoreFile {
    identity: (u64, u64),
    mode: u32,
    bytes: Vec<u8>,
}

fn read_ignore(path: &Path, label: &Path) -> io::Result<Option<IgnoreFile>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(occupied(label)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(occupied(label));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(IgnoreFile {
        identity: file_identity(&metadata),
        mode: metadata.permissions().mode(),
        bytes,
    }))
}

fn write_staged_file(path: &Path, contents: &[u8], mode: Option<u32>) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(contents)?;
    if let Some(mode) = mode {
        file.set_permissions(Permissions::from_mode(mode))?;
    }
    file.sync_all()
}

fn rename_new(staged: &Path, target: &Path, label: &Path) -> io::Result<()> {
    renameat2(
        AT_FDCWD,
        staged,
        AT_FDCWD,
        target,
        RenameFlags::RENAME_NOREPLACE,
    )
    .map_err(|error| match error {
        nix::errno::Errno::EEXIST => occupied(label),
        _ => error.into(),
    })
}

fn publish_ignore(
    staging: &mut TempDir,
    target: &Path,
    label: &Path,
    previous: Option<&IgnoreFile>,
) -> io::Result<()> {
    let staged = staging.path().join(".gitignore");
    let Some(previous) = previous else {
        return rename_new(&staged, target, label);
    };
    let replacement = file_identity(&fs::symlink_metadata(&staged)?);
    let exchange = || {
        renameat2(
            AT_FDCWD,
            &staged,
            AT_FDCWD,
            target,
            RenameFlags::RENAME_EXCHANGE,
        )
    };
    exchange().map_err(io::Error::from)?;
    if read_ignore(&staged, label).is_ok_and(|file| file.as_ref() == Some(previous)) {
        return Ok(());
    }

    if fs::symlink_metadata(target).is_ok_and(|meta| file_identity(&meta) == replacement)
        && exchange().is_ok()
    {
        return Err(occupied(label));
    }

    // A concurrent writer changed the live path again. Preserve the displaced
    // file in the private staging directory for manual recovery.
    staging.disable_cleanup(true);
    let recovery = label
        .parent()
        .expect("workspace directory")
        .join(staging.path().file_name().expect("staging directory name"))
        .join(".gitignore");
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "{} 在初始化时发生变化；原文件已保存在 {}",
            label.display(),
            recovery.display()
        ),
    ))
}
