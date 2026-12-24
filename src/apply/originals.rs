use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, fchmod, mkdirat};
use nix::unistd::{Group, fchown, geteuid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::secrets::workspace::{encrypt_into, encryptor};
use crate::state::ApplyStore;
use crate::state::originals::{Intent, Original};
use crate::target::actions::identity::{self, Identity};
use crate::target::sensitive::TargetKey;
use crate::target::{ResourceKind, descriptor_path, open_parent, withdrawal};

const DIR: OFlag = OFlag::O_DIRECTORY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

#[derive(Deserialize, Serialize)]
pub(super) struct Manifest {
    path: PathBuf,
    kind: Option<ResourceKind>,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    link: Option<Vec<u8>>,
    digest: Option<String>,
    recipient: Option<String>,
}

pub(super) struct Source {
    pub entry: Option<File>,
    pub contents: Option<File>,
    pub link: Option<Vec<u8>>,
}

pub(crate) fn preview_directory() -> PathBuf {
    PathBuf::from("/var/lib/dotm/originals").join(geteuid().to_string())
}

impl Original {
    pub(crate) fn location(&self) -> PathBuf {
        self.root.join(self.owner.to_string()).join(&self.id)
    }

    fn directory(&self) -> io::Result<File> {
        if !valid_id(&self.id) || self.owner != geteuid().as_raw() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "original is accessible only to the target identity that captured it",
            ));
        }
        let owner = owner_directory(&self.root, false)?;
        private_dir(&owner, self.id.as_str(), false)
    }

    pub(crate) fn availability(&self, path: &Path, key: &TargetKey) -> io::Result<()> {
        let (directory, manifest) = self.read(path)?;
        if let Some(recipient) = &manifest.recipient {
            key.get(recipient)?;
        }
        manifest.payload(&directory).map(drop)
    }

    pub(super) fn read(&self, path: &Path) -> io::Result<(File, Manifest)> {
        let directory = self.directory()?;
        let file = open_private(&directory, "manifest.json")?;
        let mut bytes = Vec::new();
        file.take(65536).read_to_end(&mut bytes)?;
        if crate::bundle::sha256(&bytes) != self.manifest_digest {
            return Err(io::Error::other("original metadata has changed"));
        }
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if manifest.path != path || manifest.kind != self.kind {
            return Err(io::Error::other(
                "original metadata does not match the withdrawn path",
            ));
        }
        Ok((directory, manifest))
    }
}

impl Manifest {
    fn payload(&self, directory: &File) -> io::Result<Option<File>> {
        if self.kind != Some(ResourceKind::File) {
            return Ok(None);
        }
        let mut file = open_private(directory, "payload")?;
        if Some(digest(&mut file)?) != self.digest {
            return Err(io::Error::other("original payload has changed"));
        }
        file.rewind()?;
        Ok(Some(file))
    }

    pub(super) fn restore(
        &self,
        directory: &File,
        key: &TargetKey,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let Some(payload) = self.payload(directory)? else {
            return Ok(());
        };
        if let Some(recipient) = &self.recipient {
            crate::secrets::decrypt(payload, key.get(recipient)?, output)
        } else {
            io::copy(&mut std::io::BufReader::new(payload), output)?;
            Ok(())
        }
    }

    pub(super) fn link(&self) -> Option<PathBuf> {
        self.link
            .as_ref()
            .map(|bytes| std::ffi::OsString::from_vec(bytes.clone()).into())
    }
}

