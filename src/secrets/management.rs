use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use age::armor::ArmoredReader;
use age::secrecy::{ExposeSecret, SecretString};
use nix::fcntl::{RenameFlags, renameat2};
use nix::sys::termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr};
use nix::unistd::{Gid, fchown, geteuid};
use zeroize::Zeroizing;

use super::cancel::Cancellation;
use super::private_file;
use super::workspace::{self, PUBLIC_KEY, transaction};
use super::{
    Identity, SYSTEM_IDENTITY, check_system_identity, generate_identity, path_error, read_identity,
    read_identity_bytes,
};
use crate::bundle::sha256;
use crate::config::{SYSTEM_CURRENT, SYSTEM_WORKSPACE, ensure_current_dir, open_current_dir};
use crate::target::descriptor_path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    RotatePreview,
    Write,
    Create,
}

enum ExpectedIdentity {
    Absent,
    Digest(String),
}

impl ExpectedIdentity {
    fn parse(value: &str) -> Option<Self> {
        if value == "absent" {
            Some(Self::Absent)
        } else if crate::bundle::is_sha256(value) {
            Some(Self::Digest(value.to_owned()))
        } else {
            None
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Absent => "absent",
            Self::Digest(value) => value,
        }
    }
}

struct NewIdentity<'a> {
    recipient: &'a str,
    encoded: &'a [u8],
    expected: ExpectedIdentity,
}

struct PendingIdentity {
    path: PathBuf,
    expected: ExpectedIdentity,
}

struct Store {
    path: PathBuf,
    name: OsString,
    directory: File,
    pending_prefix: String,
    recover: bool,
    system: bool,
}

