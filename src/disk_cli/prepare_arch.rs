//! Resolve a package transaction against a copy of the selected Arch baseline.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
use tempfile::Builder;

use super::{
    ARCH, MANIFEST, MAX_PAYLOAD, MAX_SIGNATURE, Manifest, Package, PackageId, TARGETS, dependency,
    file_sha256, ident, invalid, read_file, validate_file_name, validate_hash, validate_id,
    validate_manifest,
};

const PACMAN_LOCAL: &str = "\
[options]
Architecture = x86_64
SigLevel = Required DatabaseOptional TrustedOnly
LocalFileSigLevel = Required TrustedOnly
";
const LOCAL_DB: &str = "var/lib/pacman/local";
const SYNC_DB: &str = "var/lib/pacman/sync";
const KEYRING: &str = "etc/pacman.d/gnupg";

#[derive(Clone)]
struct Candidate {
    id: PackageId,
}

fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("LC_ALL", "C").stdin(Stdio::null());
    command
}

fn capture(command: &mut Command) -> io::Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let result = command.output().map_err(|error| {
        io::Error::new(error.kind(), format!("could not run {program}: {error}"))
    })?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "{program} {}: {}{}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr),
        )));
    }
    String::from_utf8(result.stdout)
        .map_err(|_| invalid(format!("non-UTF-8 output from {program}")))
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(from)?.is_dir() {
        return Err(invalid(format!("not a directory: {}", from.display())));
    }
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(invalid(format!(
                "unexpected database entry {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn installed_candidates(db: &Path) -> io::Result<BTreeMap<String, Candidate>> {
    let mut packages = BTreeMap::new();
    for entry in fs::read_dir(db)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let desc = fs::read_to_string(entry.path().join("desc"))?;
        let fields: BTreeMap<_, _> = desc
            .split("\n\n")
            .filter_map(|item| item.split_once('\n'))
            .collect();
        let name = *fields
            .get("%NAME%")
            .ok_or_else(|| invalid("missing %NAME% in local package database"))?;
        let release = *fields
            .get("%VERSION%")
            .ok_or_else(|| invalid("missing %VERSION% in local package database"))?;
        let dependencies = words(fields.get("%DEPENDS%").copied().unwrap_or(""));
        validate_id(name, release, &dependencies)?;
        let candidate = Candidate {
            id: PackageId {
                name: name.to_owned(),
                version: release.to_owned(),
                dependencies,
                provides: words(fields.get("%PROVIDES%").copied().unwrap_or("")),
            },
        };
        if packages.insert(name.to_owned(), candidate).is_some() {
            return Err(invalid(format!("duplicate installed package {name}")));
        }
    }
    if packages.is_empty() {
        return Err(invalid("Arch baseline package database is empty"));
    }
    Ok(packages)
}

fn words(input: &str) -> Vec<String> {
    input.split_ascii_whitespace().map(str::to_owned).collect()
}

fn resolve_repositories(root: &Path, scratch: &Path) -> io::Result<(String, bool)> {
    let pacman_conf = || {
        let mut proc = command("pacman-conf");
        proc.arg("--sysroot")
            .arg(root)
            .args(["--config", "/etc/pacman.conf"]);
        proc
    };
    let repositories = capture(pacman_conf().arg("--repo-list"))?;
    let mut missing_index = false;
    let mut config = String::from(PACMAN_LOCAL);
    for repository in repositories.lines() {
        if !ident(repository) {
            return Err(invalid(format!("invalid Arch repository {repository:?}")));
        }
        let servers = capture(pacman_conf().args(["--repo", repository, "Server"]))?;
        if servers.is_empty() {
            continue;
        }
        config.push_str(&format!("\n[{repository}]\n"));
        for server in servers.lines() {
            let server = server.trim();
            if server.starts_with("file:///")
                || server.starts_with("https://")
                || server.starts_with("http://")
            {
                if server.contains(['#', '\r']) {
                    return Err(invalid("unsupported Arch repository server"));
                }
                config.push_str(&format!("Server = {server}\n"));
            } else {
                return Err(invalid(format!(
                    "unsupported Arch repository server {server:?}"
                )));
            }
        }
        let index_name = format!("{repository}.db");
        let db_file = root.join(SYNC_DB).join(&index_name);
        if db_file.is_file() {
            fs::copy(&db_file, scratch.join("db/sync").join(&index_name))?;
            let sig = format!("{index_name}.sig");
            let signature = root.join(SYNC_DB).join(&sig);
            if signature.is_file() {
                fs::copy(signature, scratch.join("db/sync").join(sig))?;
            }
        } else {
            missing_index = true;
        }
    }
    if config == PACMAN_LOCAL {
        return Err(invalid("no repositories configured in the Arch baseline"));
    }
    Ok((config, missing_index))
}

fn download(url: &str, destination: &Path, max_size: u64) -> io::Result<()> {
    if !["file:///", "https://", "http://"]
        .iter()
        .any(|prefix| url.starts_with(prefix))
    {
        return Err(invalid(format!("unsupported Arch archive URL {url:?}")));
    }
    capture(
        command("curl")
            .args([
                "-q",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https,http,file",
            ])
            .arg("--max-filesize")
            .arg(max_size.to_string())
            .arg("--output")
            .arg(destination)
            .arg("--")
            .arg(url),
    )?;
    Ok(())
}

fn verify_signature(scratch: &Path, archive: &Path, signature: &Path) -> io::Result<()> {
    let status = capture(
        command("unshare")
            .args([
                "--net",
                "--",
                "gpg",
                "--batch",
                "--no-options",
                "--no-auto-key-retrieve",
                "--no-auto-check-trustdb",
            ])
            .arg("--homedir")
            .arg(scratch.join("gpg"))
            .args(["--status-fd", "1", "--verify"])
            .arg(signature)
            .arg(archive),
    )?;
    let trusted = status.lines().any(|line| {
        line.starts_with("[GNUPG:] TRUST_FULLY ") || line.starts_with("[GNUPG:] TRUST_ULTIMATE ")
    });
    if !trusted {
        return Err(invalid(format!(
            "package signature is not trusted: {}",
            archive.display()
        )));
    }
    Ok(())
}

fn resolve_archives(
    resolved: &str,
    installed: &BTreeMap<String, Candidate>,
    scratch: &Path,
    payload: &Path,
) -> io::Result<(Vec<Package>, BTreeMap<String, Candidate>)> {
    let mut packages = Vec::new();
    let mut seen = BTreeMap::new();
    let mut remaining = MAX_PAYLOAD;
    for row in resolved.lines() {
        let [
            name,
            release,
            arch,
            filename,
            location,
            expected_hash,
            signature,
            deps,
            provides,
        ]: [&str; 9] = row
            .split('|')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| invalid(format!("unexpected pacman transaction output: {row:?}")))?;
        let dependencies = words(deps);
        validate_id(name, release, &dependencies)?;
        if let Some(old) = installed.get(name) {
            if old.id.version == release {
                continue;
            }
            return Err(invalid(format!(
                "Snapper needs {name} {release}, but the Arch baseline already has {}; package preparation will not change the baseline version",
                old.id.version
            )));
        }
        if seen.contains_key(name) {
            return Err(invalid(format!("pacman selected {name} twice")));
        }
        validate_file_name(name, arch, filename)?;
        if !validate_hash(expected_hash) {
            return Err(invalid(format!(
                "no SHA-256 for {filename} in the repository database"
            )));
        }

        let archive = payload.join(filename);
        download(location, &archive, remaining)?;
        let bytes = read_file(&archive, remaining)?;
        let sha256 = file_sha256(&bytes);
        if sha256 != expected_hash {
            return Err(invalid(format!(
                "repository SHA-256 mismatch for {filename}"
            )));
        }
        remaining -= bytes.len() as u64;
        let signature_path = payload.join(format!("{filename}.sig"));
        if signature.is_empty() {
            download(
                &format!("{location}.sig"),
                &signature_path,
                remaining.min(MAX_SIGNATURE),
            )?;
        } else {
            let decoded = STANDARD.decode(signature).map_err(|_| {
                invalid(format!(
                    "invalid repository package signature for {filename}"
                ))
            })?;
            fs::write(&signature_path, decoded)?;
        }
        let signature_bytes = read_file(&signature_path, remaining.min(MAX_SIGNATURE))?;
        remaining -= signature_bytes.len() as u64;
        verify_signature(scratch, &archive, &signature_path)?;
        packages.push(Package {
            name: name.to_owned(),
            version: release.to_owned(),
            architecture: arch.to_owned(),
            filename: filename.to_owned(),
            size: bytes.len() as u64,
            sha256,
            signature_size: signature_bytes.len() as u64,
            signature_sha256: file_sha256(&signature_bytes),
            dependencies: dependencies.clone(),
            provides: words(provides),
        });
        seen.insert(
            name.to_owned(),
            Candidate {
                id: PackageId {
                    name: name.to_owned(),
                    version: release.to_owned(),
                    dependencies,
                    provides: words(provides),
                },
            },
        );
    }
    Ok((packages, seen))
}