pub(super) fn capture(
    store: &mut ApplyStore<'_>,
    run: i64,
    path: &Path,
    kind: ResourceKind,
    recipient: Option<&str>,
    source: Source,
    (publication, stage): (&File, Option<&OsStr>),
) -> io::Result<Option<PathBuf>> {
    let root = store.originals_root();
    let owner = owner_directory(&root, true)?;
    let temp = tempfile::Builder::new()
        .prefix("original-")
        .rand_bytes(24)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(descriptor_path(&owner))?;
    let id = temp
        .path()
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| io::Error::other("original directory has no identifier"))?
        .to_owned();
    let directory = private_dir(&owner, id.as_str(), false)?;
    let metadata = source.entry.as_ref().map(File::metadata).transpose()?;
    let before = metadata.as_ref().map(withdrawal::metadata_fingerprint);
    let displaced = source
        .entry
        .as_ref()
        .map(nix::sys::stat::fstat)
        .transpose()?
        .as_ref()
        .map(super::files::renamed_identity);
    let original_kind = metadata.as_ref().map(ResourceKind::from_metadata);
    let mut manifest = Manifest {
        path: path.to_owned(),
        kind: original_kind,
        uid: metadata.as_ref().map_or(0, MetadataExt::uid),
        gid: metadata.as_ref().map_or(0, MetadataExt::gid),
        mode: metadata.as_ref().map_or(0, |stat| stat.mode() & 0o7777),
        link: source.link,
        digest: None,
        recipient: None,
    };
    if let Some(mut input) = source.contents {
        let mut output = create_private(&directory, "payload")?;
        if let Some(recipient) = recipient {
            encrypt_into(&mut input, &mut output, encryptor(recipient)?)?;
            manifest.recipient = Some(recipient.to_owned());
        } else {
            io::copy(&mut input, &mut output)?;
        }
        output.sync_all()?;
        output.rewind()?;
        manifest.digest = Some(digest(&mut output)?);
    }
    if let (Some(entry), Some(before)) = (source.entry, &before)
        && withdrawal::metadata_fingerprint(&entry.metadata()?) != *before
    {
        return Err(io::Error::other("target changed while saving its original"));
    }
    let mut manifest_file = create_private(&directory, "manifest.json")?;
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    manifest_file.write_all(&manifest_bytes)?;
    manifest_file.flush()?;
    manifest_file.sync_all()?;
    directory.sync_all()?;
    owner.sync_all()?;
    let original = Original {
        id,
        owner: geteuid().as_raw(),
        kind: original_kind,
        root,
        manifest_digest: crate::bundle::sha256(&manifest_bytes),
    };
    let intent = Intent {
        run,
        kind,
        before,
        displaced,
        after: encode_identity(publication)?,
        stage: stage.and_then(OsStr::to_str).map(str::to_owned),
    };
    store
        .stage_original(path, &original, &intent)
        .map_err(io::Error::other)?;
    let _ = temp.keep();
    Ok(original_kind.map(|kind| {
        let entry = if kind == ResourceKind::File {
            "payload"
        } else {
            "manifest.json"
        };
        original.location().join(entry)
    }))
}

pub(super) fn encode_identity(file: &File) -> io::Result<String> {
    serde_json::to_string(&Identity::from_file(file)?).map_err(io::Error::other)
}