impl Store {
    fn open(
        workspace: &Path,
        identity: Option<&Path>,
        access: Access,
        cancellation: &Cancellation,
    ) -> io::Result<Self> {
        let path = identity.unwrap_or_else(|| Path::new(SYSTEM_IDENTITY));
        let name = path
            .file_name()
            .filter(|name| {
                path.as_os_str()
                    .as_encoded_bytes()
                    .rsplit(|byte| *byte == b'/')
                    .next()
                    == Some(name.as_encoded_bytes())
            })
            .ok_or_else(|| path_error(path, io::Error::other("需要私钥文件路径")))?;
        let system = path == Path::new(SYSTEM_IDENTITY);
        let parent = parent_directory(path);
        let (directory, physical_parent) = if system {
            let directory = if access == Access::Create {
                ensure_current_dir()
            } else {
                open_current_dir()
                    .and_then(|directory| directory.ok_or_else(|| io::ErrorKind::NotFound.into()))
            }
            .map_err(|error| path_error(path, error))?;
            (
                File::open(descriptor_path(&directory)).map_err(|error| path_error(path, error))?,
                PathBuf::from(SYSTEM_CURRENT),
            )
        } else {
            let physical_parent =
                fs::canonicalize(parent).map_err(|error| path_error(path, error))?;
            (
                workspace::directory(&physical_parent).map_err(|error| path_error(path, error))?,
                physical_parent,
            )
        };
        let canonical_workspace = fs::canonicalize(workspace)?;
        let outside_workspace = !physical_parent.starts_with(&canonical_workspace);
        // Only the fixed system store lives inside the installed workspace.
        let installed_store =
            identity.is_none() && canonical_workspace == Path::new(SYSTEM_WORKSPACE);
        let metadata = directory.metadata()?;
        let protected = metadata.uid() == geteuid().as_raw() && metadata.mode() & 0o022 == 0;
        let recover = (outside_workspace || installed_store) && protected;
        if access != Access::Read && !recover {
            return Err(path_error(
                path,
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "private key storage must be outside the workspace in a directory owned by the caller and protected from other writers",
                ),
            ));
        }
        if recover {
            cancellation.lock(&directory)?;
        }
        let workspace_id = sha256(canonical_workspace.as_os_str().as_encoded_bytes());
        let identity_id = sha256(name.as_encoded_bytes());
        let store_id = sha256(format!("{workspace_id}:{identity_id}").as_bytes());
        let pending_prefix = format!(".identity-{store_id}-");
        Ok(Self {
            path: path.to_owned(),
            name: name.to_owned(),
            directory,
            pending_prefix,
            recover,
            system,
        })
    }

    fn identity_path(&self) -> PathBuf {
        descriptor_path(&self.directory).join(&self.name)
    }

    fn parse_pending<'a>(&self, name: &'a OsStr) -> Option<(&'a str, ExpectedIdentity)> {
        let (recipient, expected) = name
            .to_str()?
            .strip_prefix(&self.pending_prefix)?
            .strip_suffix(".pending")?
            .split_once('-')?;
        if !crate::bundle::is_sha256(recipient) {
            return None;
        }
        Some((recipient, ExpectedIdentity::parse(expected)?))
    }

    fn clean_unselected(&self, recipient: Option<&str>) -> io::Result<()> {
        let selected = recipient.map(|value| sha256(value.as_bytes()));
        let mut removed = false;
        for entry in fs::read_dir(descriptor_path(&self.directory))? {
            let entry = entry?;
            if self
                .parse_pending(&entry.file_name())
                .is_some_and(|(hash, _)| selected.as_deref() != Some(hash))
                && entry.file_type()?.is_file()
            {
                fs::remove_file(entry.path())?;
                removed = true;
            }
        }
        if removed {
            self.directory.sync_all()?;
        }
        Ok(())
    }

    fn pending(&self, recipient: &str) -> io::Result<Option<PendingIdentity>> {
        let hash = sha256(recipient.as_bytes());
        let mut pending = None;
        for entry in fs::read_dir(descriptor_path(&self.directory))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((candidate, expected)) = self.parse_pending(&name) else {
                continue;
            };
            if candidate != hash {
                continue;
            }
            if !entry.file_type()?.is_file() || pending.is_some() {
                return Err(path_error(
                    &self.path,
                    io::Error::other("invalid or multiple pending private keys for this recipient"),
                ));
            }
            pending = Some(PendingIdentity {
                path: entry.path(),
                expected,
            });
        }
        Ok(pending)
    }

    fn check_expected(&self, expected: &ExpectedIdentity) -> io::Result<()> {
        match expected {
            ExpectedIdentity::Absent => self.check_unused(),
            ExpectedIdentity::Digest(digest) => {
                let unchanged = private_file::open_identity(&self.identity_path())
                    .and_then(read_identity_bytes)
                    .is_ok_and(|bytes| sha256(&bytes) == digest.as_str());
                if !unchanged {
                    return Err(path_error(
                        &self.path,
                        io::Error::other("active private key changed or is missing"),
                    ));
                }
                Ok(())
            }
        }
    }

    fn promote(&self, pending: &PendingIdentity) -> io::Result<()> {
        let promote = || {
            match &pending.expected {
                ExpectedIdentity::Absent => renameat2(
                    &self.directory,
                    pending.path.file_name().expect("pending identity name"),
                    &self.directory,
                    self.name.as_os_str(),
                    RenameFlags::RENAME_NOREPLACE,
                )?,
                expected @ ExpectedIdentity::Digest(_) => {
                    self.check_expected(expected)?;
                    fs::rename(&pending.path, self.identity_path())?;
                }
            }
            self.directory.sync_all()
        };
        promote().map_err(|error| {
            path_error(
                &self.path,
                io::Error::new(
                    error.kind(),
                    format!("无法将待定私钥提升为正式私钥: {error}"),
                ),
            )
        })
    }

    fn check_unused(&self) -> io::Result<()> {
        match fs::symlink_metadata(self.identity_path()) {
            Ok(_) => Err(path_error(
                &self.path,
                io::Error::from(io::ErrorKind::AlreadyExists),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn create(&self, destination: &Path, raw: &[u8]) -> io::Result<()> {
        private_file::create(destination, false, |file, _| {
            if self.system {
                fchown(&*file, None, Some(Gid::from_raw(0)))?;
            }
            file.write_all(raw)
        })
        .map_err(|error| path_error(&self.path, error))
    }

    fn stage(&self, identity: NewIdentity<'_>) -> io::Result<PendingIdentity> {
        let hash = sha256(identity.recipient.as_bytes());
        let expected = identity.expected;
        let path = descriptor_path(&self.directory).join(format!(
            "{}{hash}-{}.pending",
            self.pending_prefix,
            expected.as_str(),
        ));
        self.create(&path, identity.encoded)?;
        self.directory.sync_all()?;
        Ok(PendingIdentity { path, expected })
    }

    fn read(
        &self,
        recipient: &str,
        access: Access,
        cancellation: &Cancellation,
    ) -> io::Result<Unlocked> {
        // The recovered public key selects the staged identity if publication
        // completed but promotion did not.
        let pending = if self.recover {
            self.pending(recipient)?
        } else {
            None
        };
        let path = pending
            .as_ref()
            .map_or_else(|| self.identity_path(), |pending| pending.path.clone());
        let read = || {
            let file = private_file::open_identity(&path)?;
            if self.system {
                check_system_identity(&file)?;
            } else if pending.is_some() || matches!(access, Access::Write | Access::RotatePreview) {
                let metadata = file.metadata()?;
                if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o7777 != 0o600 {
                    return Err(io::Error::other(
                        "expected private key owned by the caller with mode 0600",
                    ));
                }
            }
            let unlocked = unlock_file(file, !self.system, cancellation)?;
            matches_workspace(&unlocked.identity, recipient)?;
            Ok(unlocked)
        };
        let unlocked = read().map_err(|error| path_error(&self.path, error))?;
        if access == Access::RotatePreview {
            if let Some(pending) = pending {
                self.check_expected(&pending.expected)?;
            }
        } else {
            if let Some(pending) = pending {
                self.promote(&pending)?;
            }
            if self.recover {
                self.clean_unselected(Some(recipient))?;
            }
        }
        Ok(unlocked)
    }
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

struct Unlocked {
    identity: Identity,
    raw: Zeroizing<Vec<u8>>,
    passphrase: Option<SecretString>,
    encrypted: Option<Zeroizing<Vec<u8>>>,
}

fn unlock_file(
    file: File,
    allow_encrypted: bool,
    cancellation: &Cancellation,
) -> io::Result<Unlocked> {
    let encoded = read_identity_bytes(file)?;
    let (raw, passphrase, encrypted) = if allow_encrypted && is_encrypted(&encoded) {
        let passphrase = prompt("口令: ", cancellation)?;
        let raw = unseal(&encoded, &passphrase)?;
        (raw, Some(passphrase), Some(encoded))
    } else {
        (encoded, None, None)
    };
    let identity = read_identity(&raw)?;
    Ok(Unlocked {
        identity,
        raw,
        passphrase,
        encrypted,
    })
}

pub fn init(workspace_path: &Path, selected: Option<&Path>) -> io::Result<String> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    check_uninitialized(workspace_path, &cancellation)?;
    let store = Store::open(workspace_path, selected, Access::Create, &cancellation)?;
    store.check_unused()?;
    store.clean_unselected(None)?;
    let raw = generate_identity();
    let identity = read_identity(raw.as_bytes())?;
    install(
        workspace_path,
        &store,
        NewIdentity {
            recipient: &identity.recipient,
            encoded: raw.as_bytes(),
            expected: ExpectedIdentity::Absent,
        },
        BTreeMap::new(),
        &cancellation,
        || check_uninitialized(workspace_path, &cancellation),
    )?;
    Ok(identity.recipient)
}

pub fn import(workspace_path: &Path, input: &Path, selected: Option<&Path>) -> io::Result<String> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    let recipient = workspace::optional_public(workspace_path)?;
    if recipient.is_none() {
        check_no_ciphertext(workspace_path, &cancellation)?;
    }
    let unlocked = unlock_file(private_file::open_identity(input)?, true, &cancellation)
        .map_err(|error| path_error(input, error))?;
    if let Some(recipient) = &recipient {
        matches_workspace(&unlocked.identity, recipient)?;
    }
    let store = Store::open(workspace_path, selected, Access::Create, &cancellation)?;
    let identity = unlocked.identity.recipient;
    if recipient.is_some() && store.pending(&identity)?.is_some() {
        return Err(io::Error::other(
            "a private key already exists for this workspace",
        ));
    }
    store.check_unused()?;
    store.clean_unselected(recipient.as_deref())?;
    if recipient.is_some() {
        store.create(&store.identity_path(), &unlocked.raw)?;
    } else {
        install(
            workspace_path,
            &store,
            NewIdentity {
                recipient: &identity,
                encoded: &unlocked.raw,
                expected: ExpectedIdentity::Absent,
            },
            BTreeMap::new(),
            &cancellation,
            || check_uninitialized(workspace_path, &cancellation),
        )?;
    }
    Ok(identity)
}

pub fn export(workspace_path: &Path, output: &Path, selected: Option<&Path>) -> io::Result<()> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    let recipient = verified_recipient(workspace_path)?;
    outside_workspace(workspace_path, parent_directory(output))?;
    if selected.is_none() && crate::daemon::client::try_check_identity(&recipient)? {
        let passphrase = new_passphrase(&cancellation)?;
        cancellation.check()?;
        let encoded = crate::daemon::client::try_seal_identity(&recipient, &passphrase)?
            .ok_or_else(|| io::Error::other("dotm daemon became unavailable during export"))?;
        return private_file::create(output, false, |file, _| file.write_all(&encoded))
            .map_err(|error| path_error(output, error));
    }
    let unlocked = Store::open(workspace_path, selected, Access::Read, &cancellation)?.read(
        &recipient,
        Access::Read,
        &cancellation,
    )?;
    let encoded = match unlocked.encrypted {
        Some(encoded) => encoded,
        None => Zeroizing::new(protect(&unlocked.raw, new_passphrase(&cancellation)?)?),
    };
    private_file::create(output, false, |file, _| file.write_all(&encoded))
        .map_err(|error| path_error(output, error))
}

/// Validate a rotation under the same workspace and identity constraints without
/// publishing a pending transaction, promoting keys, or changing any ciphertext.
pub fn preview_rotation(workspace_path: &Path, selected: Option<&Path>) -> io::Result<Vec<String>> {
    let _workspace = crate::bundle::lock_workspace_preview(workspace_path)?;
    let cancellation = Cancellation::watch()?;
    let recipient = verified_recipient(workspace_path)?;
    let store = Store::open(
        workspace_path,
        selected,
        Access::RotatePreview,
        &cancellation,
    )?;
    let unlocked = store.read(&recipient, Access::RotatePreview, &cancellation)?;
    workspace::validate_rotation_items(workspace_path, &unlocked.identity, &cancellation)
}

pub fn rotate(workspace_path: &Path, selected: Option<&Path>) -> io::Result<String> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    let recipient = verified_recipient(workspace_path)?;
    let store = Store::open(workspace_path, selected, Access::Write, &cancellation)?;
    let unlocked = store.read(&recipient, Access::Write, &cancellation)?;
    let generated = generate_identity();
    let new = read_identity(generated.as_bytes())?;
    let rotation = workspace::rotate_items(
        workspace_path,
        &unlocked.identity,
        &new.recipient,
        &cancellation,
    )?;
    let previous_digest = sha256(
        unlocked
            .encrypted
            .as_deref()
            .map_or_else(|| unlocked.raw.as_slice(), Vec::as_slice),
    );
    let encrypted = unlocked
        .passphrase
        .map(|passphrase| protect(generated.as_bytes(), passphrase))
        .transpose()?;
    let encoded = encrypted.as_deref().unwrap_or_else(|| generated.as_bytes());
    install(
        workspace_path,
        &store,
        NewIdentity {
            recipient: &new.recipient,
            encoded,
            expected: ExpectedIdentity::Digest(previous_digest),
        },
        rotation.changes,
        &cancellation,
        || {
            let paths = workspace::ciphertext_paths(workspace_path, || cancellation.check())?;
            let paths_match = paths.len() == rotation.before.len()
                && rotation
                    .before
                    .keys()
                    .all(|path| paths.contains(Path::new(path)));
            if workspace::public_key(workspace_path)? != recipient || !paths_match {
                return Err(io::Error::other(
                    "workspace changed during key rotation; retry",
                ));
            }
            for (path, before) in rotation.before {
                cancellation.check()?;
                let unchanged = workspace::read_optional(workspace_path, &path)?
                    .is_some_and(|bytes| sha256(&bytes) == before);
                if !unchanged {
                    return Err(path_error(
                        Path::new(&path),
                        io::Error::other("ciphertext changed during key rotation; retry"),
                    ));
                }
            }
            Ok(())
        },
    )?;
    Ok(new.recipient)
}

