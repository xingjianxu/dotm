use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};

use dotm::build::find_host_entry;
use dotm::transport::ssh;

pub(super) fn run(arguments: &[OsString]) -> io::Result<u8> {
    if matches!(arguments, [kind] if kind == "secrets") {
        let Ok((workspace, _)) = crate::prepare_build(false) else {
            return Ok(0);
        };
        let Ok(names) = dotm::secrets::workspace::list(&workspace) else {
            return Ok(0);
        };
        let mut output = io::stdout().lock();
        for name in names {
            if !name.chars().any(char::is_control) {
                writeln!(output, "{name}")?;
            }
        }
        return Ok(0);
    }
    let remote = match arguments {
        [kind] if kind == "hosts" => false,
        [kind] if kind == "ssh-hosts" => true,
        _ => return Ok(2),
    };
    let Ok((workspace, _)) = crate::prepare_build(false) else {
        return Ok(0);
    };
    let Ok(entries) = fs::read_dir(workspace.join("hosts")) else {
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
            && let Ok(entry) = find_host_entry(&workspace, name)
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