pub(super) fn cleanup(store: &mut ApplyStore<'_>, original: &Original) -> io::Result<()> {
    let directory = match original.directory() {
        Ok(directory) => Some(directory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if let Some(directory) = directory {
        for entry in ["payload", "manifest.json"] {
            match fs::remove_file(descriptor_path(&directory).join(entry)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        directory.sync_all()?;
        let owner = owner_directory(&original.root, false)?;
        fs::remove_dir(descriptor_path(&owner).join(&original.id))?;
        owner.sync_all()?;
    }
    store
        .forget_original(&original.id)
        .map_err(io::Error::other)
}

pub(super) fn recover(store: &mut ApplyStore<'_>, key: &TargetKey) -> io::Result<()> {
    for operation in store.original_operations().map_err(io::Error::other)? {
        let original = &operation.original;
        let path = &operation.path;
        if operation.status == "cleanup" {
            if original.owner == geteuid().as_raw() {
                cleanup(store, original)?;
            }
            continue;
        }
        let (directory, manifest) = original.read(path)?;
        let intent = operation
            .intent
            .ok_or_else(|| io::Error::other("missing original operation intent"))?;
        if identity::published(path, &intent.after)? {
            if operation.status == "restoring" {
                super::files::verify_restored_original(path, original, &directory, &manifest, key)?;
            }
            super::files::recover_original_stage(path, &intent, true)?;
            if operation.status == "capturing" {
                store
                    .recover_capture(path, original, intent.kind)
                    .map_err(io::Error::other)?;
            } else {
                store
                    .finish_file_withdrawal(intent.run, path, intent.kind, false, true, Some(true))
                    .map_err(io::Error::other)?;
                cleanup(store, original)?;
            }
        } else if withdrawal::observe(path)?.map(|item| item.metadata_fingerprint())
            == intent.before
        {
            super::files::recover_original_stage(path, &intent, false)?;
            if operation.status == "capturing" {
                store
                    .set_original_status(&original.id, "cleanup")
                    .map_err(io::Error::other)?;
                cleanup(store, original)?;
            } else {
                store
                    .set_original_status(&original.id, "active")
                    .map_err(io::Error::other)?;
            }
        } else {
            return Err(io::Error::other(format!(
                "cannot recover original operation for {} because the path changed",
                path.display()
            )));
        }
    }
    Ok(())
}

fn valid_id(name: &str) -> bool {
    name.strip_prefix("original-")
        .is_some_and(|id| id.len() == 24 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn owner_directory(path: &Path, create: bool) -> io::Result<File> {
    let parent = open_parent(path)?.ok_or(io::ErrorKind::NotFound)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let root = if path == Path::new("/var/lib/dotm/originals") {
        system_store(&parent, name, create)?
    } else {
        private_dir(&parent, name, create)?
    };
    private_dir(&root, geteuid().to_string().as_str(), create)
}

fn system_store(parent: &File, name: &OsStr, create: bool) -> io::Result<File> {
    let group = Group::from_name("dotm")?
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "dotm group is missing"))?;
    let open = || -> io::Result<File> {
        Ok(openat(parent, name, OFlag::O_RDONLY | DIR, Mode::empty())?.into())
    };
    let root = match open() {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound && create && geteuid().is_root() => {
            // A chroot or standalone binary can apply before tmpfiles has run.
            match mkdirat(parent, name, Mode::S_IRWXU) {
                Ok(()) => {
                    let root = open()?;
                    fchown(&root, None, Some(group.gid))?;
                    fchmod(&root, Mode::from_bits_truncate(0o1770))?;
                    root.sync_all()?;
                    let synced: File =
                        openat(parent, ".", OFlag::O_RDONLY | DIR, Mode::empty())?.into();
                    synced.sync_all()?;
                    root
                }
                Err(Errno::EEXIST) => open()?,
                Err(error) => return Err(error.into()),
            }
        }
        Err(error) => return Err(error),
    };
    let stat = root.metadata()?;
    if stat.uid() != 0 || stat.gid() != group.gid.as_raw() || stat.mode() & 0o7777 != 0o1770 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "originals directory must be root:dotm with mode 1770",
        ));
    }
    Ok(root)
}

fn private_dir(
    parent: &File,
    name: &(impl nix::NixPath + ?Sized),
    create: bool,
) -> io::Result<File> {
    let created = if create {
        match mkdirat(parent, name, Mode::S_IRWXU) {
            Ok(()) => true,
            Err(Errno::EEXIST) => false,
            Err(error) => return Err(error.into()),
        }
    } else {
        false
    };
    let dir: File = openat(parent, name, OFlag::O_RDONLY | DIR, Mode::empty())?.into();
    if created && dir.metadata()?.uid() == geteuid().as_raw() {
        // Linux inherits setgid from a setgid parent even with a 0700 mkdir.
        fchmod(&dir, Mode::S_IRWXU)?;
        let synced: File = openat(parent, ".", OFlag::O_RDONLY | DIR, Mode::empty())?.into();
        dir.sync_all()?;
        synced.sync_all()?;
    }
    let stat = dir.metadata()?;
    if stat.uid() != geteuid().as_raw() || stat.mode() & 0o7777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "original store directory has unexpected ownership or permissions",
        ));
    }
    Ok(dir)
}

fn open_private(directory: &File, name: &str) -> io::Result<File> {
    let file: File = openat(
        directory,
        name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?
    .into();
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != geteuid().as_raw()
        || meta.mode() & 0o7777 != 0o600
    {
        return Err(io::Error::other(
            "original data has unexpected ownership, type or permissions",
        ));
    }
    Ok(file)
}

fn create_private(directory: &File, name: &str) -> io::Result<File> {
    Ok(openat(
        directory,
        name,
        OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::S_IRUSR | Mode::S_IWUSR,
    )?
    .into())
}

fn digest(input: &mut impl Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn link_bytes(target: &OsStr) -> Vec<u8> {
    target.as_bytes().to_vec()
}