fn install(
    workspace_path: &Path,
    store: &Store,
    identity: NewIdentity<'_>,
    mut changes: BTreeMap<String, Option<Vec<u8>>>,
    cancellation: &Cancellation,
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    changes.insert(
        PUBLIC_KEY.to_owned(),
        Some(format!("{}\n", identity.recipient).into_bytes()),
    );
    cancellation.check()?;
    let pending = store.stage(identity)?;
    if let Err((committed, error)) = transaction::publish(
        workspace_path,
        changes,
        || cancellation.check(),
        || {
            validate()?;
            store.check_expected(&pending.expected)
        },
    ) {
        // Before journal publication this identity was never selected. Once
        // committed it must survive until readers finish applying the journal.
        if !committed {
            fs::remove_file(pending.path)?;
            store.directory.sync_all()?;
        }
        return Err(error);
    }
    store.promote(&pending)
}

fn outside_workspace(workspace: &Path, directory: &Path) -> io::Result<()> {
    if fs::canonicalize(directory)?.starts_with(fs::canonicalize(workspace)?) {
        return Err(io::Error::other(
            "private key storage must be outside the workspace",
        ));
    }
    Ok(())
}

pub fn verified_recipient(workspace_path: &Path) -> io::Result<String> {
    workspace::public_key(workspace_path)
}

