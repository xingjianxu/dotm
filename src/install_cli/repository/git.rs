use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

use super::{
    PrivateIdentity, fd_path, metadata_at, open_directory, open_regular, optional,
    private_workspace_paths,
};

mod config;

pub(super) struct GitSnapshot {
    temp: TempDir,
    root: File,
    exclude: Option<PathBuf>,
    tracked: BTreeSet<PathBuf>,
}

impl GitSnapshot {
    pub(super) fn read(
        workspace: &Path,
        root: &File,
        private_identity: Option<&PrivateIdentity>,
    ) -> io::Result<Option<Self>> {
        let Some(marker) = metadata_at(root, Path::new(".git"))? else {
            return Ok(None);
        };
        let git_path = if marker.is_dir() {
            workspace.join(".git")
        } else if marker.is_file() {
            let path = read_required(root, ".git")?;
            let path = path
                .strip_prefix(b"gitdir: ")
                .ok_or_else(|| io::Error::other("invalid workspace Git directory marker"))?;
            directory_pointer(workspace, path)?
        } else {
            return Err(io::Error::other(
                "workspace .git must be a directory or a Git directory marker",
            ));
        };
        let git = File::open(&git_path)?;
        let common_path = match read_optional(&git, "commondir")? {
            Some(path) => directory_pointer(&git_path, &path)?,
            None => git_path.clone(),
        };
        let linked = git_path != common_path;
        let common = File::open(&common_path)?;
        if metadata_at(&common, Path::new("shallow"))?.is_some()
            || metadata_at(&git, Path::new("shallow"))?.is_some()
        {
            return Err(io::Error::other(
                "cannot embed incomplete Git history from a shallow repository",
            ));
        }

        let temp = tempfile::Builder::new()
            .prefix(".dotm-repository-")
            .tempdir()?;
        let path = temp.path().join(".git");
        fs::create_dir(&path)?;
        let settings = config::Config::read(workspace, &git_path)?;
        fs::write(path.join("config"), settings.serialize()?)?;
        fs::write(path.join("HEAD"), read_required(&git, "HEAD")?)?;
        fs::create_dir(path.join("refs"))?;
        fs::create_dir(path.join("objects"))?;
        copy_file(&common, &path, Path::new("packed-refs"))?;
        copy_file(&git, &path, Path::new("index"))?;
        for name in ["exclude", "attributes", "sparse-checkout"] {
            copy_file(&common, &path, &Path::new("info").join(name))?;
            if linked {
                copy_file(&git, &path, &Path::new("info").join(name))?;
            }
        }
        copy_tree(&common, &path, Path::new("refs"), linked)?;
        copy_tree(&common, &path, Path::new("logs/refs"), linked)?;
        if linked {
            for folder in ["bisect", "rewritten", "worktree"] {
                copy_tree(&git, &path, &Path::new("refs").join(folder), false)?;
                copy_tree(&git, &path, &Path::new("logs/refs").join(folder), false)?;
            }
        }
        copy_file(&git, &path, Path::new("logs/HEAD"))?;
        add_runtime_exclusion(&path)?;

        let mut snapshot = Self {
            root: File::open(&path)?,
            exclude: stage_global_ignore(workspace, &git_path, temp.path())?,
            tracked: BTreeSet::new(),
            temp,
        };
        snapshot.copy_index_base(&git, workspace, settings.hex_size())?;
        snapshot.materialize_objects(
            workspace,
            &common_path,
            private_identity.and_then(|identity| identity.relative(workspace)),
        )?;
        checked(
            snapshot
                .command(workspace)
                .args(["fsck", "--full", "--no-dangling"]),
            "verify standalone Git history (objects or refs may be missing)",
        )?;
        snapshot.reject_private_history(workspace, private_identity)?;
        snapshot.check_runtime_exclusion(root)?;
        Ok(Some(snapshot))
    }

    pub(super) fn root(&self) -> &File {
        &self.root
    }

    pub(super) fn stage(&self) -> &Path {
        self.temp.path()
    }

    fn path(&self) -> PathBuf {
        self.temp.path().join(".git")
    }

    fn command(&self, workspace: &Path) -> Command {
        let mut command = git_command();
        command
            .current_dir(workspace)
            .arg("--git-dir")
            .arg(self.path())
            .arg("--work-tree")
            .arg(workspace);
        command
    }

