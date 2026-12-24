use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Seek};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use age::armor::ArmoredReader;
use nix::errno::Errno;
use nix::fcntl::{OFlag, RenameFlags, open, openat, renameat2};
use nix::sys::stat::{Mode, mkdirat};
use nix::unistd::{Gid, fchown, geteuid};
use serde::{Deserialize, Serialize};

use crate::build::{BuildError, BuildErrorKind, Evaluation, FileData, FileFragment, Inputs};
use crate::bundle::sha256;
use crate::config::{SYSTEM_WORKSPACE, WORKSPACE_CURRENT, system_workspace_group};
use crate::secrets::path_error;

pub(super) mod transaction;
pub(crate) use transaction::recover;
pub use transaction::recovery_pending;
mod write;
pub use write::{
    CiphertextUpdate, SecretWrite, commit_ciphertext_updates, encrypt_into, list, lock,
    prepare_ciphertext_updates, valid_ciphertext_operand, write_secret, write_secret_then,
};
pub(super) use write::{cancellable_lock, rotate_items, validate_rotation_items};

pub const PUBLIC_KEY: &str = "keys/dotm.pub";

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecretItem {
    pub name: String,
}

impl SecretItem {
    pub fn valid(&self) -> bool {
        valid_ciphertext_path(&self.name)
    }

    pub(crate) fn valid_legacy_name(&self) -> bool {
        valid_legacy_name(&self.name)
    }

    pub fn relative_path(&self) -> String {
        self.name.clone()
    }
}

fn reserved_component(component: &OsStr) -> bool {
    let name = component.as_encoded_bytes();
    matches!(name, b".git" | b".dotm-secrets-transaction")
        || name.starts_with(b".dotm-secrets-stage-")
        || name.starts_with(b".dotm-pull-")
}

fn valid_workspace_path(path: &str) -> bool {
    !path.contains(['\0', '\r', '\n'])
        && !Path::new(path).starts_with(WORKSPACE_CURRENT)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !reserved_component(OsStr::new(part)))
}

fn valid_ciphertext_path(path: &str) -> bool {
    path.ends_with(".age") && valid_workspace_path(path)
}

fn valid_legacy_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\0'])
}

const NOFOLLOW: OFlag = OFlag::O_NOFOLLOW.union(OFlag::O_CLOEXEC);
const DIRECTORY: OFlag = NOFOLLOW.union(OFlag::O_DIRECTORY);

pub(super) fn directory(path: &Path) -> io::Result<File> {
    Ok(open(path, DIRECTORY, Mode::empty())?.into())
}

fn fd_path(file: &File) -> PathBuf {
    PathBuf::from("/proc/self/fd").join(file.as_raw_fd().to_string())
}

#[derive(Clone, Copy)]
enum PublicationPermissions {
    Default,
    Installed(Gid),
}

