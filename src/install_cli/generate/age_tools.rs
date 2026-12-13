use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::download;

const PACKAGE: &str = "age-1.3.2-1-x86_64.pkg.tar.zst";
const PACKAGE_URL: &str =
    "https://archive.archlinux.org/packages/a/age/age-1.3.2-1-x86_64.pkg.tar.zst";
const PACKAGE_SHA256: &str = "c82edb230b872f8bd2d30f240722806038ae3613ccac43fa99df5e7e8a2d4196";
const TOOLS: [(&str, &str, &str); 2] = [
    (
        "usr/bin/age",
        "age",
        "5b019ea75c470967c39a3cacb4035e8ae2bdfe94c7f3ff9ff3655459122c06c1",
    ),
    (
        "usr/bin/age-keygen",
        "age-keygen",
        "7b6797e921512f02d77d8162e1a9b618550aa0e34900eccd3b3a6643381b30bf",
    ),
];

/// Use the two amd64 tools from the fixed, Arch-signature-verified package.
pub(super) fn stage(description: &Path) -> io::Result<()> {
    let scratch = TempDir::new()?;
    let package = if let Some(path) = std::env::var_os("DOTM_INSTALL_AGE_PACKAGE") {
        PathBuf::from(path)
    } else {
        let cached = Path::new("/var/cache/pacman/pkg").join(PACKAGE);
        if cached.is_file() {
            cached
        } else {
            let downloaded = scratch.path().join(PACKAGE);
            download(PACKAGE_URL, &downloaded)?;
            downloaded
        }
    };
    // Check the exact, bounded snapshot passed to tar.
    let mut bytes = Vec::new();
    File::open(&package)?
        .take(32 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    if format!("{:x}", Sha256::digest(&bytes)) != PACKAGE_SHA256 {
        return Err(io::Error::other("fixed Arch age package SHA-256 differs"));
    }
    let mut archive = tar::Archive::new(zstd::Decoder::new(bytes.as_slice())?);
    let mut found = BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        let Some((_, name, digest)) = TOOLS
            .iter()
            .find(|(source, _, _)| path == Path::new(source))
        else {
            continue;
        };
        if !entry.header().entry_type().is_file()
            || entry.size() > 16 * 1024 * 1024
            || !found.insert(name)
        {
            return Err(io::Error::other(
                "unexpected entry for fixed Arch age executable",
            ));
        }
        let mut executable = Vec::new();
        entry.read_to_end(&mut executable)?;
        if format!("{:x}", Sha256::digest(&executable)) != *digest {
            return Err(io::Error::other(format!(
                "fixed Arch {name} executable SHA-256 differs"
            )));
        }
        fs::write(description.join(name), executable)?;
    }
    if found.len() != TOOLS.len() {
        return Err(io::Error::other(
            "fixed Arch age package is missing required executables",
        ));
    }
    Ok(())
}
