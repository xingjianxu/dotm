use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::Mode;
use sha2::{Digest, Sha256};
use tar::{Builder, EntryType, Header};

mod git;

const RETIRED_SYSTEM_IDENTITY: &str = "/etc/dotm/age/keys.txt";

fn private_workspace_paths(workspace: &Path) -> impl Iterator<Item = &Path> {
    let runtime = Path::new(dotm::config::SYSTEM_CURRENT)
        .strip_prefix(workspace)
        .ok()
        .filter(|path| *path != Path::new(".current"));
    let retired = Path::new(RETIRED_SYSTEM_IDENTITY)
        .strip_prefix(workspace)
        .ok();
    [Some(Path::new(".current")), runtime, retired]
        .into_iter()
        .flatten()
}

pub(super) struct RepositoryPayload {
    pub(super) git: bool,
    pub(super) sha256: String,
    fingerprint: String,
    entries: Entries,
}

impl RepositoryPayload {
    pub(super) fn capture(
        workspace: &Path,
        archive: &Path,
        excluded: &[PathBuf],
        private_identity: Option<&Path>,
    ) -> io::Result<Self> {
        let snapshot = Snapshot::read(workspace, excluded, private_identity)?;
        let output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(archive)?;
        let encoder = zstd::stream::write::Encoder::new(output, 3)?;
        let writer = snapshot.write(encoder)?;
        writer.output.finish()?;
        let mut digest = Sha256::new();
        io::copy(&mut File::open(archive)?, &mut digest)?;
        Ok(Self {
            git: snapshot.git.is_some(),
            sha256: format!("{:x}", digest.finalize()),
            fingerprint: format!("{:x}", writer.digest.finalize()),
            entries: snapshot.entries,
        })
    }

    pub(super) fn recheck(
        &self,
        workspace: &Path,
        excluded: &[PathBuf],
        private_identity: Option<&Path>,
    ) -> io::Result<()> {
        let current = Snapshot::read(workspace, excluded, private_identity)?;
        let fingerprint = current.write(io::sink())?.digest.finalize();
        if format!("{fingerprint:x}") != self.fingerprint {
            return Err(io::Error::other(
                "workspace repository changed during installer generation",
            ));
        }
        Ok(())
    }

    pub(super) fn contains(&self, relative: &Path) -> bool {
        resolve(&self.entries, relative).is_ok()
    }
}

enum Entry {
    Directory,
    Regular,
    Symlink(PathBuf),
}

type Entries = BTreeMap<PathBuf, Entry>;

struct Snapshot {
    workspace: File,
    git: Option<git::GitSnapshot>,
    entries: Entries,
    private_identity: Option<PrivateIdentity>,
}

