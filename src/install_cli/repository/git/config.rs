use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{checked, optional, source_config_command};

pub(super) struct Config {
    records: Vec<Record>,
    sha256: bool,
}

struct Record {
    name: Vec<u8>,
    value: Vec<u8>,
}

impl Config {
    pub(super) fn read(workspace: &Path, git_path: &Path) -> io::Result<Self> {
        let mut records = read_config(workspace, git_path, "--local")?;
        if bool_setting(&records, b"extensions.worktreeconfig", false)?
            && let Some(metadata) = optional(fs::metadata(git_path.join("config.worktree")))?
        {
            if !metadata.is_file() {
                return Err(io::Error::other(
                    "Git worktree config must be a regular file",
                ));
            }
            records.extend(read_config(workspace, git_path, "--worktree")?);
        }
        if bool_setting(&records, b"core.bare", false)? {
            return Err(io::Error::other(
                "cannot embed a bare Git repository as a workspace",
            ));
        }
        if let Some(worktree) = setting(&records, b"core.worktree") {
            let path = fs::canonicalize(git_path.join(OsStr::from_bytes(worktree)))?;
            if path != workspace {
                return Err(io::Error::other(
                    "Git worktree configuration points outside the workspace",
                ));
            }
        }
        if !matches!(
            setting(&records, b"extensions.refstorage"),
            None | Some(b"files")
        ) {
            return Err(io::Error::other(
                "cannot embed this Git reference storage; the repository must use files refs",
            ));
        }
        let sha256 = match setting(&records, b"extensions.objectformat") {
            None | Some(b"sha1") => false,
            Some(b"sha256") => true,
            _ => return Err(io::Error::other("cannot embed this Git object format")),
        };
        Ok(Self { records, sha256 })
    }

    pub(super) fn hex_size(&self) -> usize {
        if self.sha256 { 64 } else { 40 }
    }

    pub(super) fn serialize(&self) -> io::Result<Vec<u8>> {
        let mut output = Vec::new();
        let version: &[u8] = if self.sha256 { b"1" } else { b"0" };
        let filemode: &[u8] = if bool_setting(&self.records, b"core.filemode", true)? {
            b"true"
        } else {
            b"false"
        };
        for (section, key, value) in [
            (
                b"core".as_slice(),
                b"repositoryformatversion".as_slice(),
                version,
            ),
            (b"core", b"bare", b"false"),
            (b"core", b"filemode", filemode),
            (b"core", b"logallrefupdates", b"true"),
        ] {
            write_record(&mut output, section, None, key, value)?;
        }
        if self.sha256 {
            write_record(&mut output, b"extensions", None, b"objectformat", b"sha256")?;
        }
        for record in &self.records {
            let Some((section, member)) = split_once(&record.name, b'.') else {
                continue;
            };
            let (subsection, key) = split_last(member, b'.')
                .map_or((None, member), |(subsection, key)| (Some(subsection), key));
            if !allowed(section, subsection, key) {
                continue;
            }
            if section == b"remote" && matches!(key, b"url" | b"pushurl") {
                validate_remote_url(&record.value)?;
            }
            write_record(&mut output, section, subsection, key, &record.value)?;
        }
        Ok(output)
    }
}

fn allowed(section: &[u8], subsection: Option<&[u8]>, key: &[u8]) -> bool {
    match (section, subsection) {
        (b"core", None) => matches!(
            key,
            b"autocrlf"
                | b"eol"
                | b"safecrlf"
                | b"ignorecase"
                | b"symlinks"
                | b"sparsecheckout"
                | b"sparsecheckoutcone"
        ),
        (b"remote", None) => key == b"pushdefault",
        (b"remote", Some(_)) => matches!(
            key,
            b"url"
                | b"pushurl"
                | b"fetch"
                | b"push"
                | b"mirror"
                | b"tagopt"
                | b"prune"
                | b"prunetags"
                | b"skipdefaultupdate"
                | b"skipfetchall"
        ),
        (b"branch", Some(_)) => matches!(key, b"remote" | b"pushremote" | b"merge" | b"rebase"),
        (b"fetch", None) => matches!(key, b"prune" | b"prunetags" | b"recursesubmodules"),
        (b"push", None) => matches!(
            key,
            b"default" | b"autosetupremote" | b"followtags" | b"recursesubmodules"
        ),
        _ => false,
    }
}

