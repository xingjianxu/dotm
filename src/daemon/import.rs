use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use nix::fcntl::{OFlag, open, openat, readlinkat};
use nix::sys::stat::Mode;
use nix::unistd::{Uid, User};
use serde::{Deserialize, Serialize};

use crate::build::Excludes;
use crate::config::SYSTEM_CURRENT;
use crate::secrets::workspace::{encrypt_into, encryptor};
use crate::secrets::{RETIRED_IDENTITY_DIR, SYSTEM_IDENTITY};

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Locate {
        path: String,
        user: Option<String>,
        accounts: Vec<String>,
        check_directory: bool,
    },
    Inventory {
        path: String,
        prefix: PathBuf,
        exclude: Vec<String>,
        check_directory: bool,
    },
    Read {
        path: String,
        stamp: FileStamp,
    },
    Encrypt {
        path: String,
        stamp: FileStamp,
        recipient: String,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Inventory {
    pub path: String,
    pub scope_user: String,
    pub homes: BTreeMap<String, PathBuf>,
    pub directory: bool,
    #[serde(skip)]
    pub scan: Scan,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Scan {
    // A partial import can introduce new intermediate directories in a recursive declaration.
    pub ancestor_modes: BTreeMap<PathBuf, u32>,
    pub entries: Vec<Entry>,
    pub excluded: Vec<String>,
    pub directory: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub relative: String,
    pub kind: EntryKind,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryKind {
    File { stamp: FileStamp },
    Directory { mode: u32 },
    Symlink { to: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    device: u64,
    inode: u64,
    pub size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    pub mode: u32,
}

impl FileStamp {
    pub fn identity(&self) -> (u64, u64) {
        (self.device, self.inode)
    }

    fn from(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            mode: metadata.mode() & 0o7777,
        }
    }
}

pub fn execute(
    request: &Request,
    uid: Uid,
    protected_identity: Option<&Path>,
    output: &mut impl Write,
) -> io::Result<()> {
    match request {
        Request::Locate {
            path,
            user,
            accounts,
            check_directory,
        } => serde_json::to_writer(
            output,
            &locate(path, user.as_deref(), accounts, *check_directory, uid)?,
        )
        .map_err(io::Error::other),
        Request::Inventory {
            path,
            prefix,
            exclude,
            check_directory,
        } => serde_json::to_writer(
            output,
            &inventory(Path::new(path), prefix, exclude, *check_directory)?,
        )
        .map_err(io::Error::other),
        Request::Read { path, stamp } => {
            with_source_file(path, stamp, protected_identity, |file| {
                io::copy(file, output).map(|_| ())
            })
        }
        Request::Encrypt {
            path,
            stamp,
            recipient,
        } => with_source_file(path, stamp, protected_identity, |file| {
            encrypt_into(file, output, encryptor(recipient)?)
        }),
    }
}

fn locate(
    path: &str,
    user: Option<&str>,
    accounts: &[String],
    check_directory: bool,
    uid: Uid,
) -> io::Result<Inventory> {
    let scope = match user {
        Some(name) => User::from_name(name)?
            .ok_or_else(|| io::Error::other(format!("未知的来源账号 {name:?}")))?,
        None => User::from_uid(uid)?
            .ok_or_else(|| io::Error::other(format!("来源 UID {uid} 没有对应账号")))?,
    };
    let path = if path == "~" || path.starts_with("~/") {
        scope
            .dir
            .join(path.get(2..).unwrap_or("").trim_start_matches('/'))
    } else {
        PathBuf::from(path)
    };
    let path = absolute(&path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "source must be a file, directory or link below /, with no '..' components",
        )
    })?;
    reject_runtime_source(&path)?;
    let mut homes = BTreeMap::new();
    for name in accounts {
        if let Some(user) = User::from_name(name)? {
            homes.insert(name.clone(), user.dir);
        }
    }
    homes.insert(scope.name.clone(), scope.dir);
    let directory = if check_directory {
        let fd = open_path(&path, None).map_err(|error| at(&path, error))?;
        File::from(fd).metadata()?.is_dir()
    } else {
        false
    };
    Ok(Inventory {
        directory,
        path: utf8(&path)?.to_owned(),
        scope_user: scope.name,
        homes,
        scan: Scan::default(),
    })
}

fn inventory(
    path: &Path,
    prefix: &Path,
    exclude: &[String],
    check_directory: bool,
) -> io::Result<Scan> {
    let path = absolute(path).ok_or_else(|| io::Error::other("invalid source path"))?;
    reject_runtime_source(&path)?;
    let matcher = Excludes::new(exclude).map_err(io::Error::other)?;
    let mut scan = Scan::default();
    let excluded = matcher.matches_or_ancestor(prefix);
    if excluded {
        scan.excluded.push(String::new());
        if !check_directory {
            return Ok(scan);
        }
    }
    let fd = open_path(&path, Some(&mut scan.ancestor_modes)).map_err(|error| at(&path, error))?;
    let file = File::from(fd);
    scan.directory = file.metadata()?.is_dir();
    if !excluded && (!check_directory || scan.directory) {
        inspect(file, &path, Path::new(""), prefix, &matcher, &mut scan)
            .map_err(|error| at(&path, error))?;
    }
    Ok(scan)
}

fn inspect(
    file: File,
    root: &Path,
    relative: &Path,
    prefix: &Path,
    matcher: &Excludes,
    scan: &mut Scan,
) -> io::Result<()> {
    let metadata = file.metadata()?;
    let kind = if metadata.is_file() {
        EntryKind::File {
            stamp: FileStamp::from(&metadata),
        }
    } else if metadata.is_dir() {
        EntryKind::Directory {
            mode: metadata.mode() & 0o7777,
        }
    } else if metadata.is_symlink() {
        let to = readlinkat(&file, "")?;
        EntryKind::Symlink {
            to: utf8(Path::new(&to))?.to_owned(),
        }
    } else {
        return Err(io::Error::other(format!(
            "{}: unsupported source type (expected regular file, directory or symbolic link)",
            relative.display()
        )));
    };
    scan.entries.push(Entry {
        relative: utf8(relative)?.to_owned(),
        kind,
    });
    if metadata.is_dir() {
        let mut children = fs::read_dir(descriptor_path(&file))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        children.sort_unstable();
        for name in children {
            let child = relative.join(&name);
            if reserved_runtime_source(&root.join(&child)) || matcher.matches(&prefix.join(&child))
            {
                scan.excluded.push(child.to_string_lossy().into_owned());
                continue;
            }
            let fd = openat(&file, name.as_os_str(), PATH_FLAGS, Mode::empty())
                .map_err(io::Error::from)
                .map_err(|error| at(&child, error))?;
            inspect(File::from(fd), root, &child, prefix, matcher, scan)?;
        }
    }
    Ok(())
}

fn with_source_file(
    path: &str,
    expected: &FileStamp,
    protected_identity: Option<&Path>,
    read: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let path = absolute(Path::new(path)).ok_or_else(|| io::Error::other("invalid source path"))?;
    reject_runtime_source(&path)?;
    let read = || {
        let source = File::from(open_path(&path, None)?);
        let metadata = source.metadata()?;
        if let Some(identity) = protected_identity {
            reject_identity(&path, &metadata, identity)?;
            if identity != Path::new(SYSTEM_IDENTITY) {
                reject_identity(&path, &metadata, Path::new(SYSTEM_IDENTITY))?;
            }
        }
        check_stamp(&metadata, expected)?;
        let mut file = File::open(descriptor_path(&source))?;
        read(&mut file)?;
        check_stamp(&file.metadata()?, expected)
    };
    read().map_err(|error| at(&path, error))
}

fn reserved_runtime_source(path: &Path) -> bool {
    path.starts_with(SYSTEM_CURRENT) || path.starts_with(RETIRED_IDENTITY_DIR)
}

fn reject_runtime_source(path: &Path) -> io::Result<()> {
    if reserved_runtime_source(path) {
        return Err(at(
            path,
            io::Error::new(io::ErrorKind::InvalidInput, "dotm 本机运行目录不可导入"),
        ));
    }
    Ok(())
}

fn check_stamp(metadata: &fs::Metadata, expected: &FileStamp) -> io::Result<()> {
    if metadata.is_file() && FileStamp::from(metadata) == *expected {
        Ok(())
    } else {
        Err(io::Error::other(
            "source changed during import. Retry the import",
        ))
    }
}

fn reject_identity(path: &Path, source: &fs::Metadata, identity: &Path) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "dotm.socket 不允许读取系统 age 私钥",
        )
    };
    if path == identity {
        return Err(denied());
    }
    match fs::metadata(identity) {
        Ok(metadata) if (source.dev(), source.ino()) == (metadata.dev(), metadata.ino()) => {
            Err(denied())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(at(identity, error)),
    }
}

