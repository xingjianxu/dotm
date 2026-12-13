//! Validated Arch package payload for the standalone disk installer.
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[path = "prepare_arch.rs"]
mod prepare_arch;

const TARGETS: [&str; 2] = ["snapper", "btrfs-progs"];
const ARCH: &str = "x86_64";
const MANIFEST: &str = "manifest.json";
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_PAYLOAD: u64 = 128 * 1024 * 1024;
const MAX_SIGNATURE: u64 = 64 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    architecture: String,
    requirements: Vec<PackageId>,
    packages: Vec<Package>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PackageId {
    name: String,
    version: String,
    dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    provides: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: String,
    architecture: String,
    filename: String,
    size: u64,
    sha256: String,
    signature_size: u64,
    signature_sha256: String,
    dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    provides: Vec<String>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn ident(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@._+-".contains(&byte))
}

fn version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-:~".contains(&byte))
}

fn dependency(value: &str) -> Option<(&str, &str, &str)> {
    let index = value.find(['<', '>', '=']).unwrap_or(value.len());
    let (name, remainder) = value.split_at(index);
    if !ident(name) {
        return None;
    }
    if remainder.is_empty() {
        return Some((name, "", ""));
    }
    ["<=", ">=", "<", ">", "="]
        .into_iter()
        .find_map(|operator| {
            let requested = remainder.strip_prefix(operator)?;
            version(requested).then_some((name, operator, requested))
        })
}

fn validate_id(name: &str, release: &str, dependencies: &[String]) -> io::Result<()> {
    if !ident(name)
        || !version(release)
        || dependencies.iter().any(|value| dependency(value).is_none())
    {
        return Err(invalid(format!(
            "invalid Arch package metadata for {name:?}"
        )));
    }
    Ok(())
}

fn validate_file_name(name: &str, arch: &str, filename: &str) -> io::Result<()> {
    let safe = filename.len() <= 240
        && filename.starts_with(&format!("{name}-"))
        && filename.ends_with(&format!("-{arch}.pkg.tar.zst"))
        && !filename.contains("..")
        && filename
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@._+-:~".contains(&byte));
    if !safe || !matches!(arch, ARCH | "any") {
        return Err(invalid(format!(
            "invalid Arch archive filename {filename:?}"
        )));
    }
    Ok(())
}

fn validate_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_manifest(manifest: &Manifest) -> io::Result<()> {
    if manifest.version != 1 || manifest.architecture != ARCH {
        return Err(invalid("expected version 1 x86_64 Arch package manifest"));
    }
    let mut names = BTreeSet::new();
    let mut provided_names = BTreeSet::new();
    let mut dependencies = BTreeSet::new();
    let mut filenames = BTreeSet::new();
    let mut total_size = 0;
    let package_metadata = manifest
        .requirements
        .iter()
        .map(|item| (&item.dependencies, &item.provides))
        .chain(
            manifest
                .packages
                .iter()
                .map(|item| (&item.dependencies, &item.provides)),
        );
    for (depends, provides) in package_metadata {
        for value in depends {
            let (name, _, _) = dependency(value)
                .ok_or_else(|| invalid(format!("invalid Arch dependency {value:?}")))?;
            dependencies.insert(name);
        }
        for value in provides {
            let (name, _, _) = dependency(value)
                .filter(|(_, operator, _)| matches!(*operator, "" | "="))
                .ok_or_else(|| invalid(format!("invalid Arch provider {value:?}")))?;
            provided_names.insert(name);
        }
    }
    for requirement in &manifest.requirements {
        validate_id(
            &requirement.name,
            &requirement.version,
            &requirement.dependencies,
        )?;
        if !names.insert(requirement.name.as_str()) {
            return Err(invalid(format!(
                "duplicate Arch package {}",
                requirement.name
            )));
        }
    }
    for package in &manifest.packages {
        validate_id(&package.name, &package.version, &package.dependencies)?;
        validate_file_name(&package.name, &package.architecture, &package.filename)?;
        if !names.insert(package.name.as_str()) || !filenames.insert(&package.filename) {
            return Err(invalid(format!("duplicate Arch package {}", package.name)));
        }
        if package.size == 0
            || package.size > MAX_PAYLOAD
            || package.signature_size == 0
            || package.signature_size > MAX_SIGNATURE
            || !validate_hash(&package.sha256)
            || !validate_hash(&package.signature_sha256)
        {
            return Err(invalid(format!(
                "invalid size or digest for {}",
                package.filename
            )));
        }
        total_size += package.size + package.signature_size;
        if total_size > MAX_PAYLOAD {
            return Err(invalid("Arch package payload exceeds 128 MiB"));
        }
    }
    for name in TARGETS {
        if !names.contains(name) {
            return Err(invalid(format!("Arch package manifest is missing {name}")));
        }
    }
    for name in dependencies {
        if !names.contains(name) && !provided_names.contains(name) {
            return Err(invalid(format!(
                "Arch package manifest is missing dependency {name}"
            )));
        }
    }
    Ok(())
}