fn satisfies(release: &str, operator: &str, requested: &str) -> io::Result<bool> {
    if operator.is_empty() {
        return Ok(true);
    }
    if release.is_empty() {
        return Ok(false);
    }
    let result = capture(command("vercmp").args([release, requested]))?;
    let ordering: i32 = result
        .trim()
        .parse()
        .map_err(|_| invalid("unexpected vercmp output"))?;
    Ok(match operator {
        "<" => ordering < 0,
        ">" => ordering > 0,
        "<=" => ordering <= 0,
        ">=" => ordering >= 0,
        "=" => ordering == 0,
        _ => false,
    })
}

fn dependency_provider<'a>(
    name: &str,
    operator: &str,
    requested: &str,
    all: &BTreeMap<&'a str, &'a Candidate>,
) -> io::Result<&'a Candidate> {
    if let Some(direct) = all.get(name)
        && satisfies(&direct.id.version, operator, requested)?
    {
        return Ok(direct);
    }
    for candidate in all.values() {
        for value in &candidate.id.provides {
            let Some((provided, op, release)) = dependency(value) else {
                continue;
            };
            if provided == name
                && (op.is_empty() || op == "=")
                && satisfies(release, operator, requested)?
            {
                return Ok(candidate);
            }
        }
    }
    Err(invalid(format!(
        "missing dependency {name}{operator}{requested} in Arch baseline and package set"
    )))
}

