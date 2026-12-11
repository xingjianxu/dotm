use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use nix::unistd::User;
use toml_writer::{TomlStringBuilder, WriteTomlValue};
use zeroize::Zeroizing;

use crate::build::SecretFormat;
use crate::bundle::{BlobFragment, VerifiedBundle};
use crate::config::MachineSettings;
use crate::secrets::{self, Identity};

use super::{descriptor_path, open_parent, open_regular};

pub struct SensitiveFile {
    bytes: Zeroizing<Vec<u8>>,
    pub(crate) backup_recipients: Vec<String>,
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
struct Keys {
    identities: Vec<Identity>,
    permission_denied: bool,
}

impl Keys {
    fn load(&mut self, path: &Path) {
        let keys = (|| {
            let parent = open_parent(path)?.ok_or(io::ErrorKind::NotFound)?;
            let file = open_regular(
                &descriptor_path(&parent).join(path.file_name().expect("identity file name")),
            )?;
            secrets::read_identities(io::BufReader::new(file))
        })();
        match keys {
            Ok(keys) => self.identities.extend(keys),
            Err(error) => self.permission_denied |= error.kind() == io::ErrorKind::PermissionDenied,
        }
    }
}

pub(super) fn materialize(
    bundle: &VerifiedBundle,
    fragments: &[BlobFragment],
    machine: &MachineSettings,
) -> Result<SensitiveFile, (String, bool)> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut keys = BTreeMap::new();
    let mut shared_recipients = None::<Vec<String>>;
    for fragment in fragments {
        match fragment {
            BlobFragment::Literal { blob } => bytes.extend_from_slice(&bundle.blobs[blob]),
            BlobFragment::Secret {
                blob,
                item,
                recipients,
                format,
            } => {
                let identities = keys.entry(item.user.as_deref()).or_insert_with(|| {
                    let mut keys = Keys::default();
                    if let Some(user) = item.user.as_deref() {
                        if let Some(path) = machine.user_age_identities.get(user) {
                            keys.load(path);
                        } else if let Ok(Some(account)) = User::from_name(user)
                            && account.dir.is_absolute()
                        {
                            keys.load(&secrets::target_user_identity_path(&account.dir));
                        }
                    }
                    keys.load(secrets::host_identity_path(machine));
                    keys
                });
                let decrypt_error = || {
                    (
                        format!(
                            "cannot decrypt age item {:?} for {} using target identities",
                            item.name,
                            item.user.as_deref().unwrap_or("the host")
                        ),
                        identities.permission_denied,
                    )
                };
                match format {
                    SecretFormat::Raw => {
                        if secrets::decrypt(
                            bundle.blobs[blob].as_slice(),
                            &identities.identities,
                            &mut *bytes,
                        )
                        .is_err()
                        {
                            return Err(decrypt_error());
                        }
                    }
                    SecretFormat::JsonString | SecretFormat::TomlString => {
                        let mut plaintext = Zeroizing::new(Vec::new());
                        if secrets::decrypt(
                            bundle.blobs[blob].as_slice(),
                            &identities.identities,
                            &mut *plaintext,
                        )
                        .is_err()
                        {
                            return Err(decrypt_error());
                        }
                        let format_name = if *format == SecretFormat::JsonString {
                            "json_string"
                        } else {
                            "toml_string"
                        };
                        let text = std::str::from_utf8(&plaintext).map_err(|_| {
                            (
                                format!(
                                    "age item {:?} for {} is not valid UTF-8 for {format_name} format",
                                    item.name,
                                    item.user.as_deref().unwrap_or("the host")
                                ),
                                false,
                            )
                        })?;
                        let text = text.trim_end_matches(['\r', '\n']);
                        let encode_error = || {
                            (
                                format!(
                                    "cannot encode age item {:?} for {} as {format_name}",
                                    item.name,
                                    item.user.as_deref().unwrap_or("the host")
                                ),
                                false,
                            )
                        };
                        let encoded = if *format == SecretFormat::JsonString {
                            Zeroizing::new(serde_json::to_string(text).map_err(|_| encode_error())?)
                        } else {
                            let mut encoded = Zeroizing::new(String::new());
                            TomlStringBuilder::new(text)
                                .as_basic()
                                .write_toml_value(&mut *encoded)
                                .map_err(|_| encode_error())?;
                            encoded
                        };
                        bytes.extend_from_slice(encoded.as_bytes());
                    }
                }
                match &mut shared_recipients {
                    Some(common) => common.retain(|key| recipients.binary_search(key).is_ok()),
                    None => shared_recipients = Some(recipients.clone()),
                }
            }
        }
    }
    Ok(SensitiveFile {
        bytes,
        backup_recipients: shared_recipients.unwrap_or_default(),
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
