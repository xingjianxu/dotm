use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use dotm::build::{BuildError, HostEntry, find_feature_entry, find_host_entry};
use dotm::transport::ssh;

type FindEntry = fn(&Path, &str) -> Result<HostEntry, BuildError>;

pub(super) fn run(arguments: &[OsString]) -> io::Result<u8> {
    let (collection, find_entry, remote): (&str, FindEntry, bool) = match arguments {
        [kind] if kind == "hosts" => ("hosts", find_host_entry, false),
        [kind] if kind == "ssh-hosts" => ("hosts", find_host_entry, true),
        [kind] if kind == "features" => ("features", find_feature_entry, false),
        _ => return Ok(2),
    };
    let Ok((workspace, _)) = crate::prepare_build(false) else {
        return Ok(0);
    };
    let Ok(entries) = fs::read_dir(workspace.join(collection)) else {
        return Ok(0);
    };
    let mut names = BTreeSet::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let name = if entry.path().is_dir() {
            file_name
        } else if let Some(stem) = file_name.strip_suffix(".rb") {
            stem
        } else {
            continue;
        };
        // Fish treats newlines as candidate separators and tabs as description separators.
        if !name.chars().any(char::is_control)
            && (!remote || ssh::valid_alias(name))
            && let Ok(entry) = find_entry(&workspace, name)
            && workspace.join(entry.path).is_file()
        {
            names.insert(name.to_owned());
        }
    }
    let mut output = io::stdout().lock();
    for name in names {
        writeln!(output, "{name}")?;
    }
    Ok(0)
}
