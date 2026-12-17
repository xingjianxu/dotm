use std::cell::OnceCell;
use std::fmt;
use std::io;
#[cfg(test)]
use std::path::Path;

use toml_writer::{TomlStringBuilder, WriteTomlValue};
use zeroize::Zeroizing;

use crate::build::SecretFormat;
use crate::bundle::{BlobFragment, VerifiedBundle};
use crate::secrets::{self, Identity};

pub struct SensitiveFile {
    bytes: Zeroizing<Vec<u8>>,
    pub(crate) backup_recipient: String,
}

impl SensitiveFile {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for SensitiveFile {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("SensitiveFile { contents redacted }")
    }
}

#[derive(Default)]
pub(crate) struct TargetKey {
    identity: OnceCell<io::Result<Identity>>,
    #[cfg(test)]
    test_path: Option<std::path::PathBuf>,
}

impl TargetKey {
    #[cfg(test)]
    pub(crate) fn from_path(path: &Path) -> Self {
        Self {
            identity: OnceCell::new(),
            test_path: Some(path.to_owned()),
        }
    }

    pub(super) fn get(&self, recipient: &str) -> io::Result<&Identity> {
        let identity = self
            .identity
            .get_or_init(|| {
                #[cfg(test)]
                if let Some(path) = &self.test_path {
                    return secrets::management::read_explicit(path);
                }
                secrets::load_target_identity()
            })
            .as_ref()
            .map_err(target_key_error)?;
        if identity.recipient != recipient {
            return Err(io::Error::other(
                "target private key does not match the bundle public key",
            ));
        }
        Ok(identity)
    }
}

fn target_key_error(error: &io::Error) -> io::Error {
    let kind = error.kind();
    let message = if kind == io::ErrorKind::PermissionDenied {
        let path = secrets::SYSTEM_IDENTITY;
        format!(
            "permission denied reading the target age private key at {path}. \
             If the target is running without root privileges, re-run the command with --sudo"
        )
    } else {
        error.to_string()
    };
    io::Error::new(kind, message)
}