fn check_uninitialized(workspace: &Path, cancellation: &Cancellation) -> io::Result<()> {
    if workspace::optional_public(workspace)?.is_some() {
        return Err(io::Error::other("keys/dotm.pub 已存在"));
    }
    check_no_ciphertext(workspace, cancellation)
}

fn check_no_ciphertext(workspace: &Path, cancellation: &Cancellation) -> io::Result<()> {
    if !workspace::ciphertext_paths(workspace, || cancellation.check())?.is_empty() {
        return Err(io::Error::other("工作区存在 age 密文但缺少 keys/dotm.pub"));
    }
    Ok(())
}

pub(super) fn unlock(
    workspace_path: &Path,
    recipient: &str,
    selected: Option<&Path>,
    cancellation: &Cancellation,
) -> io::Result<Identity> {
    Ok(
        Store::open(workspace_path, selected, Access::Read, cancellation)?
            .read(recipient, Access::Read, cancellation)?
            .identity,
    )
}

/// Re-encrypt the selected workspace identity in memory for an installation script.
pub fn seal_for_installation(
    workspace_path: &Path,
    recipient: &str,
    selected: Option<&Path>,
) -> io::Result<Vec<u8>> {
    let cancellation = Cancellation::watch()?;
    if selected.is_none() && crate::daemon::client::try_check_identity(recipient)? {
        let passphrase = prompt("安装口令: ", &cancellation)?;
        let confirmation = prompt("确认安装口令: ", &cancellation)?;
        if passphrase.expose_secret() != confirmation.expose_secret() {
            return Err(io::Error::other("两次输入的安装口令不一致"));
        }
        cancellation.check()?;
        return crate::daemon::client::try_seal_identity(recipient, &passphrase)?
            .ok_or_else(|| io::Error::other("封装私钥期间 dotm 守护进程不可用"));
    }
    let unlocked = Store::open(workspace_path, selected, Access::Read, &cancellation)?.read(
        recipient,
        Access::Read,
        &cancellation,
    )?;
    let passphrase = prompt("安装口令: ", &cancellation)?;
    if unlocked
        .passphrase
        .is_some_and(|old| passphrase.expose_secret() == old.expose_secret())
    {
        return Err(io::Error::other("请使用独立的安装口令"));
    }
    let confirmation = prompt("确认安装口令: ", &cancellation)?;
    if passphrase.expose_secret() != confirmation.expose_secret() {
        return Err(io::Error::other("两次输入的安装口令不一致"));
    }
    cancellation.check()?;
    protect(&unlocked.raw, passphrase)
}

