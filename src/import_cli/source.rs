use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use dotm::build::Excludes;

use base64::{Engine, engine::general_purpose::STANDARD};
use nix::fcntl::{OFlag, open, openat, readlinkat};
use nix::sys::stat::Mode;
use nix::unistd::{Uid, User, geteuid};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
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
        files: BTreeMap<String, FileStamp>,
    },
    Encrypt {
        path: String,
        stamp: FileStamp,
        recipients: Vec<String>,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Inventory {
    pub path: String,
    pub scope_user: String,
    pub homes: BTreeMap<String, PathBuf>,
    pub directory: bool,
    #[serde(skip)]
    pub scan: Scan,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Scan {
    // A partial import can introduce new intermediate directories in a recursive declaration.
    pub ancestor_modes: BTreeMap<PathBuf, u32>,
    pub entries: Vec<Entry>,
    pub excluded: Vec<String>,
    pub directory: bool,
}

impl Inventory {
    pub fn ensure_separate<'a>(
        &self,
        workspace: &Path,
        outputs: impl Iterator<Item = &'a Path>,
    ) -> Result<(), super::Error> {
        let inputs: std::collections::BTreeSet<_> = self
            .scan
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::File { stamp } => Some((stamp.device, stamp.inode)),
                _ => None,
            })
            .collect();
        for output in outputs {
            let path = workspace.join(output);
            if path.starts_with(&self.path)
                || super::managed::metadata(&path)?
                    .is_some_and(|meta| inputs.contains(&(meta.dev(), meta.ino())))
            {
                return Err(super::Error::conflict(format!(
                    "{}: import destination overlaps the local source",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Entry {
    pub relative: String,
    pub kind: EntryKind,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum EntryKind {
    File { stamp: FileStamp },
    Directory { mode: u32 },
    Symlink { to: String },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileStamp {
    device: u64,
    inode: u64,
    pub size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    pub mode: u32,
}

impl FileStamp {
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

pub(super) struct Reader {
    pub sudo: bool,
}

impl Reader {
    pub fn request<T: DeserializeOwned>(&self, request: Request) -> io::Result<T> {
        if !self.sudo {
            return serde_json::from_value(handle(request)?).map_err(io::Error::other);
        }
        let mut child = Command::new("sudo")
            .args(["-n", "--", "/usr/bin/dotm", "__import-read"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().expect("piped stdin");
        let sent = serde_json::to_writer(&mut input, &request);
        drop(input);
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "source reader exited with {}",
                output.status
            )));
        }
        sent.map_err(io::Error::other)?;
        serde_json::from_slice(&output.stdout).map_err(io::Error::other)
    }
}

pub(super) fn serve(input: impl Read, output: impl Write) -> io::Result<()> {
    let request = serde_json::from_reader(input).map_err(io::Error::other)?;
    serde_json::to_writer(output, &handle(request)?).map_err(io::Error::other)
}

fn handle(request: Request) -> io::Result<serde_json::Value> {
    match request {
        Request::Locate {
            path,
            user,
            accounts,
            check_directory,
        } => serde_json::to_value(locate(&path, user.as_deref(), accounts, check_directory)?),
        Request::Inventory {
            path,
            prefix,
            exclude,
            check_directory,
        } => serde_json::to_value(inventory(
            Path::new(&path),
            &prefix,
            &exclude,
            check_directory,
        )?),
        Request::Read { path, files } => serde_json::to_value(read(&path, files)?),
        Request::Encrypt {
            path,
            stamp,
            recipients,
        } => {
            use dotm::secrets::workspace::{encrypt_into, encryptor};
            let path = absolute(Path::new(&path))
                .ok_or_else(|| io::Error::other("invalid source path"))?;
            let mut ciphertext = Vec::new();
            with_source_file(&path, &stamp, |file| {
                encrypt_into(file, &mut ciphertext, encryptor(&recipients)?)
            })
            .map_err(|error| at(&path, error))?;
            serde_json::to_value(STANDARD.encode(ciphertext))
        }
    }
    .map_err(io::Error::other)
}

fn login_account() -> io::Result<User> {
    let effective = geteuid();
    let uid = if effective.is_root() {
        std::env::var("SUDO_UID")
            .ok()
            .and_then(|uid| uid.parse().ok())
            .map(Uid::from_raw)
            .unwrap_or(effective)
    } else {
        effective
    };
    User::from_uid(uid)?.ok_or_else(|| io::Error::other(format!("source UID {uid} has no account")))
}

fn locate(
    path: &str,
    user: Option<&str>,
    accounts: Vec<String>,
    check_directory: bool,
) -> io::Result<Inventory> {
    let scope = match user {
        Some(name) => User::from_name(name)?
            .ok_or_else(|| io::Error::other(format!("unknown source account {name:?}")))?,
        None => login_account()?,
    };
    let path = if path == "~" || path.starts_with("~/") {
        scope
            .dir
            .join(path.get(2..).unwrap_or("").trim_start_matches('/'))
    } else {
        std::env::current_dir()?.join(path)
    };
    let path = absolute(&path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "source must be a file, directory or link below /, with no '..' components",
        )
    })?;
    let mut homes = BTreeMap::new();
    for name in accounts {
        if let Some(user) = User::from_name(&name)? {
            homes.insert(name, user.dir);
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
        inspect(file, Path::new(""), prefix, &matcher, &mut scan)
            .map_err(|error| at(&path, error))?;
    }
    Ok(scan)
}

fn inspect(
    file: File,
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
            if matcher.matches(&prefix.join(&child)) {
                scan.excluded.push(child.to_string_lossy().into_owned());
                continue;
            }
            let fd = openat(&file, name.as_os_str(), PATH_FLAGS, Mode::empty())
                .map_err(io::Error::from)
                .map_err(|error| at(&child, error))?;
            inspect(File::from(fd), &child, prefix, matcher, scan)?;
        }
    }
    Ok(())
}

fn read(root: &str, files: BTreeMap<String, FileStamp>) -> io::Result<BTreeMap<String, String>> {
    let root = absolute(Path::new(root)).ok_or_else(|| io::Error::other("invalid source root"))?;
    let mut result = BTreeMap::new();
    for (relative, expected) in files {
        let file = Path::new(&relative);
        if !relative.is_empty() && safe_relative(file).is_none() {
            return Err(io::Error::other("invalid relative source path"));
        }
        let path = if relative.is_empty() {
            root.clone()
        } else {
            root.join(file)
        };
        let bytes = read_file(&path, &expected).map_err(|error| at(&path, error))?;
        result.insert(relative, STANDARD.encode(bytes));
    }
    Ok(result)
}

fn read_file(path: &Path, expected: &FileStamp) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    with_source_file(path, expected, |file| file.read_to_end(&mut bytes))?;
    Ok(bytes)
}

fn with_source_file<T>(
    path: &Path,
    expected: &FileStamp,
    read: impl FnOnce(&mut File) -> io::Result<T>,
) -> io::Result<T> {
    let metadata = File::from(open_path(path, None)?);
    let unchanged = |file: &File| -> io::Result<()> {
        let current = file.metadata()?;
        if current.is_file() && FileStamp::from(&current) == *expected {
            Ok(())
        } else {
            Err(io::Error::other(
                "source changed during import. Retry the import",
            ))
        }
    };
    unchanged(&metadata)?;
    let mut file = File::open(descriptor_path(&metadata))?;
    let contents = read(&mut file)?;
    unchanged(&file)?;
    Ok(contents)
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

pub(super) fn absolute(path: &Path) -> Option<PathBuf> {
    (path.is_absolute()
        && path.file_name().is_some()
        && !path.components().any(|part| part == Component::ParentDir))
    .then(|| path.components().collect())
}

pub(super) fn safe_relative(path: &Path) -> Option<PathBuf> {
    (path.file_name().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_))))
    .then(|| path.components().collect())
}

pub(super) fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("path must be UTF-8: {}", path.display())))
}

pub(super) fn at(path: &Path, error: impl Into<io::Error>) -> io::Error {
    let error = error.into();
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}