const PATH_FLAGS: OFlag = OFlag::O_PATH
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

fn open_path(
    path: &Path,
    mut ancestor_modes: Option<&mut BTreeMap<PathBuf, u32>>,
) -> io::Result<OwnedFd> {
    let mut prefix = PathBuf::from("/");
    let mut directory = open("/", PATH_FLAGS | OFlag::O_DIRECTORY, Mode::empty())?;
    let mut parts = path.components().skip(1).peekable();
    while let Some(Component::Normal(name)) = parts.next() {
        let flags = if parts.peek().is_some() {
            PATH_FLAGS | OFlag::O_DIRECTORY
        } else {
            PATH_FLAGS
        };
        directory = openat(&directory, name, flags, Mode::empty())?;
        if let Some(modes) = ancestor_modes.as_deref_mut()
            && parts.peek().is_some()
        {
            prefix.push(name);
            let stat = nix::sys::stat::fstat(&directory)?;
            modes.insert(prefix.clone(), stat.st_mode & 0o7777);
        }
    }
    Ok(directory)
}

fn descriptor_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

pub fn absolute(path: &Path) -> Option<PathBuf> {
    (path.is_absolute()
        && path.file_name().is_some()
        && !path.components().any(|part| part == Component::ParentDir))
    .then(|| path.components().collect())
}

pub fn safe_relative(path: &Path) -> Option<PathBuf> {
    (path.file_name().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_))))
    .then(|| path.components().collect())
}

pub fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("路径必须是有效的 UTF-8: {}", path.display())))
}

pub fn at(path: &Path, error: impl Into<io::Error>) -> io::Error {
    let error = error.into();
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}