impl Snapshot {
    fn read(path: &Path, exclude: &[PathBuf], identity: Option<&Path>) -> io::Result<Self> {
        if path.starts_with(dotm::config::SYSTEM_CURRENT) {
            return Err(io::Error::other("不能将本机运行目录嵌入安装器"));
        }
        if Path::new(RETIRED_SYSTEM_IDENTITY).starts_with(path) {
            match fs::symlink_metadata(RETIRED_SYSTEM_IDENTITY) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) => {}
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "工作区包含旧系统私钥路径 {RETIRED_SYSTEM_IDENTITY}，请先单独处理该文件"
                    )));
                }
                Err(error) => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("不能核对旧系统私钥路径 {RETIRED_SYSTEM_IDENTITY}：{error}"),
                    ));
                }
            }
        }
        let workspace = File::open(path)?;
        let private_identity = identity.map(PrivateIdentity::read).transpose()?;
        let git = git::GitSnapshot::read(path, &workspace, private_identity.as_ref())?;
        let git_stage = git
            .as_ref()
            .map(|git| fs::canonicalize(git.stage()))
            .transpose()?;
        let private_path = private_identity
            .as_ref()
            .and_then(|identity| identity.relative(path));
        let excluded = |relative: &Path| {
            private_workspace_paths(path).any(|private| relative.starts_with(private))
                || private_path == Some(relative)
                || exclude.iter().chain(git_stage.iter()).any(|absolute| {
                    absolute
                        .strip_prefix(path)
                        .is_ok_and(|root| relative.starts_with(root))
                })
        };
        let mut entries = Entries::new();
        if let Some(git) = &git {
            for path in git.worktree_paths(path)? {
                if !excluded(&path) {
                    add_git_path(&workspace, &path, &mut entries)?;
                }
            }
        } else {
            collect_tree(&workspace, Path::new(""), &excluded, &mut entries)?;
        }
        for (path, kind) in &entries {
            if let Some(identity) = &private_identity
                && matches!(kind, Entry::Regular)
                && let Some(metadata) = metadata_at(&workspace, path)?
            {
                identity.require_distinct_inode(&metadata, path)?;
            }
            if matches!(kind, Entry::Symlink(_)) {
                resolve(&entries, path).map_err(|error| {
                    io::Error::other(format!(
                        "cannot embed workspace symbolic link {}: {error}",
                        path.display()
                    ))
                })?;
            }
        }
        Ok(Self {
            workspace,
            git,
            entries,
            private_identity,
        })
    }

    fn write<W: Write>(&self, output: W) -> io::Result<HashWriter<W>> {
        let mut tar = Builder::new(HashWriter {
            output,
            digest: Sha256::new(),
        });
        if let Some(git) = &self.git {
            append(
                &mut tar,
                git.root(),
                Path::new(""),
                Path::new(".git"),
                &Entry::Directory,
                self.private_identity.as_ref(),
            )?;
            let mut entries = Entries::new();
            collect_tree(git.root(), Path::new(""), &|_| false, &mut entries)?;
            for (path, entry) in entries {
                append(
                    &mut tar,
                    git.root(),
                    &path,
                    &Path::new(".git").join(&path),
                    &entry,
                    self.private_identity.as_ref(),
                )?;
            }
        }
        for (path, entry) in &self.entries {
            append(
                &mut tar,
                &self.workspace,
                path,
                path,
                entry,
                self.private_identity.as_ref(),
            )
            .map_err(|error| {
                io::Error::other(format!(
                    "cannot embed workspace path {}: {error}",
                    path.display()
                ))
            })?;
        }
        tar.into_inner()
    }
}

struct PrivateIdentity {
    path: PathBuf,
    file: File,
    metadata: Metadata,
    digest: [u8; 32],
}

impl PrivateIdentity {
    fn read(path: &Path) -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other(
                "selected installer identity must be a regular file",
            ));
        }
        let mut digest = Sha256::new();
        io::copy(&mut file, &mut digest)?;
        Ok(Self {
            path: path.to_owned(),
            file,
            metadata,
            digest: digest.finalize().into(),
        })
    }

    fn relative<'a>(&'a self, workspace: &Path) -> Option<&'a Path> {
        self.path.strip_prefix(workspace).ok()
    }

    fn reopen(&self) -> io::Result<File> {
        let mut file = self.file.try_clone()?;
        file.rewind()?;
        Ok(file)
    }

    fn require_distinct_inode(&self, metadata: &Metadata, path: &Path) -> io::Result<()> {
        if metadata.dev() == self.metadata.dev() && metadata.ino() == self.metadata.ino() {
            return Err(private_identity_entry(path));
        }
        Ok(())
    }

    fn require_distinct_file(
        &self,
        file: &mut File,
        metadata: &Metadata,
        path: &Path,
    ) -> io::Result<()> {
        self.require_distinct_inode(metadata, path)?;
        if metadata.len() == self.metadata.len() {
            let mut digest = Sha256::new();
            io::copy(&mut file.take(metadata.len()), &mut digest)?;
            let digest: [u8; 32] = digest.finalize().into();
            if digest == self.digest {
                return Err(private_identity_entry(path));
            }
            file.rewind()?;
        }
        Ok(())
    }
}