fn baseline_requirements(
    installed: &BTreeMap<String, Candidate>,
    archives: &BTreeMap<String, Candidate>,
) -> io::Result<Vec<PackageId>> {
    let all: BTreeMap<_, _> = installed
        .iter()
        .chain(archives)
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    let mut pending: Vec<_> = archives.values().collect();
    for name in TARGETS {
        pending.push(
            all.get(name)
                .ok_or_else(|| invalid(format!("could not resolve {name}")))?,
        );
    }
    let mut checked = BTreeSet::new();
    let mut requirements = Vec::new();
    while let Some(item) = pending.pop() {
        if !checked.insert(&item.id.name) {
            continue;
        }
        if installed.contains_key(&item.id.name) {
            requirements.push(item.id.clone());
        }
        for value in &item.id.dependencies {
            let (name, op, requested) =
                dependency(value).ok_or_else(|| invalid("invalid dependency"))?;
            pending.push(dependency_provider(name, op, requested, &all)?);
        }
    }
    requirements.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(requirements)
}

fn pacman(scratch: &Path, offline: bool) -> Command {
    let mut proc = if offline {
        let mut isolated = command("unshare");
        isolated.args(["--net", "--", "pacman"]);
        isolated
    } else {
        command("pacman")
    };
    let config = if offline {
        "local.conf"
    } else {
        "resolve.conf"
    };
    proc.arg("--root")
        .arg(scratch.join("empty-root"))
        .arg("--dbpath")
        .arg(scratch.join("db"))
        .arg("--gpgdir")
        .arg(scratch.join("gpg"))
        .arg("--cachedir")
        .arg(scratch.join("cache"))
        .arg("--logfile")
        .arg(scratch.join("pacman.log"))
        .arg("--config")
        .arg(scratch.join(config))
        .args(["--noconfirm", "--color", "never"]);
    proc
}