fn read_file(path: &Path, max_len: u64) -> io::Result<Vec<u8>> {
    let read = || -> io::Result<Vec<u8>> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.len() > max_len {
            return Err(invalid("expected a regular file within the size limit"));
        }
        let mut data = Vec::new();
        File::open(path)?.take(max_len + 1).read_to_end(&mut data)?;
        if data.len() as u64 > max_len {
            return Err(invalid("file exceeds the size limit"));
        }
        Ok(data)
    };
    read().map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn file_sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn bash_array<'a>(script: &mut String, name: &str, entries: impl IntoIterator<Item = &'a str>) {
    write!(script, "declare -ar {name}=(").expect("String write");
    // validate_manifest restricts all serialized fields to safe ASCII characters.
    for item in entries {
        write!(script, " '{item}'").expect("String write");
    }
    script.push_str(" )\n");
}

pub(super) fn render(dir: &Path) -> io::Result<String> {
    let manifest_path = dir.join(MANIFEST);
    let manifest: Manifest = serde_json::from_slice(&read_file(&manifest_path, MAX_MANIFEST)?)
        .map_err(|error| invalid(format!("{}: {error}", manifest_path.display())))?;
    validate_manifest(&manifest)?;

    let mut script = String::from("\n");
    bash_array(
        &mut script,
        "SNAP_REQUIRED_NAME",
        manifest.requirements.iter().map(|item| item.name.as_str()),
    );
    bash_array(
        &mut script,
        "SNAP_REQUIRED_VERSION",
        manifest
            .requirements
            .iter()
            .map(|item| item.version.as_str()),
    );
    bash_array(
        &mut script,
        "SNAP_PKG_NAME",
        manifest.packages.iter().map(|item| item.name.as_str()),
    );
    bash_array(
        &mut script,
        "SNAP_PKG_VERSION",
        manifest.packages.iter().map(|item| item.version.as_str()),
    );
    bash_array(
        &mut script,
        "SNAP_PKG_FILENAME",
        manifest.packages.iter().map(|item| item.filename.as_str()),
    );

    let dependencies: BTreeSet<_> = manifest
        .requirements
        .iter()
        .flat_map(|item| &item.dependencies)
        .chain(manifest.packages.iter().flat_map(|item| &item.dependencies))
        .map(String::as_str)
        .collect();
    bash_array(&mut script, "SNAP_DEPENDENCIES", dependencies);

    let mut files = Vec::new();
    for package in &manifest.packages {
        files.push((
            package.filename.clone(),
            package.size,
            package.sha256.as_str(),
        ));
        files.push((
            format!("{}.sig", package.filename),
            package.signature_size,
            package.signature_sha256.as_str(),
        ));
    }
    let sizes: Vec<_> = files.iter().map(|item| item.1.to_string()).collect();
    bash_array(
        &mut script,
        "SNAP_FILES",
        files.iter().map(|item| item.0.as_str()),
    );
    bash_array(
        &mut script,
        "SNAP_FILE_SIZE",
        sizes.iter().map(String::as_str),
    );
    bash_array(
        &mut script,
        "SNAP_FILE_SHA",
        files.iter().map(|item| item.2),
    );

    script.push_str("\nsnap_payload() {\n    case \"$1\" in\n");
    for (index, (filename, size, sha256)) in files.iter().enumerate() {
        let data = read_file(&dir.join(filename), *size)?;
        if data.len() as u64 != *size || file_sha256(&data) != *sha256 {
            return Err(invalid(format!(
                "Arch package payload size or SHA-256 mismatch for {filename}"
            )));
        }
        writeln!(
            script,
            "        {index})\n            base64 -d <<'DOTM_ARCH_PAYLOAD'"
        )
        .expect("String write");
        let encoded = STANDARD.encode(data);
        for offset in (0..encoded.len()).step_by(76) {
            script.push_str(&encoded[offset..encoded.len().min(offset + 76)]);
            script.push('\n');
        }
        script.push_str("DOTM_ARCH_PAYLOAD\n            ;;\n");
    }
    script.push_str("        *) return 1 ;;\n    esac\n}\n");
    script.push_str(include_str!("snapper.sh"));
    Ok(script)
}

pub(super) fn prepare(root: &Path, output: &Path) -> io::Result<()> {
    prepare_arch::prepare(root, output)
}