pub(super) fn materialize(
    bundle: &VerifiedBundle,
    fragments: &[BlobFragment],
    key: &TargetKey,
) -> Result<SensitiveFile, (String, bool)> {
    let mut bytes = Zeroizing::new(Vec::new());
    let recipient = bundle.manifest.age_recipient.as_ref().ok_or_else(|| {
        (
            "sensitive content requires a workspace age public key".to_owned(),
            false,
        )
    })?;
    let identity = key.get(recipient).map_err(|error| {
        let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
        let message = if permission_denied {
            format!("cannot decrypt age items. {error}")
        } else {
            format!(
                "cannot decrypt age items using {}: {error}",
                secrets::SYSTEM_IDENTITY
            )
        };
        (message, permission_denied)
    })?;
    for fragment in fragments {
        match fragment {
            BlobFragment::Literal { blob } => bytes.extend_from_slice(&bundle.blobs[blob]),
            BlobFragment::Secret { blob, item, format } => {
                let decrypt_error = || {
                    (
                        format!(
                            "cannot decrypt age item {:?} using the target private key",
                            item.name
                        ),
                        false,
                    )
                };
                match format {
                    SecretFormat::Raw => {
                        if secrets::decrypt(bundle.blobs[blob].as_slice(), identity, &mut *bytes)
                            .is_err()
                        {
                            return Err(decrypt_error());
                        }
                    }
                    SecretFormat::JsonString
                    | SecretFormat::TomlString
                    | SecretFormat::UrlUserinfo
                    | SecretFormat::NmPsk
                    | SecretFormat::PppWord => {
                        let mut plaintext = Zeroizing::new(Vec::new());
                        if secrets::decrypt(
                            bundle.blobs[blob].as_slice(),
                            identity,
                            &mut *plaintext,
                        )
                        .is_err()
                        {
                            return Err(decrypt_error());
                        }
                        let format_name = match format {
                            SecretFormat::JsonString => "json_string",
                            SecretFormat::TomlString => "toml_string",
                            SecretFormat::UrlUserinfo => "url_userinfo",
                            SecretFormat::NmPsk => "nm_psk",
                            SecretFormat::PppWord => "ppp_word",
                            SecretFormat::Raw => unreachable!(),
                        };
                        let text = std::str::from_utf8(&plaintext).map_err(|_| {
                            (
                                format!(
                                    "age item {:?} is not valid UTF-8 for {format_name} format",
                                    item.name
                                ),
                                false,
                            )
                        })?;
                        let text = text.trim_end_matches(['\r', '\n']);
                        let encode_error = || {
                            (
                                format!("cannot encode age item {:?} as {format_name}", item.name),
                                false,
                            )
                        };
                        match format {
                            SecretFormat::JsonString => {
                                let encoded = Zeroizing::new(
                                    serde_json::to_string(text).map_err(|_| encode_error())?,
                                );
                                bytes.extend_from_slice(encoded.as_bytes());
                            }
                            SecretFormat::TomlString => {
                                let mut encoded = Zeroizing::new(String::new());
                                TomlStringBuilder::new(text)
                                    .as_basic()
                                    .write_toml_value(&mut *encoded)
                                    .map_err(|_| encode_error())?;
                                bytes.extend_from_slice(encoded.as_bytes());
                            }
                            SecretFormat::UrlUserinfo => {
                                if text.is_empty() || text.chars().any(char::is_control) {
                                    return Err(encode_error());
                                }
                                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                                for byte in text.bytes() {
                                    if byte.is_ascii_alphanumeric()
                                        || matches!(byte, b'-' | b'.' | b'_' | b'~')
                                    {
                                        bytes.push(byte);
                                    } else {
                                        bytes.extend_from_slice(&[
                                            b'%',
                                            HEX[usize::from(byte >> 4)],
                                            HEX[usize::from(byte & 0x0f)],
                                        ]);
                                    }
                                }
                            }
                            SecretFormat::NmPsk => {
                                let valid = match text.len() {
                                    8..=63 => {
                                        text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
                                    }
                                    64 => text.bytes().all(|byte| byte.is_ascii_hexdigit()),
                                    _ => false,
                                };
                                if !valid {
                                    return Err(encode_error());
                                }
                                // GKeyFile preserves leading and trailing space via \s.
                                for byte in text.bytes() {
                                    match byte {
                                        b' ' => bytes.extend_from_slice(br"\s"),
                                        b'\\' => bytes.extend_from_slice(br"\\"),
                                        _ => bytes.push(byte),
                                    }
                                }
                            }
                            SecretFormat::PppWord => {
                                // pppd's username and password buffers include the terminating NUL.
                                if !(1..=255).contains(&text.len())
                                    || text.chars().any(char::is_control)
                                {
                                    return Err(encode_error());
                                }
                                bytes.push(b'"');
                                for byte in text.bytes() {
                                    if matches!(byte, b'"' | b'\\') {
                                        bytes.push(b'\\');
                                    }
                                    bytes.push(byte);
                                }
                                bytes.push(b'"');
                            }
                            SecretFormat::Raw => unreachable!(),
                        }
                    }
                }
            }
        }
    }
    Ok(SensitiveFile {
        bytes,
        backup_recipient: recipient.clone(),
    })
}

pub(crate) fn matches_bytes(mut input: impl io::Read, mut expected: &[u8]) -> io::Result<bool> {
    let mut buffer = Zeroizing::new([0; 8192]);
    loop {
        let count = match input.read(buffer.as_mut()) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(expected.is_empty());
        }
        match expected.strip_prefix(&buffer[..count]) {
            Some(remaining) => expected = remaining,
            None => return Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_key_error_suggests_sudo_for_permission_denied() {
        let error = target_key_error(&io::Error::new(
            io::ErrorKind::PermissionDenied,
            "cannot read target identity",
        ));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let message = error.to_string();
        assert!(message.contains("permission denied"));
        assert!(message.contains(secrets::SYSTEM_IDENTITY));
        assert!(message.contains("--sudo"));
    }

    #[test]
    fn target_key_error_preserves_non_permission_errors() {
        for (kind, reason) in [
            (io::ErrorKind::NotFound, "missing key"),
            (io::ErrorKind::InvalidData, "invalid key"),
            (
                io::ErrorKind::Other,
                "target private key does not match the bundle public key",
            ),
        ] {
            let error = target_key_error(&io::Error::new(kind, reason));
            assert_eq!(error.kind(), kind);
            assert_eq!(error.to_string(), reason);
        }
    }
}