pub(super) fn prepare(root: &Path, output: &Path) -> io::Result<()> {
    if std::env::consts::ARCH != ARCH {
        return Err(invalid(
            "Arch package preparation requires an x86_64 Arch environment",
        ));
    }
    if !nix::unistd::geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Arch package preparation needs root for pacman-conf, keyring access and network isolation",
        ));
    }
    let root = root.canonicalize()?;
    if !root.join("etc/pacman.conf").is_file() {
        return Err(invalid(format!(
            "Arch baseline has no etc/pacman.conf: {}",
            root.display()
        )));
    }
    let output_name = output
        .file_name()
        .ok_or_else(|| invalid("invalid Arch package output path"))?;
    let output_dir = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let destination = output_dir.join(output_name);
    if fs::symlink_metadata(&destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", destination.display()),
        ));
    }
    let work = Builder::new()
        .prefix("dotm-arch-packages.")
        .tempdir_in(&output_dir)?;
    let scratch = work.path();
    for name in ["db", "db/sync", "gpg", "empty-root", "cache", "payload"] {
        fs::create_dir(scratch.join(name))?;
    }
    copy_tree(&root.join(LOCAL_DB), &scratch.join("db/local"))?;
    let installed = installed_candidates(&scratch.join("db/local"))?;

    let mut chosen = BTreeMap::new();
    let mut packages = Vec::new();
    let targets: Vec<_> = TARGETS
        .into_iter()
        .filter(|name| !installed.contains_key(*name))
        .collect();
    let payload = scratch.join("payload");
    if !targets.is_empty() {
        for public in ["pubring.gpg", "pubring.kbx", "trustdb.gpg"] {
            let source = root.join(KEYRING).join(public);
            if source.is_file() {
                fs::copy(source, scratch.join("gpg").join(public))?;
            }
        }
        if !scratch.join("gpg/trustdb.gpg").is_file()
            || !(scratch.join("gpg/pubring.gpg").is_file()
                || scratch.join("gpg/pubring.kbx").is_file())
        {
            return Err(invalid(
                "the Arch baseline needs a populated, trusted pacman public keyring",
            ));
        }
        let (config, refresh) = resolve_repositories(&root, scratch)?;
        fs::write(scratch.join("resolve.conf"), config)?;
        fs::write(scratch.join("local.conf"), PACMAN_LOCAL)?;
        if refresh {
            capture(pacman(scratch, false).arg("-Sy"))?;
        }
        let resolved = capture(
            pacman(scratch, false)
                .args([
                    "-Sp",
                    "--needed",
                    "--print-format",
                    "%n|%v|%a|%f|%l|%h|%g|%D|%P",
                    "--",
                ])
                .args(targets),
        )?;
        (packages, chosen) = resolve_archives(&resolved, &installed, scratch, &payload)?;
        if !packages.is_empty() {
            for package in &packages {
                let record = capture(
                    pacman(scratch, true)
                        .args(["-Qp", "--"])
                        .arg(payload.join(&package.filename)),
                )?;
                if record.trim() != format!("{} {}", package.name, package.version) {
                    return Err(invalid(format!(
                        "package identity did not match the repository: {}",
                        package.filename
                    )));
                }
            }
            let archives = packages.iter().map(|item| payload.join(&item.filename));
            capture(
                pacman(scratch, true)
                    .args(["-Uw", "--needed", "--"])
                    .args(archives),
            )?;
        }
    }

    let manifest = Manifest {
        version: 1,
        architecture: ARCH.to_owned(),
        requirements: baseline_requirements(&installed, &chosen)?,
        packages,
    };
    validate_manifest(&manifest)?;
    let mut output_file = fs::File::create(payload.join(MANIFEST))?;
    serde_json::to_writer_pretty(&mut output_file, &manifest).map_err(io::Error::other)?;
    writeln!(output_file)?;
    output_file.sync_all()?;
    renameat2(
        AT_FDCWD,
        &payload,
        AT_FDCWD,
        &destination,
        RenameFlags::RENAME_NOREPLACE,
    )?;
    println!(
        "Prepared {} signed Arch archives and {} baseline version requirements in {}",
        manifest.packages.len(),
        manifest.requirements.len(),
        destination.display()
    );
    Ok(())
}
