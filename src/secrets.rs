use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use age::armor::ArmoredReader;
use age::secrecy::ExposeSecret;
use zeroize::Zeroizing;

mod cancel;
pub mod management;
mod private_file;
pub mod workspace;

pub use private_file::edit_private;

pub const SYSTEM_IDENTITY: &str = "/etc/dotm/age/keys.txt";
const MAX_IDENTITY_BYTES: usize = 16 * 1024 * 1024;

pub struct Identity {
    key: Box<dyn age::Identity + Send + Sync>,
    pub recipient: String,
}

fn invalid_identity() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "expected exactly one native age private key",
    )
}

pub fn read_identity(input: &[u8]) -> io::Result<Identity> {
    let file = age::IdentityFile::from_buffer(input).map_err(|_| invalid_identity())?;
    let mut recipients = Vec::new();
    file.write_recipients_file(&mut recipients)
        .map_err(|_| invalid_identity())?;
    let recipient = workspace::parse_public_key(&recipients).map_err(|_| invalid_identity())?;
    let keys = file.into_identities().map_err(|_| invalid_identity())?;
    let [key]: [Box<dyn age::Identity + Send + Sync>; 1] =
        keys.try_into().map_err(|_| invalid_identity())?;
    Ok(Identity { key, recipient })
}

pub fn load_target_identity() -> io::Result<Identity> {
    load_system_identity(Path::new(SYSTEM_IDENTITY))
}

pub(crate) fn load_system_identity_bytes() -> io::Result<Zeroizing<Vec<u8>>> {
    let path = Path::new(SYSTEM_IDENTITY);
    let parent = crate::target::open_parent(path)?
        .ok_or_else(|| path_error(path, io::Error::from(io::ErrorKind::NotFound)))?;
    let file = private_file::open_identity(
        &crate::target::descriptor_path(&parent)
            .join(path.file_name().expect("fixed identity name")),
    )
    .map_err(|error| {
        path_error(
            path,
            io::Error::new(error.kind(), "cannot read target identity"),
        )
    })?;

    check_system_identity(&file).map_err(|error| path_error(path, error))?;
    read_identity_bytes(file).map_err(|error| path_error(path, error))
}

pub(crate) fn read_identity_file_bytes(path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    let file = private_file::open_identity(path).map_err(|error| path_error(path, error))?;
    read_identity_bytes(file).map_err(|error| path_error(path, error))
}

fn load_system_identity(path: &Path) -> io::Result<Identity> {
    let bytes = if path == Path::new(SYSTEM_IDENTITY) {
        load_system_identity_bytes()?
    } else {
        let parent = crate::target::open_parent(path)?
            .ok_or_else(|| path_error(path, io::Error::from(io::ErrorKind::NotFound)))?;
        let file = private_file::open_identity(
            &crate::target::descriptor_path(&parent)
                .join(path.file_name().expect("fixed identity name")),
        )
        .map_err(|error| {
            path_error(
                path,
                io::Error::new(error.kind(), "cannot read target identity"),
            )
        })?;
        check_system_identity(&file).map_err(|error| path_error(path, error))?;
        read_identity_bytes(file).map_err(|error| path_error(path, error))?
    };
    read_identity(&bytes).map_err(|error| path_error(path, error))
}

fn check_system_identity(file: &File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let metadata = file.metadata()?;
    if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o7777 != 0o600 {
        return Err(io::Error::other("expected root:root and mode 0600"));
    }
    Ok(())
}

fn generate_identity() -> Zeroizing<String> {
    let key = age::pq::Identity::generate().to_string();
    Zeroizing::new(format!("{}\n", key.expose_secret()))
}

pub fn decrypt(input: impl Read, identity: &Identity, output: impl Write) -> io::Result<()> {
    decrypt_with(input, identity.key.as_ref(), output)
}

fn decrypt_with(
    input: impl Read,
    identity: &dyn age::Identity,
    mut output: impl Write,
) -> io::Result<()> {
    let decryptor =
        age::Decryptor::new_buffered(ArmoredReader::new(input)).map_err(io::Error::other)?;
    let mut plaintext = decryptor
        .decrypt(std::iter::once(identity))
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

pub fn decrypt_to_file(input: File, identity: &Identity, output: &Path) -> io::Result<()> {
    private_file::create(output, false, |file, cancellation| {
        decrypt(cancellation.reader(input)?, identity, file)
    })
    .map_err(|error| path_error(output, error))
}

pub fn create_private_file(
    output: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    private_file::create(output, false, |file, _| write(file))
        .map_err(|error| path_error(output, error))
}

fn read_identity_bytes(file: File) -> io::Result<Zeroizing<Vec<u8>>> {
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
