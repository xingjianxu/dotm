use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, open, openat};
use nix::sys::stat::Mode;
use nix::sys::statvfs::{FsFlags, fstatvfs};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::bundle::{DirectoryIdentity, DisksConfig, DisksDirectory, DisksPartition};
use crate::target::{Difference, Plan, Source, resolve};

use super::{Entry, EntryKind, invalid, mount};

pub(super) const INSTALL_PROOF: &str = "/run/dotm-install-mounts.json";
const MAX_INSTALL_PROOF: u64 = 8 * 1024 * 1024;
const DIRECTORY_FLAGS: OFlag = OFlag::O_PATH
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiskDirectoryTask {
    pub(crate) disk: String,
    pub(crate) partition: String,
    pub(crate) mountpoint: String,
    pub(crate) filesystem: String,
    pub(crate) subvol: Option<String>,
    pub(crate) partuuid: Option<String>,
    pub(crate) directories: Vec<DisksDirectory>,
}

#[derive(Debug, Default)]
pub(crate) struct DirectoryPlan {
    pub(crate) reports: Vec<DirectoryReport>,
    pub(crate) pending: Vec<DiskDirectoryTask>,
    ready: Vec<Ready>,
    installing: bool,
}

#[derive(Debug)]
struct Ready {
    task: DiskDirectoryTask,
    uuid: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct DirectoryReport {
    pub(crate) path: PathBuf,
    mountpoint: String,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<DirectoryIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<DirectoryIdentity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diff: Vec<Difference>,
}

impl DirectoryReport {
    fn new(task: &DiskDirectoryTask, directory: &DisksDirectory, status: &'static str) -> Self {
        Self {
            path: directory_path(&task.mountpoint, &directory.path),
            mountpoint: task.mountpoint.clone(),
            status,
            mode: directory.mode,
            owner: directory.owner.clone(),
            group: directory.group.clone(),
            diff: Vec::new(),
        }
    }
}

fn directory_path(mountpoint: &str, relative: &str) -> PathBuf {
    if relative == "." {
        PathBuf::from(mountpoint)
    } else {
        Path::new(mountpoint).join(relative)
    }
}

#[derive(Deserialize)]
struct Mounts {
    filesystems: Vec<Mounted>,
}

#[derive(Deserialize)]
struct Mounted {
    target: String,
    uuid: Option<String>,
    fstype: String,
    fsroot: String,
    id: u64,
}

impl Mounts {
    fn read(installing: bool) -> io::Result<Self> {
        // During installation, the minimal chroot /dev does not expose block devices.
        // The outer installer captured UUIDs from the same mount namespace before chroot.
        let fields = if installing {
            "TARGET,FSTYPE,FSROOT,ID"
        } else {
            "TARGET,UUID,FSTYPE,FSROOT,ID"
        };
        let output = mount::findmnt()
            .args(["--kernel", "--list", "--json", "--output", fields])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cannot inspect mounted filesystems for disk directories: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Self::parse(&output.stdout)
    }