    fn copy_index_base(&self, git: &File, workspace: &Path, hex_size: usize) -> io::Result<()> {
        let mut shared = Vec::new();
        for entry in fs::read_dir(fd_path(git))? {
            let name = entry?.file_name();
            if name
                .as_bytes()
                .strip_prefix(b"sharedindex.")
                .is_some_and(|suffix| hex(suffix, hex_size))
            {
                copy_file(git, &self.path(), Path::new(&name))?;
                shared.push(name);
            }
        }
        if !shared.is_empty() {
            let active = checked(
                self.command(workspace)
                    .args(["rev-parse", "--shared-index-path"]),
                "read Git split index",
            )?;
            let active = Path::new(OsStr::from_bytes(line(&active))).file_name();
            for name in shared {
                if active != Some(&name) {
                    fs::remove_file(self.path().join(name))?;
                }
            }
        }
        Ok(())
    }

    fn materialize_objects(
        &mut self,
        workspace: &Path,
        common: &Path,
        private_path: Option<&Path>,
    ) -> io::Result<()> {
        let objects = common.join("objects");
        if !objects.is_dir() {
            return Err(io::Error::other(
                "workspace Git object directory is missing",
            ));
        }
        if objects.as_os_str().as_bytes().contains(&b'\n') {
            return Err(io::Error::other(
                "cannot materialize Git objects: object directory contains a newline",
            ));
        }
        let dest = self.path().join("objects");
        fs::create_dir_all(dest.join("info"))?;
        fs::write(dest.join("info/alternates"), objects.as_os_str().as_bytes())?;
        self.tracked = self.tracked_paths(workspace, private_path)?;
        fs::create_dir_all(dest.join("pack"))?;
        // Copy only objects reachable from the archived refs, reflogs and index.
        // A previously staged file may have left an unreferenced private blob.
        checked(
            self.command(workspace)
                .args([
                    "-c",
                    "pack.writeReverseIndex=false",
                    "pack-objects",
                    "--revs",
                    "--all",
                    "--reflog",
                    "--indexed-objects",
                    "--non-empty",
                    "--threads=1",
                    "--no-reuse-delta",
                    "--no-reuse-object",
                ])
                .arg(dest.join("pack/pack")),
            "materialize Git history from its local object storage",
        )?;
        fs::remove_dir_all(dest.join("info"))?;
        Ok(())
    }

