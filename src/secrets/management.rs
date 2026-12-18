use std::collections::BTreeMap;
use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use age::armor::ArmoredReader;
use age::secrecy::{ExposeSecret, SecretString};
use nix::sys::termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr};
use nix::unistd::geteuid;
use zeroize::Zeroizing;

use super::cancel::Cancellation;
use super::private_file;
use super::workspace::{self, PUBLIC_KEY, transaction};
use super::{Identity, generate_identity, path_error, read_identity, read_identity_bytes};
use crate::bundle::sha256;

const IDENTITY: &str = "identity.age";

struct Store {
    path: PathBuf,
    directory: File,
    workspace_id: String,
}

impl Store {
    fn open(workspace: &Path, create: bool, cancellation: &Cancellation) -> io::Result<Self> {
        let base = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .map(|home| home.join(".local/share"))
            })
            .ok_or_else(|| io::Error::other("cannot locate the management data directory"))?;
        let path = base.join("dotm");
        if create {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&path)?;
        }
        outside_workspace(workspace, &path)?;
        let directory = workspace::directory(&path).map_err(|error| path_error(&path, error))?;
        if directory.metadata()?.uid() != geteuid().as_raw()
            || directory.metadata()?.mode() & 0o022 != 0
        {
            return Err(path_error(
                &path,
                io::Error::other(
                    "management data directory must be owned by the caller and protected from other writers",
                ),
            ));
        }
        cancellation.lock(&directory)?;
        let workspace_id = sha256(fs::canonicalize(workspace)?.as_os_str().as_encoded_bytes());
        Ok(Self {
            path,
            directory,
            workspace_id,
        })
    }

    fn identity_path(&self) -> PathBuf {
        self.path.join(IDENTITY)
    }

    fn staged_path(&self, recipient: &str) -> PathBuf {
        self.path.join(format!(
            "{}{}.pending",
            self.pending_prefix(),
            sha256(recipient.as_bytes())
        ))
    }

    fn pending_prefix(&self) -> String {
        format!(".identity-{}-", self.workspace_id)
    }

    fn clean_unselected(&self, recipient: Option<&str>) -> io::Result<()> {
        let selected = recipient.map(|value| self.staged_path(value));
        let prefix = self.pending_prefix();
        let mut removed = false;
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|name| name.strip_prefix(&prefix)?.strip_suffix(".pending"))
                .is_some_and(crate::bundle::is_sha256)
                && selected.as_ref().is_none_or(|path| *path != entry.path())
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

    fn pending(&self, recipient: &str) -> io::Result<Option<PathBuf>> {
        let path = self.staged_path(recipient);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(path)),
            Ok(_) => Err(path_error(
                &path,
                io::Error::other("invalid pending management identity"),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn promote(&self, recipient: &str) -> io::Result<()> {
        if let Some(path) = self.pending(recipient)? {
            fs::rename(path, self.identity_path())?;
            self.directory.sync_all()?;
        }
        Ok(())
    }

    fn check_unused(&self) -> io::Result<()> {
        let path = self.identity_path();
        match fs::symlink_metadata(&path) {
            Ok(_) => Err(path_error(
                &path,
                io::Error::from(io::ErrorKind::AlreadyExists),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn stage(&self, recipient: &str, ciphertext: &[u8]) -> io::Result<PathBuf> {
        let path = self.staged_path(recipient);
        if self.pending(recipient)?.is_some() {
            // Public workspace recovery already ran while taking the workspace
            // lock. A pending file for an uncommitted public key can be replaced.
            fs::remove_file(&path)?;
        }
        private_file::create(&path, false, |file, _| file.write_all(ciphertext))
            .map_err(|error| path_error(&path, error))?;
        self.directory.sync_all()?;
        Ok(path)
    }

    fn read(&self, recipient: &str, cancellation: &Cancellation) -> io::Result<Unlocked> {
        // A newly selected public key identifies which sealed file belongs to it,
        // including when the workspace commit survived a process interruption.
        let pending = self.pending(recipient)?;
        let path = pending
            .as_deref()
            .map_or_else(|| self.identity_path(), Path::to_owned);
        let file = private_file::open_identity(&path)?;
        let metadata = file.metadata()?;
        if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o7777 != 0o600 {
            return Err(path_error(
                &path,
                io::Error::other("expected management identity owned by the caller with mode 0600"),
            ));
        }
        let encoded = read_identity_bytes(file)?;
        let passphrase = prompt("Passphrase: ", cancellation)?;
        let raw = unseal(&encoded, &passphrase)?;
        let identity = read_identity(&raw)?;
        matches_workspace(&identity, recipient)?;
        if pending.is_some() {
            self.promote(recipient)?;
        }
        self.clean_unselected(Some(recipient))?;
        Ok(Unlocked {
            identity,
            raw,
            passphrase,
            encoded,
        })
    }
}

struct Unlocked {
    identity: Identity,
    raw: Zeroizing<Vec<u8>>,
    passphrase: SecretString,
    encoded: Zeroizing<Vec<u8>>,
}

pub fn init(workspace_path: &Path) -> io::Result<String> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    if workspace::optional_public(workspace_path)?.is_some() {
        return Err(io::Error::other("keys/dotm.pub already exists"));
    }
    check_no_ciphertext(workspace_path, &cancellation)?;
    let store = Store::open(workspace_path, true, &cancellation)?;
    store.check_unused()?;
    store.clean_unselected(None)?;
    let passphrase = new_passphrase(&cancellation)?;
    let raw = generate_identity();
    let identity = read_identity(raw.as_bytes())?;
    let encoded = protect(raw.as_bytes(), passphrase)?;
    install(
        workspace_path,
        &store,
        &identity.recipient,
        &encoded,
        BTreeMap::new(),
        &cancellation,
        || check_uninitialized(workspace_path, &cancellation),
    )?;
    Ok(identity.recipient)
}

pub fn import(workspace_path: &Path, input: &Path) -> io::Result<String> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    let recipient = workspace::optional_public(workspace_path)?;
    if recipient.is_none() {
        check_no_ciphertext(workspace_path, &cancellation)?;
    }
    let encoded = read_identity_bytes(private_file::open_identity(input)?)?;
    let (identity, encrypted) = if is_encrypted(&encoded) {
        let passphrase = prompt("Passphrase: ", &cancellation)?;
        (open_sealed(&encoded, &passphrase)?, encoded)
    } else {
        let identity = read_identity(&encoded)?;
        if let Some(recipient) = &recipient {
            matches_workspace(&identity, recipient)?;
        }
        let passphrase = new_passphrase(&cancellation)?;
        let encrypted = Zeroizing::new(protect(&encoded, passphrase)?);
        (identity, encrypted)
    };
    if let Some(recipient) = &recipient {
        matches_workspace(&identity, recipient)?;
    }
    let store = Store::open(workspace_path, true, &cancellation)?;
    if store.pending(&identity.recipient)?.is_some() && recipient.is_some() {
        return Err(io::Error::other(
            "a management identity already exists for this workspace",
        ));
    }
    store.check_unused()?;
    store.clean_unselected(recipient.as_deref())?;
    if recipient.is_some() {
        private_file::create(&store.identity_path(), false, |file, _| {
            file.write_all(&encrypted)
        })?;
    } else {
        install(
            workspace_path,
            &store,
            &identity.recipient,
            &encrypted,
            BTreeMap::new(),
            &cancellation,
            || check_uninitialized(workspace_path, &cancellation),
        )?;
    }
    Ok(identity.recipient)
}

pub fn export(workspace_path: &Path, output: &Path) -> io::Result<()> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    let recipient = verified_recipient(workspace_path)?;
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    outside_workspace(workspace_path, parent)?;
    let unlocked =
        Store::open(workspace_path, false, &cancellation)?.read(&recipient, &cancellation)?;
    private_file::create(output, false, |file, _| file.write_all(&unlocked.encoded))
        .map_err(|error| path_error(output, error))
}

pub fn rotate(workspace_path: &Path) -> io::Result<String> {
    let cancellation = Cancellation::watch()?;
    let _workspace = workspace::cancellable_lock(workspace_path, &cancellation)?;
    let recipient = verified_recipient(workspace_path)?;
    let store = Store::open(workspace_path, false, &cancellation)?;
    let unlocked = store.read(&recipient, &cancellation)?;
    let raw = generate_identity();
    let new = read_identity(raw.as_bytes())?;
    let rotation = workspace::rotate_items(
        workspace_path,
        &unlocked.identity,
        &new.recipient,
        &cancellation,
    )?;
    let encoded = protect(raw.as_bytes(), unlocked.passphrase)?;
    install(
        workspace_path,
        &store,
        &new.recipient,
        &encoded,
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
    recipient: &str,
    ciphertext: &[u8],
    mut changes: BTreeMap<String, Option<Vec<u8>>>,
    cancellation: &Cancellation,
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    changes.insert(
        PUBLIC_KEY.to_owned(),
        Some(format!("{recipient}\n").into_bytes()),
    );
    cancellation.check()?;
    let pending = store.stage(recipient, ciphertext)?;
    if let Err((committed, error)) =
        transaction::publish(workspace_path, changes, || cancellation.check(), validate)
    {
        // Before journal publication this identity was never selected. Once
        // committed it must survive until readers finish applying the journal.
        if !committed {
            fs::remove_file(pending)?;
            store.directory.sync_all()?;
        }
        return Err(error);
    }
    store.promote(recipient)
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
        return Err(io::Error::other("keys/dotm.pub already exists"));
    }
    check_no_ciphertext(workspace, cancellation)
}

fn check_no_ciphertext(workspace: &Path, cancellation: &Cancellation) -> io::Result<()> {
    if !workspace::ciphertext_paths(workspace, || cancellation.check())?.is_empty() {
        return Err(io::Error::other(
            "workspace age ciphertext exists without keys/dotm.pub",
        ));
    }
    Ok(())
}

pub(super) fn unlock(
    workspace_path: &Path,
    recipient: &str,
    cancellation: &Cancellation,
) -> io::Result<Identity> {
    Ok(Store::open(workspace_path, false, cancellation)?
        .read(recipient, cancellation)?
        .identity)
}

/// Re-encrypt the selected workspace identity in memory for an installation script.
pub fn seal_for_installation(workspace_path: &Path, recipient: &str) -> io::Result<Vec<u8>> {
    let cancellation = Cancellation::watch()?;
    let unlocked =
        Store::open(workspace_path, false, &cancellation)?.read(recipient, &cancellation)?;
    let passphrase = prompt("Installation passphrase: ", &cancellation)?;
    if passphrase.expose_secret() == unlocked.passphrase.expose_secret() {
        return Err(io::Error::other("use a separate installation passphrase"));
    }
    let confirmation = prompt("Confirm installation passphrase: ", &cancellation)?;
    if passphrase.expose_secret() != confirmation.expose_secret() {
        return Err(io::Error::other("installation passphrases do not match"));
    }
    cancellation.check()?;
    protect(&unlocked.raw, passphrase)
}

pub fn read_explicit(path: &Path) -> io::Result<Identity> {
    let encoded = read_identity_bytes(private_file::open_identity(path)?)?;
    let read = || {
        if is_encrypted(&encoded) {
            let cancellation = Cancellation::watch()?;
            open_sealed(&encoded, &prompt("Passphrase: ", &cancellation)?)
        } else {
            read_identity(&encoded)
        }
    };
    read().map_err(|error| path_error(path, error))
}

fn is_encrypted(encoded: &[u8]) -> bool {
    encoded.starts_with(b"age-encryption.org/")
        || encoded.starts_with(b"-----BEGIN AGE ENCRYPTED FILE-----")
}

fn open_sealed(ciphertext: &[u8], passphrase: &SecretString) -> io::Result<Identity> {
    read_identity(&unseal(ciphertext, passphrase)?)
}

fn unseal(ciphertext: &[u8], passphrase: &SecretString) -> io::Result<Zeroizing<Vec<u8>>> {
    let invalid = || io::Error::other("expected an age passphrase-encrypted management identity");
    let decryptor =
        age::Decryptor::new_buffered(ArmoredReader::new(ciphertext)).map_err(|_| invalid())?;
    if !decryptor.is_scrypt() {
        return Err(invalid());
    }
    let key = age::scrypt::Identity::new(passphrase.clone());
    let mut raw = Zeroizing::new(Vec::new());
    super::decrypt_with(ciphertext, &key, &mut *raw).map_err(|_| {
        io::Error::other("cannot unlock management identity (wrong passphrase or damaged file)")
    })?;
    Ok(raw)
}

fn protect(raw: &[u8], passphrase: SecretString) -> io::Result<Vec<u8>> {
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
        Err(io::Error::other("private key does not match keys/dotm.pub"))
    }
}

fn new_passphrase(cancellation: &Cancellation) -> io::Result<SecretString> {
    let passphrase = prompt("Passphrase: ", cancellation)?;
    let confirmation = prompt("Confirm passphrase: ", cancellation)?;
    if passphrase.expose_secret() != confirmation.expose_secret() {
        return Err(io::Error::other("passphrases do not match"));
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
        .map_err(|_| io::Error::other("passphrase entry requires a controlling terminal"))?;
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
        return Err(io::Error::other("passphrase must be nonempty"));
    }
    Ok(SecretString::from(passphrase.as_str()))
}