    fn install_proof() -> io::Result<Self> {
        let flags = OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let file: File = open(INSTALL_PROOF, flags, Mode::empty())?.into();
        let stat = file.metadata()?;
        if !stat.is_file() || stat.uid() != 0 || stat.mode() & 0o022 != 0 {
            return Err(invalid("invalid installation mount proof"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_INSTALL_PROOF + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_INSTALL_PROOF {
            return Err(invalid("installation mount proof is too large"));
        }
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> io::Result<Self> {
        serde_json::from_slice(bytes)
            .map_err(|error| invalid(format!("invalid findmnt directory report: {error}")))
    }

    fn open(
        &self,
        task: &DiskDirectoryTask,
        uuid: &str,
        install_proof: Option<&Self>,
    ) -> io::Result<Option<MountedRoot>> {
        let mut entries = self
            .filesystems
            .iter()
            .filter(|entry| entry.target == task.mountpoint);
        let Some(entry) = entries.next() else {
            return Ok(None);
        };
        let expected_fsroot = task
            .subvol
            .as_ref()
            .map_or_else(|| "/".to_owned(), |subvol| format!("/{subvol}"));
        let identity = install_proof.map_or(Some(entry), |proof| {
            proof.filesystems.iter().find(|item| item.id == entry.id)
        });
        if entries.next().is_some()
            || entry.fstype != task.filesystem
            || entry.fsroot != expected_fsroot
            || !identity.is_some_and(|proof| {
                proof.fstype == entry.fstype
                    && proof.fsroot == entry.fsroot
                    && proof
                        .uuid
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(uuid))
            })
        {
            return Err(invalid(format!(
                "{} is mounted from a different filesystem or subvolume",
                task.mountpoint
            )));
        }
        let path = Path::new(&task.mountpoint);
        let root = if path == Path::new("/") {
            open(path, DIRECTORY_FLAGS, Mode::empty())?.into()
        } else {
            let parent = crate::target::open_parent(path)?
                .ok_or_else(|| invalid(format!("mount path {} disappeared", task.mountpoint)))?;
            open_dir(&parent, path.file_name().expect("normalized mountpoint"))?
        };
        if mount_id(&root)? != entry.id {
            return Err(invalid(format!(
                "{} changed mounts during directory verification",
                task.mountpoint
            )));
        }
        Ok(Some(MountedRoot { root, id: entry.id }))
    }
}

struct MountedRoot {
    root: File,
    id: u64,
}

impl MountedRoot {
    fn is_read_only(&self) -> io::Result<bool> {
        Ok(fstatvfs(&self.root)?.flags().contains(FsFlags::ST_RDONLY))
    }

    fn directory(&self, path: &str, create: bool) -> io::Result<Option<File>> {
        let mut directory = self.root.try_clone()?;
        if path == "." {
            return Ok(Some(directory));
        }
        // The package/state validators admit only normalized relative paths. Check
        // again before traversing a path read from the persistent queue.
        if !valid_relative_directory(path) {
            return Err(invalid(format!("invalid disk directory path {path:?}")));
        }
        for part in Path::new(path).components() {
            let Component::Normal(name) = part else {
                return Err(invalid(format!("invalid disk directory path {path:?}")));
            };
            directory = match open_dir(&directory, name) {
                Ok(opened) => opened,
                Err(error) if error.kind() == io::ErrorKind::NotFound && !create => {
                    return Ok(None);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    crate::apply::create_disk_directory(&directory, name, |staged| {
                        self.check_mount(staged)
                    })?
                }
                Err(error) => return Err(error),
            };
            self.check_mount(&directory)?;
        }
        Ok(Some(directory))
    }

    fn check_mount(&self, directory: &File) -> io::Result<()> {
        if mount_id(directory)? == self.id {
            Ok(())
        } else {
            Err(invalid("disk directory path crosses another mount point"))
        }
    }
}

fn valid_relative_directory(path: &str) -> bool {
    path == "."
        || (!path.chars().any(char::is_control)
            && path.split('/').all(|part| !matches!(part, "" | "." | "..")))
}

fn open_dir(parent: &File, name: &std::ffi::OsStr) -> io::Result<File> {
    match openat(parent, name, DIRECTORY_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(fd.into()),
        Err(Errno::ELOOP | Errno::ENOTDIR) => Err(invalid(
            "path contains a symbolic link or an object other than a directory",
        )),
        Err(error) => Err(error.into()),
    }
}

fn mount_id(file: &File) -> io::Result<u64> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    info.lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
        .ok_or_else(|| invalid("directory descriptor has no kernel mount ID"))
}

#[derive(Default)]
struct Attributes {
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
}

fn identities(
    directory: &DisksDirectory,
    mut handle: impl FnMut(&'static str, resolve::AttributeError) -> io::Result<()>,
) -> io::Result<Attributes> {
    let mut attrs = Attributes {
        mode: directory.mode,
        ..Attributes::default()
    };
    for (identity, attr, parse, set) in [
        (
            directory.owner.as_ref(),
            "owner",
            resolve::owner as fn(&Value) -> Result<u32, resolve::AttributeError>,
            &mut attrs.uid,
        ),
        (
            directory.group.as_ref(),
            "group",
            resolve::group,
            &mut attrs.gid,
        ),
    ] {
        if let Some(identity) = identity {
            let value = match identity {
                DirectoryIdentity::Name(name) => json!(name),
                DirectoryIdentity::Id(id) => json!(id),
            };
            match parse(&value) {
                Ok(id) => *set = Some(id),
                Err(error) => handle(attr, error)?,
            }
        }
    }
    Ok(attrs)
}

fn identity_error(error: resolve::AttributeError) -> io::Error {
    match error {
        resolve::AttributeError::Invalid(message) => invalid(message),
        resolve::AttributeError::Missing(name) => io::Error::new(
            io::ErrorKind::NotFound,
            format!("account or group {name:?} does not exist"),
        ),
        resolve::AttributeError::Unavailable(message, error) => {
            io::Error::new(io::Error::from(error).kind(), format!("{message}: {error}"))
        }
    }
}

fn differences(existing: Option<&File>, attrs: &Attributes) -> io::Result<Vec<Difference>> {
    let metadata = existing.map(File::metadata).transpose()?;
    let mut changes = Vec::new();
    let (mode, uid, gid) = if metadata.is_none() {
        changes.push(Difference {
            attribute: "type",
            before: Value::Null,
            after: json!("directory"),
        });
        (
            Some(attrs.mode.unwrap_or(0o755)),
            Some(attrs.uid.unwrap_or(0)),
            Some(attrs.gid.unwrap_or(0)),
        )
    } else {
        (attrs.mode, attrs.uid, attrs.gid)
    };
    changes.extend(crate::target::attribute_differences(
        metadata.as_ref(),
        mode,
        uid,
        gid,
    ));
    Ok(changes)
}

impl DirectoryPlan {
    pub(super) fn from_layout(
        config: &DisksConfig,
        expected: &[Entry],
        installing: bool,
    ) -> io::Result<Self> {
        let mut plan = Self {
            installing,
            ..Self::default()
        };
        let entries: BTreeMap<_, _> = expected
            .iter()
            .filter(|entry| entry.managed.kind == EntryKind::Mount)
            .map(|entry| (entry.target.as_str(), entry))
            .collect();
        for disk in &config.disks {
            for partition in &disk.partitions {
                for mount in &partition.mounts {
                    if mount.directories.is_empty() {
                        continue;
                    }
                    let mountpoint = mount.path.as_deref().ok_or_else(|| {
                        invalid("disk directories require a filesystem mountpoint")
                    })?;
                    let entry = entries
                        .get(mountpoint)
                        .ok_or_else(|| invalid(format!("missing mount entry for {mountpoint}")))?;
                    let task = DiskDirectoryTask {
                        disk: disk.name.clone(),
                        partition: partition.name.clone(),
                        mountpoint: mountpoint.to_owned(),
                        filesystem: partition.fs.clone(),
                        subvol: mount.subvol.clone(),
                        partuuid: entry.device.partuuid.clone(),
                        directories: mount.directories.clone(),
                    };
                    if installing && entry.device.uuid.is_empty() {
                        if task.partuuid.is_none() {
                            return Err(invalid(format!(
                                "deferred mount {mountpoint} lacks a PARTUUID"
                            )));
                        }
                        plan.pending.push(task);
                    } else {
                        plan.ready.push(Ready {
                            task,
                            uuid: entry.device.uuid.clone(),
                        });
                    }
                }
            }
        }
        Ok(plan)
    }

    fn tasks(&self) -> impl Iterator<Item = &DiskDirectoryTask> {
        self.ready
            .iter()
            .map(|ready| &ready.task)
            .chain(&self.pending)
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.tasks().flat_map(|task| {
            task.directories
                .iter()
                .map(|dir| directory_path(&task.mountpoint, &dir.path))
        })
    }

    pub(super) fn check_other_mounts(
        &self,
        external_mountpoints: &[String],
        unit_names: &BTreeSet<String>,
    ) -> io::Result<()> {
        for task in self.tasks() {
            let base = Path::new(&task.mountpoint);
            for directory in &task.directories {
                let path = directory_path(&task.mountpoint, &directory.path);
                for parent in path.ancestors().take_while(|part| *part != base) {
                    let ancestor = parent.to_str().expect("normalized UTF-8 disk directory");
                    let unit = crate::build::systemd_path_escape(ancestor);
                    if external_mountpoints
                        .iter()
                        .any(|external| external == ancestor)
                        || unit_names.contains(&format!("{unit}.mount"))
                        || unit_names.contains(&format!("{unit}.automount"))
                    {
                        return Err(invalid(format!(
                            "disk directory {} would cross mount point {ancestor}",
                            path.display()
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn inspect(
        &mut self,
        starts: &BTreeSet<&str>,
        remounts: &BTreeSet<&str>,
        source: &Source,
        report: &mut Plan,
    ) -> io::Result<()> {
        let mut reports = Vec::new();
        if !self.ready.is_empty() {
            let mounts = Mounts::read(self.installing)?;
            let proof = self.installing.then(Mounts::install_proof).transpose()?;
            for ready in &self.ready {
                let root = mounts.open(&ready.task, &ready.uuid, proof.as_ref())?;
                if root.is_none() && !starts.contains(ready.task.mountpoint.as_str()) {
                    return Err(invalid(format!(
                        "mount {} before applying its directory declarations",
                        ready.task.mountpoint
                    )));
                }
                let read_only = root
                    .as_ref()
                    .map(MountedRoot::is_read_only)
                    .transpose()?
                    .unwrap_or(false);
                for directory in &ready.task.directories {
                    let mut row = DirectoryReport::new(&ready.task, directory, "mount_pending");
                    let (attrs, deferred) = plan_identities(directory, &row.path, source, report)?;
                    if let Some(root) = &root {
                        let existing =
                            path_result(&row.path, root.directory(&directory.path, false))?;
                        row.diff = path_result(&row.path, differences(existing.as_ref(), &attrs))?;
                        row.status = if deferred {
                            "identity_pending"
                        } else {
                            "change"
                        };
                        if row.diff.is_empty() && !deferred {
                            continue;
                        }
                        if read_only {
                            if !remounts.contains(ready.task.mountpoint.as_str()) {
                                return Err(invalid(format!(
                                    "{}: the mounted filesystem at {} is read-only",
                                    row.path.display(),
                                    ready.task.mountpoint
                                )));
                            }
                            row.status = "remount_pending";
                        }
                    }
                    reports.push(row);
                }
            }
        }
        for task in &self.pending {
            for directory in &task.directories {
                let row = DirectoryReport::new(task, directory, "first_boot_pending");
                plan_identities(directory, &row.path, source, report)?;
                reports.push(row);
            }
        }
        self.reports = reports;
        Ok(())
    }

    pub(crate) fn apply(&mut self) -> io::Result<()> {
        let mut reports = Vec::new();
        if !self.ready.is_empty() {
            let mounts = Mounts::read(self.installing)?;
            let proof = self.installing.then(Mounts::install_proof).transpose()?;
            for ready in &self.ready {
                apply_task(ready, &mounts, proof.as_ref(), &mut reports)?;
            }
        }
        reports.extend(
            self.reports
                .drain(..)
                .filter(|row| row.status == "first_boot_pending"),
        );
        self.reports = reports;
        Ok(())
    }
}

fn path_result<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn plan_identities(
    directory: &DisksDirectory,
    path: &Path,
    source: &Source,
    report: &mut Plan,
) -> io::Result<(Attributes, bool)> {
    let mut deferred = false;
    let attrs = identities(directory, |attribute, error| {
        if let resolve::AttributeError::Missing(name) = error {
            deferred = true;
            resolve::missing_account(report, path, attribute, &name, source.clone());
            return Ok(());
        }
        Err(identity_error(error))
    });
    path_result(path, attrs).map(|attrs| (attrs, deferred))
}

fn apply_task(
    ready: &Ready,
    mounts: &Mounts,
    proof: Option<&Mounts>,
    reports: &mut Vec<DirectoryReport>,
) -> io::Result<()> {
    let task = &ready.task;
    let root = mounts.open(task, &ready.uuid, proof)?.ok_or_else(|| {
        invalid(format!(
            "the verified filesystem is no longer mounted at {}",
            task.mountpoint
        ))
    })?;
    let read_only = root.is_read_only()?;
    let mut directories: Vec<_> = task.directories.iter().collect();
    directories.sort_unstable_by(|a, b| {
        let count = |path: &str| {
            if path == "." {
                0
            } else {
                path.split('/').count()
            }
        };
        (count(&a.path), &a.path).cmp(&(count(&b.path), &b.path))
    });
    // Resolve all names before changing this filesystem. A failed operation can
    // still leave earlier directories in place. Each retry rechecks from disk.
    let attributes = directories
        .iter()
        .map(|directory| {
            let path = directory_path(&task.mountpoint, &directory.path);
            path_result(
                &path,
                identities(directory, |_, error| Err(identity_error(error))),
            )
        })
        .collect::<io::Result<Vec<_>>>()?;
    for (directory, attrs) in directories.into_iter().zip(attributes) {
        let mut row = DirectoryReport::new(task, directory, "applied");
        let existing = path_result(&row.path, root.directory(&directory.path, false))?;
        row.diff = path_result(&row.path, differences(existing.as_ref(), &attrs))?;
        if row.diff.is_empty() {
            continue;
        }
        if read_only {
            return Err(invalid(format!(
                "{}: the mounted filesystem at {} is read-only",
                row.path.display(),
                task.mountpoint
            )));
        }
        let handle = match existing {
            Some(handle) => handle,
            None => path_result(&row.path, root.directory(&directory.path, true))?
                .expect("directory creation returned no descriptor"),
        };
        path_result(
            &row.path,
            crate::apply::set_directory_attributes(&handle, attrs.mode, attrs.uid, attrs.gid),
        )?;
        reports.push(row);
    }
    Ok(())
}

pub(crate) fn apply_pending_disk_directories(
    host: &str,
    tasks: &[DiskDirectoryTask],
) -> io::Result<()> {
    if tasks.is_empty() {
        return Ok(());
    }
    let binding = super::binding::read_binding(host)?.ok_or_else(|| {
        invalid("cannot initialize deferred disk directories without the installation binding")
    })?;
    let mounts = Mounts::read(false)?;
    let mut reports = Vec::new();
    for task in tasks {
        if !task
            .mountpoint
            .strip_prefix('/')
            .is_some_and(|path| path != "." && valid_relative_directory(path))
        {
            return Err(invalid(format!(
                "invalid deferred mountpoint {:?}",
                task.mountpoint
            )));
        }
        if !matches!(task.filesystem.as_str(), "ext4" | "xfs" | "btrfs")
            || task.directories.is_empty()
            || task.directories.iter().any(|directory| {
                !valid_relative_directory(&directory.path)
                    || directory.mode.is_some_and(|mode| mode > 0o7777)
            })
        {
            return Err(invalid(format!(
                "invalid deferred directory configuration at {}",
                task.mountpoint
            )));
        }
        let bound = binding
            .partition(&task.disk, &task.partition)
            .filter(|entry| entry.fs == task.filesystem && entry.partuuid == task.partuuid)
            .filter(|entry| entry.partuuid.is_some())
            .ok_or_else(|| {
                invalid(format!(
                    "the installation binding changed for {}",
                    task.mountpoint
                ))
            })?;
        let partition = DisksPartition {
            name: task.partition.clone(),
            fs: task.filesystem.clone(),
            label: None,
            fslabel: None,
            mounts: Vec::new(),
        };
        let device =
            super::binding::resolve(&task.disk, &partition, Some(bound), &super::LiveProbe)?;
        super::binding::verify_partuuid(
            &device,
            bound.partuuid.as_deref().expect("checked PARTUUID"),
        )?;
        let ready = Ready {
            task: task.clone(),
            uuid: device.uuid,
        };
        apply_task(&ready, &mounts, None, &mut reports)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn mounted_root(path: &Path) -> MountedRoot {
        let root = open(path, DIRECTORY_FLAGS, Mode::empty()).unwrap().into();
        let id = mount_id(&root).unwrap();
        MountedRoot { root, id }
    }

    #[test]
    fn directory_preview_stays_within_the_verified_mount() {
        let temp = tempfile::tempdir().unwrap();
        let root = mounted_root(temp.path());
        symlink("/", temp.path().join("outside")).unwrap();
        assert!(root.directory("missing/child", false).unwrap().is_none());
        assert!(!temp.path().join("missing").exists());
        for path in ["outside", "outside/tmp", "../outside", "/tmp"] {
            assert_eq!(
                root.directory(path, false).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{path}"
            );
        }
        let filesystem_root = mounted_root(Path::new("/"));
        let other_mount = filesystem_root.directory("proc", false).unwrap_err();
        assert!(other_mount.to_string().contains("crosses another mount"));
    }

    #[test]
    fn installation_proof_matches_the_kernel_mount_id_and_uuid() {
        let root = mounted_root(Path::new("/"));
        let record = |id, target: &str, uuid| Mounted {
            id,
            target: target.to_owned(),
            uuid,
            fstype: "ext4".into(),
            fsroot: "/".into(),
        };
        let task = DiskDirectoryTask {
            disk: "local".into(),
            partition: "data".into(),
            mountpoint: "/".into(),
            filesystem: "ext4".into(),
            subvol: None,
            partuuid: None,
            directories: Vec::new(),
        };
        let mounts = Mounts {
            filesystems: vec![record(root.id, "/", None)],
        };
        let uuid = "61bab7e6-bb21-4a3e-bdd0-a955fc3a694d";
        let proof = |id| Mounts {
            filesystems: vec![record(id, "/mnt", Some(uuid.into()))],
        };
        assert!(
            mounts
                .open(&task, uuid, Some(&proof(root.id)))
                .unwrap()
                .is_some()
        );
        assert!(mounts.open(&task, uuid, Some(&proof(root.id + 1))).is_err());
        assert!(
            mounts
                .open(&task, "another-uuid", Some(&proof(root.id)))
                .is_err()
        );
    }
}
