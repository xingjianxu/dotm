use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=builtin");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let mut archive = File::create(out.join("builtin.bin"))?;
    let mut index = File::create(out.join("builtin.rs"))?;
    let mut offset = 0;
    let mut populated = false;
    writeln!(index, "&[")?;
    for (collection, entry) in [("modules", "module.rb"), ("features", "feature.rb")] {
        let collection = Path::new("builtin").join(collection);
        for root in definitions(&collection, entry, entry == "module.rb")? {
            populated = true;
            let entry = root.join(entry);
            writeln!(
                index,
                "Definition {{ entry: {:?}, assets: &[",
                utf8(&entry)?
            )?;
            let mut hash = Sha256::new();
            collect(&root, &mut archive, &mut offset, &mut index, &mut hash)?;
            writeln!(index, "], digest: \"{:x}\" }},", hash.finalize())?;
        }
    }
    if populated {
        // Cargo watches modification times. A chmod changes the executable
        // bit without updating mtime, so always rescan a populated library.
        println!(
            "cargo:rerun-if-changed={}",
            out.join("rescan-builtin-modes").display()
        );
    }
    writeln!(index, "]")
}

fn definitions(collection: &Path, entry: &str, nested: bool) -> io::Result<Vec<PathBuf>> {
    let mut roots = Vec::new();
    for dir in children(collection)? {
        if !dir.file_type()?.is_dir() {
            continue;
        }
        let root = dir.path();
        let definition = root.join(entry);
        match fs::symlink_metadata(&definition) {
            Ok(meta) if meta.is_file() => roots.push(root),
            Err(error) if nested && error.kind() == io::ErrorKind::NotFound => {
                roots.extend(definitions(&root, entry, nested)?);
            }
            Ok(_) | Err(_) => {
                return Err(io::Error::other(format!(
                    "{}: expected a regular built-in entry file",
                    definition.display()
                )));
            }
        }
    }
    Ok(roots)
}

fn children(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("{path:?}: expected a UTF-8 built-in path")))
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn collect(
    path: &Path,
    archive: &mut File,
    offset: &mut usize,
    index: &mut File,
    hash: &mut Sha256,
) -> io::Result<()> {
    let name = utf8(path)?;
    let metadata = fs::symlink_metadata(path)?;
    let kind = metadata.file_type();
    hash_field(hash, name.as_bytes());
    if kind.is_dir() {
        hash.update(b"d");
        writeln!(index, "Asset::Directory({name:?}),")?;
        for entry in children(path)? {
            collect(&entry.path(), archive, offset, index, hash)?;
        }
    } else if kind.is_file() {
        let executable = metadata.permissions().mode() & 0o100 != 0;
        let bytes = fs::read(path)?;
        hash.update([b'f', u8::from(executable)]);
        hash_field(hash, &bytes);
        let start = *offset;
        archive.write_all(&bytes)?;
        *offset += bytes.len();
        writeln!(
            index,
            "Asset::File {{ path: {name:?}, start: {start}, end: {offset}, executable: {executable} }},"
        )?;
    } else if kind.is_symlink() {
        let target = fs::read_link(path)?;
        let target = utf8(&target)?;
        hash.update(b"l");
        hash_field(hash, target.as_bytes());
        writeln!(index, "Asset::Symlink({name:?}, {target:?}),")?;
    } else {
        return Err(io::Error::other(format!(
            "{name}: unsupported built-in asset"
        )));
    }
    Ok(())
}