/// Read and validate the selected workspace identity in memory for embedding in a disk image.
pub fn read_for_image(
    workspace_path: &Path,
    recipient: &str,
    selected: Option<&Path>,
) -> io::Result<Zeroizing<Vec<u8>>> {
    let cancellation = Cancellation::watch()?;
    let unlocked = Store::open(workspace_path, selected, Access::Read, &cancellation)?.read(
        recipient,
        Access::Read,
        &cancellation,
    )?;
    Ok(unlocked.raw)
}

pub fn read_explicit(path: &Path) -> io::Result<Identity> {
    let cancellation = Cancellation::watch()?;
    unlock_file(private_file::open_identity(path)?, true, &cancellation)
        .map(|unlocked| unlocked.identity)
        .map_err(|error| path_error(path, error))
}

pub fn read_explicit_raw(path: &Path) -> io::Result<(String, Zeroizing<Vec<u8>>)> {
    let cancellation = Cancellation::watch()?;
    unlock_file(private_file::open_identity(path)?, true, &cancellation)
        .map(|unlocked| (unlocked.identity.recipient, unlocked.raw))
        .map_err(|error| path_error(path, error))
}

fn is_encrypted(encoded: &[u8]) -> bool {
    encoded.starts_with(b"age-encryption.org/")
        || encoded.starts_with(b"-----BEGIN AGE ENCRYPTED FILE-----")
}