    fn tracked_paths(
        &self,
        workspace: &Path,
        private_path: Option<&Path>,
    ) -> io::Result<BTreeSet<PathBuf>> {
        let tracked = checked(
            self.command(workspace)
                .args(["ls-files", "--cached", "--stage", "-z", "--full-name"]),
            "read the workspace Git index",
        )?;
        let mut paths = BTreeSet::new();
        for record in tracked
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let tab = record
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or_else(|| io::Error::other("invalid Git index listing"))?;
            let path = worktree_path(&record[tab + 1..])?;
            if private_workspace_paths(workspace).any(|private| path.starts_with(private)) {
                return Err(io::Error::other(format!(
                    "cannot embed a Git workspace with private runtime path {} in its index",
                    path.display()
                )));
            }
            if private_path == Some(path.as_path()) {
                return Err(io::Error::other(format!(
                    "cannot embed selected installer identity {} recorded in the Git index",
                    path.display()
                )));
            }
            if record.starts_with(b"160000 ") {
                return Err(io::Error::other(format!(
                    "cannot embed Git submodule dependency {}",
                    path.display()
                )));
            }
            paths.insert(path);
        }
        Ok(paths)
    }

    fn reject_private_history(
        &self,
        workspace: &Path,
        private_identity: Option<&PrivateIdentity>,
    ) -> io::Result<()> {
        let objects = checked(
            self.command(workspace).args([
                "cat-file",
                "--batch-all-objects",
                "--batch-check=%(objectname) %(objecttype)",
            ]),
            "list packed Git history",
        )?;
        let refs = checked(
            self.command(workspace)
                .args(["for-each-ref", "--format=%(objectname)"]),
            "list Git reference targets",
        )?;
        let roots = objects
            .split(|byte| *byte == b'\n')
            .filter_map(|object| object.strip_suffix(b" commit"))
            .chain(
                refs.split(|byte| *byte == b'\n')
                    .filter(|oid| !oid.is_empty()),
            );
        for private in private_workspace_paths(workspace) {
            if self.history_contains(workspace, roots.clone(), private)? {
                return Err(io::Error::other(format!(
                    "cannot embed a Git workspace with private runtime path {} in its history",
                    private.display()
                )));
            }
        }
        if let Some(identity) = private_identity {
            if let Some(path) = identity.relative(workspace)
                && self.history_contains(workspace, roots, path)?
            {
                return Err(io::Error::other(format!(
                    "cannot embed selected installer identity {} recorded in Git history",
                    path.display()
                )));
            }
            let oid = checked(
                self.command(workspace)
                    .args(["hash-object", "--no-filters", "--stdin"])
                    .stdin(Stdio::from(identity.reopen()?)),
                "identify the selected installer identity in Git object storage",
            )?;
            if objects
                .split(|byte| *byte == b'\n')
                .filter_map(|entry| entry.strip_suffix(b" blob"))
                .any(|object| object == line(&oid))
            {
                return Err(io::Error::other(
                    "retained Git objects contain a copy of the selected installer identity",
                ));
            }
        }
        Ok(())
    }

    fn history_contains<'a>(
        &self,
        workspace: &Path,
        roots: impl Iterator<Item = &'a [u8]>,
        path: &Path,
    ) -> io::Result<bool> {
        let mut queries = tempfile::tempfile()?;
        for object in roots {
            queries.write_all(object)?;
            queries.write_all(b":")?;
            queries.write_all(path.as_os_str().as_bytes())?;
            queries.write_all(&[0])?;
        }
        queries.rewind()?;
        let matches = checked(
            self.command(workspace)
                .args(["cat-file", "-Z", "--batch-check=%(objectname)"])
                .stdin(Stdio::from(queries)),
            "inspect Git history for private installer inputs",
        )?;
        Ok(matches
            .split(|byte| *byte == 0)
            .any(|line| !line.is_empty() && !line.ends_with(b" missing")))
    }

    fn check_runtime_exclusion(&self, root: &File) -> io::Result<()> {
        let worktree = self.temp.path().join("ignore-test");
        fs::create_dir(&worktree)?;
        if metadata_at(root, Path::new(".gitignore"))?.is_some_and(|metadata| metadata.is_file()) {
            copy_file(root, &worktree, Path::new(".gitignore"))?;
        }
        let state = worktree.join(".current");
        fs::write(&state, [])?;
        self.require_runtime_ignore(&worktree, ".current")?;
        fs::remove_file(&state)?;
        fs::create_dir(&state)?;
        // With a trailing slash Git can match a rule for the directory's
        // children. Ask about the existing directory itself.
        self.require_runtime_ignore(&worktree, ".current")?;
        self.require_runtime_ignore(&worktree, ".current/probe")
    }

    fn require_runtime_ignore(&self, workspace: &Path, path: &str) -> io::Result<()> {
        let status = self
            .command(workspace)
            .args(["check-ignore", "--quiet", "--no-index", "--", path])
            .status()?;
        match status.code() {
            Some(0) => Ok(()),
            Some(1) => Err(io::Error::other(
                "workspace .gitignore overrides the installer exclusion of root .current",
            )),
            _ => Err(io::Error::other(
                "could not check the Git exclusion of root .current",
            )),
        }
    }

    pub(super) fn worktree_paths(&self, workspace: &Path) -> io::Result<BTreeSet<PathBuf>> {
        let mut paths = self.tracked.clone();
        let mut command = self.command(workspace);
        if let Some(path) = &self.exclude {
            let mut value = std::ffi::OsString::from("core.excludesFile=");
            value.push(path);
            command.arg("-c").arg(value);
        }
        let untracked = checked(
            command.args([
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--full-name",
            ]),
            "list workspace files using Git ignore rules",
        )?;
        for path in untracked
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            paths.insert(worktree_path(path)?);
        }
        Ok(paths)
    }
}