impl PublicationPermissions {
    fn for_workspace(root: &File) -> io::Result<Self> {
        if geteuid().is_root() && fs::read_link(fd_path(root))? == Path::new(SYSTEM_WORKSPACE) {
            let metadata = root.metadata()?;
            if metadata.uid() == 0 && metadata.mode() & 0o002 == 0 {
                match system_workspace_group() {
                    Ok(gid) if gid.as_raw() == metadata.gid() => return Ok(Self::Installed(gid)),
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(Self::Default)
    }

    fn set_group_access(self, file: &File, mode: u32) -> io::Result<()> {
        if let Self::Installed(gid) = self {
            fchown(file, None, Some(gid))?;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    fn create_directory(self, parent: &File, name: &OsStr) -> io::Result<()> {
        let result = match self {
            Self::Default => mkdirat(parent, name, Mode::from_bits_truncate(0o777)),
            Self::Installed(_) => {
                let staging = tempfile::Builder::new()
                    .prefix(".dotm-secrets-stage-")
                    .tempdir_in(fd_path(parent))?;
                let directory = directory(staging.path())?;
                self.set_group_access(&directory, 0o770)?;
                directory.sync_all()?;
                renameat2(
                    parent,
                    staging
                        .path()
                        .file_name()
                        .expect("temporary directory name"),
                    parent,
                    name,
                    RenameFlags::RENAME_NOREPLACE,
                )
            }
        };
        match result {
            Ok(()) => parent.sync_all(),
            Err(Errno::EEXIST) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn open_directory(
    root: &File,
    path: &Path,
    create: Option<PublicationPermissions>,
) -> io::Result<Option<File>> {
    let mut directory = root.try_clone()?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other("工作区目录路径无效"));
        };
        let child = match openat(&directory, name, DIRECTORY, Mode::empty()) {
            Ok(child) => child,
            Err(Errno::ENOENT) if let Some(permissions) = create => {
                permissions.create_directory(&directory, name)?;
                openat(&directory, name, DIRECTORY, Mode::empty())?
            }
            Err(Errno::ENOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        directory = child.into();
    }
    Ok(Some(directory))
}

fn open_regular(parent: &File, name: &OsStr) -> io::Result<Option<File>> {
    match openat(parent, name, NOFOLLOW | OFlag::O_PATH, Mode::empty()) {
        Ok(fd) => {
            let file = File::from(fd);
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("需要工作区常规文件"));
            }
            Ok(Some(file))
        }
        Err(Errno::ENOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_optional_file(workspace: &File, path: &str) -> io::Result<Option<File>> {
    if !valid_workspace_path(path) {
        return Err(io::Error::other("工作区路径无效"));
    }
    let path = Path::new(path);
    let Some(parent) = open_directory(workspace, path.parent().expect("relative file"), None)?
    else {
        return Ok(None);
    };
    open_regular(&parent, path.file_name().expect("relative file"))
}

pub(crate) fn is_regular_input(workspace: &Path, path: &str) -> bool {
    File::open(workspace)
        .and_then(|root| read_optional_file(&root, path))
        .is_ok_and(|file| file.is_some())
}

pub(super) fn read_optional(workspace: &Path, path: &str) -> io::Result<Option<Vec<u8>>> {
    let read = || {
        let root = File::open(workspace)?;
        read_optional_file(&root, path)?
            .map(|file| fs::read(fd_path(&file)))
            .transpose()
    };
    read().map_err(|error| path_error(Path::new(path), error))
}

pub(super) fn ciphertext_paths(
    workspace: &Path,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<BTreeSet<PathBuf>> {
    let root = File::open(workspace)?;
    let mut dirs = vec![PathBuf::new()];
    let mut paths = BTreeSet::new();
    while let Some(path) = dirs.pop() {
        check()?;
        let Some(dir) =
            open_directory(&root, &path, None).map_err(|error| path_error(&path, error))?
        else {
            continue;
        };
        for entry in fs::read_dir(fd_path(&dir))? {
            check()?;
            let entry = entry?;
            let name = entry.file_name();
            if reserved_component(&name) || path.as_os_str().is_empty() && name == WORKSPACE_CURRENT
            {
                continue;
            }
            let file_type = entry.file_type()?;
            let child = path.join(&name);
            if file_type.is_dir() {
                dirs.push(child);
            } else if file_type.is_file() && name.as_encoded_bytes().ends_with(b".age") {
                paths.insert(child);
            }
        }
    }
    Ok(paths)
}

fn record_read(workspace: &Path, path: &str, inputs: &mut Inputs) -> io::Result<Option<Vec<u8>>> {
    let bytes = read_optional(workspace, path)?;
    if let Some(bytes) = &bytes {
        let digest = sha256(bytes);
        if inputs
            .read_files
            .get(path)
            .is_some_and(|previous| *previous != digest)
            || inputs.missing_paths.iter().any(|previous| previous == path)
        {
            return Err(io::Error::other(format!(
                "{path:?} changed during evaluation; retry"
            )));
        }
        inputs.read_files.insert(path.to_owned(), digest);
    } else if inputs.read_files.contains_key(path) {
        return Err(io::Error::other(format!(
            "{path:?} changed during evaluation; retry"
        )));
    } else {
        inputs.missing_paths.push(path.to_owned());
    }
    Ok(bytes)
}

pub(crate) struct ResolvedSecrets {
    pub recipient: Option<String>,
    pub items: BTreeMap<SecretItem, Vec<u8>>,
}

pub(crate) fn resolve(
    workspace: &Path,
    evaluation: &mut Evaluation,
) -> Result<ResolvedSecrets, BuildError> {
    let resolve = |inputs: &mut Inputs| -> io::Result<ResolvedSecrets> {
        let public = record_read(workspace, PUBLIC_KEY, inputs)?;
        let recipient = public
            .as_deref()
            .map(parse_workspace_public_key)
            .transpose()?;
        let mut items = BTreeMap::new();
        for declaration in &evaluation.declarations {
            let Some(FileData::Sensitive { fragments }) =
                declaration.content.as_ref().map(|content| &content.data)
            else {
                continue;
            };
            for fragment in fragments {
                let FileFragment::Secret { item, source, .. } = fragment else {
                    continue;
                };
                if items.contains_key(item) {
                    continue;
                }
                let path = item.relative_path();
                let bytes = (|| {
                    if !item.valid() {
                        return Err(io::Error::other("invalid workspace secret path"));
                    }
                    let recipient = recipient
                        .as_deref()
                        .ok_or_else(|| io::Error::other("missing keys/dotm.pub"))?;
                    let bytes = record_read(workspace, &path, inputs)?
                        .ok_or_else(|| io::Error::other("referenced ciphertext is missing"))?;
                    verify_ciphertext(&bytes, recipient)?;
                    Ok(bytes)
                })()
                .map_err(|error| {
                    io::Error::other(format!(
                        "secret {path:?} ({}:{}): {error}",
                        source.path, source.line
                    ))
                })?;
                items.insert(item.clone(), bytes);
            }
        }
        Ok(ResolvedSecrets { recipient, items })
    };
    resolve(&mut evaluation.inputs).map_err(|error| {
        BuildError::with_diagnostic(
            BuildErrorKind::SecretAuthorization,
            evaluation.host.clone(),
            error.to_string(),
            std::mem::take(&mut evaluation.logs),
        )
    })
}

/// Inspect workspace entries without opening ciphertext files or repairing transactions.
/// Take the read-only workspace lock when using this together with the public key.
pub fn ciphertexts_present(workspace: &Path) -> io::Result<bool> {
    ciphertext_paths(workspace, || Ok(())).map(|paths| !paths.is_empty())
}

pub fn optional_public(workspace: &Path) -> io::Result<Option<String>> {
    read_optional(workspace, PUBLIC_KEY)?
        .as_deref()
        .map(parse_workspace_public_key)
        .transpose()
}

fn parse_workspace_public_key(bytes: &[u8]) -> io::Result<String> {
    parse_public_key(bytes).map_err(|error| {
        path_error(
            Path::new(PUBLIC_KEY),
            io::Error::new(io::ErrorKind::InvalidData, error),
        )
    })
}

pub fn public_key(workspace: &Path) -> io::Result<String> {
    optional_public(workspace)?.ok_or_else(|| {
        io::Error::other(
            "missing keys/dotm.pub; run dotm secret key init or dotm secret key import",
        )
    })
}

enum NativeRecipient {
    #[allow(deprecated)]
    Classic(age::x25519::Recipient),
    PostQuantum(age::pq::Recipient),
}

impl NativeRecipient {
    fn as_age(&self) -> &dyn age::Recipient {
        match self {
            Self::Classic(recipient) => recipient,
            Self::PostQuantum(recipient) => recipient,
        }
    }

    fn stanza_tag(&self) -> &'static str {
        match self {
            Self::Classic(_) => "X25519",
            Self::PostQuantum(_) => "mlkem768x25519",
        }
    }
}

impl std::fmt::Display for NativeRecipient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Classic(recipient) => recipient.fmt(formatter),
            Self::PostQuantum(recipient) => recipient.fmt(formatter),
        }
    }
}

fn parse_recipient(value: &str) -> io::Result<NativeRecipient> {
    if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::Classic(recipient))
    } else if let Ok(recipient) = value.parse() {
        Ok(NativeRecipient::PostQuantum(recipient))
    } else {
        Err(io::Error::other("需要一个原生 age 公钥"))
    }
}

pub(super) fn parse_public_key(bytes: &[u8]) -> io::Result<String> {
    let invalid = || io::Error::other("需要恰好一个原生 age 公钥");
    let mut lines = std::str::from_utf8(bytes)
        .map_err(|_| invalid())?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let value = lines.next().ok_or_else(invalid)?;
    if lines.next().is_some() {
        return Err(invalid());
    }
    Ok(parse_recipient(value)?.to_string())
}

fn canonical_recipient(value: &str) -> io::Result<NativeRecipient> {
    let recipient = parse_recipient(value)?;
    if recipient.to_string() != value {
        return Err(io::Error::other("需要规范格式的 age 公钥"));
    }
    Ok(recipient)
}

pub(crate) fn validate_recipient(value: &str) -> io::Result<()> {
    canonical_recipient(value).map(|_| ())
}

pub(crate) fn verify_ciphertext(bytes: &[u8], recipient: &str) -> io::Result<()> {
    check_ciphertext_header(Cursor::new(bytes), Some(recipient))
}

/// Check age header syntax and the configured native recipient type.
/// This uses the public format only and does not authenticate the ciphertext.
pub fn check_ciphertext_header(
    mut input: impl BufRead + Seek,
    recipient: Option<&str>,
) -> io::Result<()> {
    let expected = recipient
        .map(canonical_recipient)
        .transpose()?
        .map(|recipient| recipient.stanza_tag());
    let invalid = || io::Error::other("age 密文无效");
    age::Decryptor::new_buffered(ArmoredReader::new(&mut input)).map_err(|_| invalid())?;
    let Some(expected) = expected else {
        return Ok(());
    };
    input.rewind()?;
    let mut lines = BufReader::new(ArmoredReader::new(input)).lines();
    if lines.next().transpose()?.as_deref() != Some("age-encryption.org/v1") {
        return Err(invalid());
    }
    // The age header parser verifies stanza syntax. Count the actual recipient
    // stanzas here, permitting age's deliberately meaningless grease stanzas.
    let mut count = 0;
    for line in lines {
        let line = line?;
        if line.starts_with("--- ") {
            if count == 1 {
                return Ok(());
            }
            break;
        }
        if let Some(tag) = line
            .strip_prefix("-> ")
            .and_then(|fields| fields.split(' ').next())
        {
            if tag == expected {
                count += 1;
            } else if !tag.ends_with("-grease") {
                break;
            }
        }
    }
    Err(io::Error::other(
        "ciphertext requires exactly one matching type of native age recipient",
    ))
}

pub fn encryptor(recipient: &str) -> io::Result<age::Encryptor> {
    let parsed = canonical_recipient(recipient)?;
    age::Encryptor::with_recipients(std::iter::once(parsed.as_age())).map_err(io::Error::other)
}
