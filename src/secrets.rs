use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use age::armor::ArmoredReader;
use age::secrecy::ExposeSecret;
use nix::unistd::{User, geteuid};
use zeroize::Zeroizing;

mod cancel;
mod private_file;
pub mod workspace;

pub use private_file::edit_private;

pub const SYSTEM_IDENTITY: &str = "/etc/dotm/age/keys.txt";
const IDENTITY_CONFIG_PATH: &str = "dotm/age/keys.txt";
const MAX_IDENTITY_BYTES: usize = 16 * 1024 * 1024;

pub fn target_user_identity_path(home: &Path) -> PathBuf {
    home.join(".config").join(IDENTITY_CONFIG_PATH)
}

pub fn local_user_identity_path() -> io::Result<PathBuf> {
    if let Some(base) = env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(base).join(IDENTITY_CONFIG_PATH));
    }

    let user = User::from_uid(geteuid())?
        .filter(|user| user.dir.is_absolute())
        .ok_or_else(|| io::Error::other("cannot determine the calling account's home directory"))?;
    Ok(target_user_identity_path(&user.dir))
}

pub type Identity = Box<dyn age::Identity + Send + Sync>;

pub fn load_identities(path: &Path) -> io::Result<Vec<Identity>> {
    let file = private_file::open_identity(path)?;
    read_identities(io::BufReader::new(file)).map_err(|error| path_error(path, error))
}

pub fn read_identities(input: impl io::BufRead) -> io::Result<Vec<Identity>> {
    let identities = age::IdentityFile::from_buffer(input)?
        .into_identities()
        .map_err(io::Error::other)?;
    if identities.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "identity file contains no keys",
        ));
    }
    Ok(identities)
}

pub fn local_decryption_identities() -> io::Result<Vec<Identity>> {
    let mut identities = Vec::new();
    let mut errors = Vec::new();
    for path in [
        local_user_identity_path(),
        Ok(PathBuf::from(SYSTEM_IDENTITY)),
    ] {
        match path.and_then(|path| load_identities(&path)) {
            Ok(keys) => identities.extend(keys),
            Err(error) => errors.push(error.to_string()),
        }
    }
    if identities.is_empty() {
        return Err(io::Error::other(format!(
            "no usable local age identities ({})",
            errors.join(", ")
        )));
    }
    Ok(identities)
}

pub fn init(path: &Path) -> io::Result<String> {
    // Existing dotm recipient declarations use the classic age key format.
    #[allow(deprecated)]
    let identity = age::x25519::Identity::generate();
    let encoded = identity.to_string();
    let public = identity.to_public().to_string();
    private_file::create(path, true, |file, _| {
        writeln!(file, "{}", encoded.expose_secret())
    })
    .map_err(|error| path_error(path, error))?;
    Ok(public)
}

pub fn edit(path: &Path) -> io::Result<()> {
    private_file::edit(path, read_identity_bytes, |bytes| {
        read_identities(bytes).map(|_| ())
    })
    .map_err(|error| path_error(path, error))
}

pub fn write_recipients(path: &Path, output: impl Write) -> io::Result<()> {
    let file = private_file::open_identity(path)?;
    age::IdentityFile::from_buffer(io::BufReader::new(file))
        .and_then(|file| file.write_recipients_file(output).map_err(io::Error::other))
        .map_err(|error| path_error(path, error))
}

pub fn decrypt(
    input: impl Read,
    identities: &[Identity],
    mut output: impl Write,
) -> io::Result<()> {
    let decryptor =
        age::Decryptor::new_buffered(ArmoredReader::new(input)).map_err(io::Error::other)?;
    let mut plaintext = decryptor
        .decrypt(
            identities
                .iter()
                .map(|key| key.as_ref() as &dyn age::Identity),
        )
        .map_err(io::Error::other)?;
    let mut buffer = Zeroizing::new([0; 8192]);
    loop {
        let count = plaintext.read(buffer.as_mut())?;
        if count == 0 {
            return output.flush();
        }
        output.write_all(&buffer[..count])?;
    }
}

pub fn decrypt_to_file(input: File, identities: &[Identity], output: &Path) -> io::Result<()> {
    private_file::create(output, false, |file, cancellation| {
        decrypt(cancellation.reader(input)?, identities, file)
    })
    .map_err(|error| path_error(output, error))
}

fn read_identity_bytes(file: &File) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_IDENTITY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_IDENTITY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "identity file exceeds 16 MiB",
        ));
    }
    Ok(bytes)
}

pub fn path_error(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{path:?}: {error}"))
}