fn source_config_command(workspace: &Path, git: &Path) -> Command {
    // Config inspection does not run hooks, filters or credential helpers.
    // Other source operations use the synthesized repository configuration.
    let mut command = git_command();
    command
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .env_remove("GIT_CONFIG_GLOBAL");
    for name in [
        "HOME",
        "XDG_CONFIG_HOME",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .current_dir(workspace)
        .arg("--git-dir")
        .arg(git)
        .arg("--work-tree")
        .arg(workspace)
        .args(["-c", "core.fsmonitor=false", "config"]);
    command
}

fn stage_global_ignore(workspace: &Path, git: &Path, stage: &Path) -> io::Result<Option<PathBuf>> {
    let output = source_config_command(workspace, git)
        .args([
            "--includes",
            "--path",
            "--null",
            "--get",
            "core.excludesFile",
        ])
        .output()?;
    let source = if output.status.success() {
        let value = output
            .stdout
            .strip_suffix(&[0])
            .ok_or_else(|| io::Error::other("invalid Git global ignore path"))?;
        if value.is_empty() {
            return Ok(None);
        }
        workspace.join(OsStr::from_bytes(value))
    } else if output.status.code() == Some(1) {
        let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        else {
            return Ok(None);
        };
        config.join("git/ignore")
    } else {
        return Err(io::Error::other(
            "could not read the workspace Git global ignore setting",
        ));
    };
    let Some(file) = optional(
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&source),
    )?
    else {
        return Ok(None);
    };
    const MAX_IGNORE_BYTES: u64 = 1024 * 1024;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_IGNORE_BYTES {
        return Err(io::Error::other(
            "Git global ignore must be a regular file of at most 1 MiB",
        ));
    }
    let output = stage.join("ignore");
    let size = io::copy(
        &mut file.take(MAX_IGNORE_BYTES + 1),
        &mut File::create(&output)?,
    )?;
    if size > MAX_IGNORE_BYTES {
        return Err(io::Error::other("Git global ignore exceeds 1 MiB"));
    }
    Ok(Some(output))
}

fn add_runtime_exclusion(path: &Path) -> io::Result<()> {
    let exclude = path.join("info/exclude");
    fs::create_dir_all(path.join("info"))?;
    let mut rules = optional(fs::read(&exclude))?.unwrap_or_default();
    // The last matching rule in info/exclude wins.
    if rules != b"/.current\n" && !rules.ends_with(b"\n/.current\n") {
        if !rules.is_empty() && !rules.ends_with(b"\n") {
            rules.push(b'\n');
        }
        rules.extend_from_slice(b"/.current\n");
    }
    fs::write(exclude, rules)
}

fn worktree_path(path: &[u8]) -> io::Result<PathBuf> {
    let path = PathBuf::from(OsStr::from_bytes(path));
    if path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        Ok(path)
    } else {
        Err(io::Error::other(format!(
            "invalid path in Git worktree: {}",
            path.display()
        )))
    }
}

fn hex(bytes: &[u8], size: usize) -> bool {
    bytes.len() == size
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

fn copy_tree(source: &File, dest: &Path, root: &Path, omit_worktree: bool) -> io::Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let Some(metadata) = metadata_at(source, &path)? else {
            continue;
        };
        if metadata.is_dir() {
            let directory = open_directory(source, &path)?.ok_or_else(|| {
                io::Error::other("Git metadata directory changed during generation")
            })?;
            for entry in fs::read_dir(fd_path(&directory))? {
                let name = entry?.file_name();
                let bytes = name.as_bytes();
                if bytes.ends_with(b".lock")
                    || (omit_worktree
                        && path == root
                        && matches!(bytes, b"bisect" | b"rewritten" | b"worktree"))
                {
                    continue;
                }
                pending.push(path.join(name));
            }
        } else {
            copy_file(source, dest, &path)?;
        }
    }
    Ok(())
}

fn copy_file(root: &File, dest: &Path, relative: &Path) -> io::Result<()> {
    let Some(mut source) = open_regular(root, relative)? else {
        return Ok(());
    };
    let path = dest.join(relative);
    fs::create_dir_all(path.parent().expect("metadata has parent directory"))?;
    io::copy(&mut source, &mut File::create(path)?)?;
    Ok(())
}

fn read_required(root: &File, name: &str) -> io::Result<Vec<u8>> {
    read_optional(root, name)?
        .ok_or_else(|| io::Error::other(format!("required Git metadata is missing: {name}")))
}

fn read_optional(root: &File, name: &str) -> io::Result<Option<Vec<u8>>> {
    let Some(mut file) = open_regular(root, Path::new(name))? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

fn directory_pointer(parent: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let value = line(bytes);
    if value.is_empty() || value.contains(&0) {
        return Err(io::Error::other("invalid Git directory pointer"));
    }
    let path = fs::canonicalize(parent.join(OsStr::from_bytes(value)))?;
    if !path.is_dir() {
        return Err(io::Error::other(
            "Git metadata pointer must resolve to a directory",
        ));
    }
    Ok(path)
}

fn line(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn git_command() -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    command
}

fn checked(command: &mut Command, operation: &str) -> io::Result<Vec<u8>> {
    let Output {
        status,
        stdout,
        stderr,
    } = command
        .output()
        .map_err(|error| io::Error::new(error.kind(), format!("could not {operation}: {error}")))?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "could not {operation}: Git exited with {status}: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    Ok(stdout)
}