fn read_config(workspace: &Path, git: &Path, scope: &str) -> io::Result<Vec<Record>> {
    let output = checked(
        source_config_command(workspace, git).args([scope, "--includes", "--null", "--list"]),
        "parse workspace Git configuration",
    )?;
    Ok(output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(|record| {
            let (name, value) = split_once(record, b'\n').unwrap_or((record, b"true"));
            Record {
                name: name.to_vec(),
                value: value.to_vec(),
            }
        })
        .collect())
}

fn setting<'a>(records: &'a [Record], name: &[u8]) -> Option<&'a [u8]> {
    records
        .iter()
        .rev()
        .find(|record| record.name == name)
        .map(|record| record.value.as_slice())
}

fn bool_setting(records: &[Record], name: &[u8], default: bool) -> io::Result<bool> {
    let Some(value) = setting(records, name) else {
        return Ok(default);
    };
    match value.to_ascii_lowercase().as_slice() {
        b"true" | b"yes" | b"on" => Ok(true),
        b"false" | b"no" | b"off" | b"" => Ok(false),
        number => std::str::from_utf8(number)
            .ok()
            .and_then(|number| number.parse::<i64>().ok())
            .map(|number| number != 0)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "invalid Git boolean setting {}",
                    String::from_utf8_lossy(name)
                ))
            }),
    }
}

fn validate_remote_url(value: &[u8]) -> io::Result<()> {
    let unsafe_url =
        || io::Error::other("cannot embed a Git remote URL with credentials or an external helper");
    if value.iter().any(u8::is_ascii_control) || value.starts_with(b"-") {
        return Err(unsafe_url());
    }
    let Some(scheme_end) = value.windows(3).position(|window| window == b"://") else {
        if value
            .windows(2)
            .position(|window| window == b"::")
            .is_some_and(|end| !value[..end].contains(&b':') && !value[..end].contains(&b'/'))
        {
            return Err(unsafe_url());
        }
        return Ok(());
    };
    let scheme = value[..scheme_end].to_ascii_lowercase();
    let location = &value[scheme_end + 3..];
    let authority = location
        .split(|byte| matches!(byte, b'/' | b'?' | b'#'))
        .next()
        .unwrap_or(b"");
    let user = split_last(authority, b'@').map(|(user, _)| user);
    if !matches!(
        scheme.as_slice(),
        b"file" | b"git" | b"http" | b"https" | b"ssh"
    ) || (matches!(scheme.as_slice(), b"http" | b"https")
        && location.iter().any(|byte| matches!(byte, b'?' | b'#')))
        || user.is_some_and(|name| {
            scheme != b"ssh"
                || name
                    .iter()
                    .any(|byte| matches!(byte, b':' | b'%' | b'/' | b'@'))
        })
    {
        return Err(unsafe_url());
    }
    Ok(())
}

fn write_record(
    output: &mut Vec<u8>,
    section: &[u8],
    subsection: Option<&[u8]>,
    key: &[u8],
    value: &[u8],
) -> io::Result<()> {
    output.push(b'[');
    output.extend(section);
    if let Some(subsection) = subsection {
        if subsection.iter().any(u8::is_ascii_control) {
            return Err(io::Error::other("invalid Git configuration subsection"));
        }
        output.push(b' ');
        quote(output, subsection)?;
    }
    output.extend(b"]\n\t");
    output.extend(key);
    output.extend(b" = ");
    quote(output, value)?;
    output.push(b'\n');
    Ok(())
}

fn quote(output: &mut Vec<u8>, value: &[u8]) -> io::Result<()> {
    std::str::from_utf8(value).map_err(|_| io::Error::other("Git configuration must be UTF-8"))?;
    output.push(b'"');
    for &byte in value {
        match byte {
            b'\\' => output.extend(b"\\\\"),
            b'"' => output.extend(b"\\\""),
            b'\n' => output.extend(b"\\n"),
            b'\t' => output.extend(b"\\t"),
            8 => output.extend(b"\\b"),
            0..=31 | 127 => return Err(io::Error::other("invalid Git configuration character")),
            _ => output.push(byte),
        }
    }
    output.push(b'"');
    Ok(())
}

fn split_once(bytes: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let offset = bytes.iter().position(|byte| *byte == separator)?;
    Some((&bytes[..offset], &bytes[offset + 1..]))
}

fn split_last(bytes: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let offset = bytes.iter().rposition(|byte| *byte == separator)?;
    Some((&bytes[..offset], &bytes[offset + 1..]))
}