fn private_identity_entry(path: &Path) -> io::Error {
    io::Error::other(format!(
        "repository path {} contains the selected installer identity",
        path.display()
    ))
}

struct HashWriter<W> {
    output: W,
    digest: Sha256,
}

impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.output.write(bytes)?;
        self.digest.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn append<W: Write>(
    tar: &mut Builder<W>,
    root: &File,
    source: &Path,
    dest: &Path,
    entry: &Entry,
    private_identity: Option<&PrivateIdentity>,
) -> io::Result<()> {
    let mut header = Header::new_gnu();
    match entry {
        Entry::Directory => {
            header.set_entry_type(EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            tar.append_data(&mut header, dest, io::empty())
        }
        Entry::Regular => {
            let mut file = open_regular(root, source)?.ok_or_else(|| changed(source))?;
            let metadata = file.metadata()?;
            if let Some(identity) = private_identity {
                identity.require_distinct_file(&mut file, &metadata, dest)?;
            }
            let mode = if metadata.permissions().mode() & 0o100 == 0 {
                0o644
            } else {
                0o755
            };
            header.set_entry_type(EntryType::Regular);
            header.set_mode(mode);
            header.set_size(metadata.len());
            let mut data = (&mut file).take(metadata.len());
            tar.append_data(&mut header, dest, &mut data)?;
            if data.limit() != 0 || file.read(&mut [0])? != 0 {
                return Err(changed(source));
            }
            Ok(())
        }
        Entry::Symlink(target) => {
            header.set_entry_type(EntryType::Symlink);
            header.set_mode(0o777);
            header.set_size(0);
            let target = target.as_os_str().as_bytes();
            if target.len() <= header.as_old().linkname.len() {
                header.set_link_name_literal(target)?;
            } else {
                let mut extension = Header::new_gnu();
                let name = b"././@LongLink";
                extension.as_old_mut().name[..name.len()].copy_from_slice(name);
                extension.set_entry_type(EntryType::GNULongLink);
                extension.set_mode(0o644);
                extension.set_size(target.len() as u64 + 1);
                extension.set_cksum();
                tar.append(&extension, target.chain(&[0][..]))?;
            }
            tar.append_data(&mut header, dest, io::empty())
        }
    }
}

fn changed(path: &Path) -> io::Error {
    io::Error::other(format!("repository path changed: {}", path.display()))
}

fn collect_tree(
    root: &File,
    relative: &Path,
    excluded: &impl Fn(&Path) -> bool,
    entries: &mut Entries,
) -> io::Result<()> {
    let mut directories = vec![relative.to_owned()];
    while let Some(path) = directories.pop() {
        let dir = open_directory(root, &path)?.ok_or_else(|| changed(&path))?;
        for entry in fs::read_dir(fd_path(&dir))? {
            let child = path.join(entry?.file_name());
            if excluded(&child) {
                continue;
            }
            let entry = entry_at(root, &child)?.ok_or_else(|| changed(&child))?;
            if matches!(entry, Entry::Directory) {
                directories.push(child.clone());
            }
            entries.insert(child, entry);
        }
    }
    Ok(())
}

fn add_git_path(root: &File, path: &Path, entries: &mut Entries) -> io::Result<()> {
    let Some(entry) = entry_at(root, path)? else {
        // Git retains the index entry when the worktree file has been deleted.
        return Ok(());
    };
    if matches!(entry, Entry::Directory) {
        let directory = open_directory(root, path)?.ok_or_else(|| changed(path))?;
        if metadata_at(&directory, Path::new(".git"))?.is_some() {
            return Err(io::Error::other(format!(
                "cannot embed nested Git repository {}",
                path.display()
            )));
        }
    }
    for parent in path
        .ancestors()
        .skip(1)
        .take_while(|path| !path.as_os_str().is_empty())
    {
        if entries
            .insert(parent.to_owned(), Entry::Directory)
            .is_some()
        {
            break;
        }
    }
    entries.insert(path.to_owned(), entry);
    Ok(())
}

fn resolve(entries: &Entries, path: &Path) -> io::Result<()> {
    let mut resolved = PathBuf::new();
    let mut pending = raw_components(path)
        .map(OsStr::to_owned)
        .collect::<VecDeque<_>>();
    let mut followed = 0;
    if path.has_root() {
        return Err(io::Error::other("absolute workspace path"));
    }
    while let Some(component) = pending.pop_front() {
        if component == ".." {
            if !resolved.pop() {
                return Err(io::Error::other("path escapes the workspace"));
            }
            continue;
        }
        if component == "." || component.is_empty() {
            continue;
        }
        resolved.push(component);
        match entries.get(&resolved) {
            Some(Entry::Directory) => {}
            Some(Entry::Regular) if pending.is_empty() => {}
            Some(Entry::Symlink(target)) => {
                followed += 1;
                if followed > 40 || target.has_root() {
                    return Err(io::Error::other("unsafe or cyclic workspace symbolic link"));
                }
                resolved.pop();
                for part in raw_components(target).rev() {
                    pending.push_front(part.to_owned());
                }
            }
            _ => {
                return Err(io::Error::other(format!(
                    "path {} is absent from the repository payload",
                    resolved.display()
                )));
            }
        }
    }
    Ok(())
}

fn raw_components(path: &Path) -> impl DoubleEndedIterator<Item = &OsStr> {
    path.as_os_str()
        .as_bytes()
        .split(|byte| *byte == b'/')
        .map(OsStr::from_bytes)
}

fn entry_at(root: &File, path: &Path) -> io::Result<Option<Entry>> {
    if path.iter().any(|component| component == ".git") {
        return Err(io::Error::other(format!(
            "cannot embed nested Git metadata {}",
            path.display()
        )));
    }
    let Some(parent) = open_directory(root, path.parent().expect("relative entry path"))? else {
        return Ok(None);
    };
    let physical = fd_path(&parent).join(path.file_name().expect("entry name"));
    let Some(meta) = optional(fs::symlink_metadata(&physical))? else {
        return Ok(None);
    };
    let entry = if meta.is_dir() {
        Entry::Directory
    } else if meta.is_file() {
        Entry::Regular
    } else if meta.is_symlink() {
        Entry::Symlink(fs::read_link(physical)?)
    } else {
        return Err(io::Error::other(format!(
            "cannot embed unsupported repository entry {}",
            path.display()
        )));
    };
    Ok(Some(entry))
}

fn fd_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn open_directory(root: &File, path: &Path) -> io::Result<Option<File>> {
    let mut directory = root.try_clone()?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other("invalid repository directory path"));
        };
        let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        directory = match openat(&directory, name, flags, Mode::empty()) {
            Ok(file) => file.into(),
            Err(Errno::ENOENT | Errno::ENOTDIR) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
    }
    Ok(Some(directory))
}

fn open_regular(root: &File, path: &Path) -> io::Result<Option<File>> {
    let Some(parent) = open_directory(root, path.parent().expect("relative file path"))? else {
        return Ok(None);
    };
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    match openat(
        &parent,
        path.file_name().expect("file name"),
        flags,
        Mode::empty(),
    ) {
        Ok(fd) => {
            let file = File::from(fd);
            if file.metadata()?.is_file() {
                Ok(Some(file))
            } else {
                Err(io::Error::other(format!(
                    "expected regular repository file {}",
                    path.display()
                )))
            }
        }
        Err(Errno::ENOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn metadata_at(root: &File, path: &Path) -> io::Result<Option<Metadata>> {
    let Some(parent) = open_directory(root, path.parent().expect("relative entry path"))? else {
        return Ok(None);
    };
    optional(fs::symlink_metadata(
        fd_path(&parent).join(path.file_name().expect("entry name")),
    ))
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