fn unseal(ciphertext: &[u8], passphrase: &SecretString) -> io::Result<Zeroizing<Vec<u8>>> {
    let invalid = || io::Error::other("需要经口令加密的 age 私钥文件");
    let decryptor =
        age::Decryptor::new_buffered(ArmoredReader::new(ciphertext)).map_err(|_| invalid())?;
    if !decryptor.is_scrypt() {
        return Err(invalid());
    }
    let key = age::scrypt::Identity::new(passphrase.clone());
    let mut raw = Zeroizing::new(Vec::new());
    super::decrypt_with(ciphertext, &key, &mut *raw)
        .map_err(|_| io::Error::other("无法解锁私钥（口令错误或文件已损坏）"))?;
    Ok(raw)
}

pub(crate) fn protect(raw: &[u8], passphrase: SecretString) -> io::Result<Vec<u8>> {
    let mut ciphertext = Vec::new();
    workspace::encrypt_into(
        raw,
        &mut ciphertext,
        age::Encryptor::with_user_passphrase(passphrase),
    )?;
    Ok(ciphertext)
}

fn matches_workspace(identity: &Identity, recipient: &str) -> io::Result<()> {
    if identity.recipient == recipient {
        Ok(())
    } else {
        Err(io::Error::other("私钥与 keys/dotm.pub 不匹配"))
    }
}

fn new_passphrase(cancellation: &Cancellation) -> io::Result<SecretString> {
    let passphrase = prompt("口令: ", cancellation)?;
    let confirmation = prompt("确认口令: ", cancellation)?;
    if passphrase.expose_secret() != confirmation.expose_secret() {
        return Err(io::Error::other("两次输入的口令不一致"));
    }
    Ok(passphrase)
}

struct TtyEcho<'a> {
    tty: &'a File,
    original: Termios,
}

impl Drop for TtyEcho<'_> {
    fn drop(&mut self) {
        let _ = tcsetattr(self.tty, SetArg::TCSANOW, &self.original);
    }
}

fn prompt(label: &str, cancellation: &Cancellation) -> io::Result<SecretString> {
    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|_| io::Error::other("输入口令需要控制终端"))?;
    let original = tcgetattr(&tty)?;
    let mut hidden = original.clone();
    hidden
        .local_flags
        .remove(LocalFlags::ECHO | LocalFlags::ECHONL);
    tcsetattr(&tty, SetArg::TCSANOW, &hidden)?;
    let restore = TtyEcho {
        tty: &tty,
        original,
    };
    (&tty).write_all(label.as_bytes())?;
    let mut passphrase = Zeroizing::new(String::new());
    let line = BufReader::new(cancellation.reader(tty.try_clone()?)?).read_line(&mut passphrase);
    drop(restore);
    writeln!(tty)?;
    line?;
    while passphrase.ends_with(['\r', '\n']) {
        passphrase.pop();
    }
    if passphrase.is_empty() {
        return Err(io::Error::other("口令不能为空"));
    }
    Ok(SecretString::from(passphrase.as_str()))
}
