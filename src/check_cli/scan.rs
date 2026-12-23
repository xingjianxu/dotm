use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Read};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use dotm::build::legacy_tree_error;
use dotm::config::WORKSPACE_CURRENT;
use dotm::secrets::workspace::{self, SecretItem};
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::Mode;

use super::{Finding, Report, io_code, text};
use crate::repo_cli::{GitRepo, check_current_not_tracked, contains_plaintext_age_secret};

const KEY_SCAN_OVERLAP: usize = 64;
const MAX_AGE_HEADER_BYTES: u64 = 1024 * 1024;

pub(super) fn workspace(root: &Path, report: &mut Report) {
    let recipient = match workspace::optional_public(root) {
        Ok(recipient) => recipient,
        Err(error) => {
            report.secrets.errors.push(Finding::error(
                "public_key",
                if error.kind() == io::ErrorKind::PermissionDenied {
                    3
                } else {
                    4
                },
                error.to_string(),
            ));
            None
        }
    };
    let mut ignore_current = false;
    if let Err(error) = scan(root, report, recipient.as_deref(), &mut ignore_current) {
        report.workspace_checks.push(Finding::error(
            "workspace_scan",
            io_code(&error),
            error.to_string(),
        ));
    }
    if report.secrets.total != 0
        && recipient.is_none()
        && report
            .secrets
            .errors
            .iter()
            .all(|item| item.id != "public_key")
    {
        report.secrets.errors.push(Finding::error(
            "public_key",
            4,
            "工作区存在 age 密文，请配置 keys/dotm.pub",
        ));
    }
    match root.join(".git").symlink_metadata() {
        Ok(_) => {
            if !ignore_current {
                report.workspace_checks.push(Finding::warning(
                    "ignore_current",
                    "根目录 .gitignore 缺少 /.current/",
                ));
            }
            if let Err(error) = check_current_not_tracked(&GitRepo::new(root.to_owned())) {
                report.workspace_checks.push(Finding::error(
                    "tracked_current",
                    error.code,
                    error.message,
                ));
            }
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            report.workspace_checks.push(Finding::error(
                "git_repository",
                io_code(&error),
                format!("无法检查 .git: {error}"),
            ));
        }
        Err(_) => {}
    }
}

fn scan(
    root: &Path,
    report: &mut Report,
    recipient: Option<&str>,
    ignore_current: &mut bool,
) -> io::Result<()> {
    let root = File::open(root)?;
    let mut directories = vec![PathBuf::new()];
    while let Some(relative) = directories.pop() {
        let open = || {
            let mut directory = root.try_clone()?;
            for component in relative.components() {
                directory = openat(
                    &directory,
                    component.as_os_str(),
                    OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                    Mode::empty(),
                )?
                .into();
            }
            let entries = fs::read_dir(descriptor_path(&directory))?;
            Ok::<_, io::Error>((directory, entries))
        };
        let (directory, entries) = match open() {
            Ok(directory) => directory,
            Err(error) => {
                let path = if relative.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    &relative
                };
                report.workspace_checks.push(Finding::error(
                    "workspace_directory",
                    io_code(&error),
                    format!("{}: {error}", path.display()),
                ));
                continue;
            }
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let bytes = name.as_encoded_bytes();
            if matches!(bytes, b".git" | b".dotm-secrets-transaction")
                || (relative.as_os_str().is_empty() && name == WORKSPACE_CURRENT)
                || bytes.starts_with(b".dotm-secrets-stage-")
                || bytes.starts_with(b".dotm-pull-")
            {
                continue;
            }
            let path = relative.join(name);
            let result = visit(
                &directory,
                &path,
                recipient,
                &mut directories,
                report,
                ignore_current,
            );
            if let Err(error) = result {
                report.workspace_checks.push(Finding::error(
                    "workspace_file",
                    io_code(&error),
                    format!("{}: {error}", path.display()),
                ));
            }
        }
    }
    Ok(())
}

fn visit(
    parent: &File,
    path: &Path,
    recipient: Option<&str>,
    directories: &mut Vec<PathBuf>,
    report: &mut Report,
    ignore_current: &mut bool,
) -> io::Result<()> {
    let entry: File = openat(
        parent,
        path.file_name().expect("directory entry has a name"),
        OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?
    .into();
    let metadata = entry.metadata()?;
    if metadata.is_dir() {
        directories.push(path.to_owned());
        return Ok(());
    }
    if !metadata.is_file() {
        return Ok(());
    }
    if path
        .as_os_str()
        .as_encoded_bytes()
        .ends_with(b".dotm-tree.json")
    {
        report.workspace_checks.push(Finding::error(
            "legacy_tree",
            4,
            legacy_tree_error(path).to_string(),
        ));
    }
    let file = File::open(descriptor_path(&entry))?;
    if path.as_os_str().as_encoded_bytes().ends_with(b".age") {
        check_ciphertext(path, file, recipient, report);
        return Ok(());
    }
    if path == Path::new(".gitignore") {
        // Git ignore patterns are bytes and do not require UTF-8.
        let rules = BufReader::new(File::open(descriptor_path(&entry))?);
        for rule in rules.split(b'\n') {
            if matches!(rule?.as_slice(), b"/.current/" | b"/.current/\r") {
                *ignore_current = true;
                break;
            }
        }
    }
    scan_plaintext(path, file, report)
}

fn check_ciphertext(path: &Path, file: File, recipient: Option<&str>, report: &mut Report) {
    report.secrets.total += 1;
    if let Some(name) = path.to_str()
        && (SecretItem {
            name: name.to_owned(),
        })
        .valid()
    {
        report.secrets.paths.insert(name.to_owned());
    } else {
        report.secrets.errors.push(Finding::error(
            "ciphertext_path",
            4,
            format!("密文路径无效: {}", path.display()),
        ));
    }
    let mut prefix = Vec::new();
    let result = file.take(MAX_AGE_HEADER_BYTES).read_to_end(&mut prefix);
    if let Err(error) = result {
        report.secrets.errors.push(Finding::error(
            "ciphertext_io",
            io_code(&error),
            format!("{}: {error}", path.display()),
        ));
        return;
    }
    if let Err(error) = workspace::check_ciphertext_header(Cursor::new(prefix), recipient) {
        report.secrets.errors.push(Finding::error(
            "ciphertext_header",
            4,
            format!("{}: {}", path.display(), text(&error.to_string())),
        ));
    }
}

fn scan_plaintext(path: &Path, mut file: File, report: &mut Report) -> io::Result<()> {
    let mut bytes = [0; 64 * 1024 + KEY_SCAN_OVERLAP];
    let mut carry = 0;
    loop {
        let read = file.read(&mut bytes[carry..])?;
        if read == 0 {
            return Ok(());
        }
        let end = carry + read;
        if contains_plaintext_age_secret(&bytes[..end]) {
            report.workspace_checks.push(Finding::error(
                "plaintext_age_key",
                4,
                format!("{} 含有疑似明文 age 私钥", path.display()),
            ));
            return Ok(());
        }
        carry = end.min(KEY_SCAN_OVERLAP);
        bytes.copy_within(end - carry..end, 0);
    }
}

fn descriptor_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}
