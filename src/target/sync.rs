//! Compare live files to resolved declarations and the last complete application.
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use nix::libc;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::build::Excludes;
use crate::bundle::{MAX_ARCHIVE_ENTRIES, MAX_BUNDLE_BYTES, VerifiedBundle};
use crate::config::{self, ConfigPaths};
use crate::secrets::{self, workspace};
use crate::state::sync::Record;
use crate::state::{ManagedSnapshot, StatePaths};
use crate::sync::{Entry, Request, Status, Tree};

use super::resolve::ResolvedResource;
use super::sensitive::TargetKey;
use super::{
    DesiredKind, DesiredResource, ObservedPath, Plan, ResourceKind, SensitiveBackup, TargetUser,
    descriptor_path, observe_path, open_regular, resolve, withdrawal,
};

type Resolved = BTreeMap<PathBuf, Option<ResolvedResource>>;

pub(super) fn digest(bytes: &[u8]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(Sha256::digest(bytes).into())
}

pub(crate) struct ContentDigest(pub(crate) Zeroizing<[u8; 32]>);

impl std::fmt::Debug for ContentDigest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ContentDigest { redacted }")
    }
}

pub(crate) fn digest_reader(mut file: File) -> io::Result<Zeroizing<[u8; 32]>> {
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(Zeroizing::new(hash.finalize().into()))
}

fn digest_for(record: &Record, key: &TargetKey) -> Option<Zeroizing<[u8; 32]>> {
    match record {
        Record::File(digest) => Some(Zeroizing::new(*digest)),
        Record::Protected {
            recipient,
            ciphertext,
        } => {
            let mut digest = Zeroizing::new([0; 32]);
            let mut output = digest.as_mut_slice();
            secrets::decrypt(ciphertext.as_slice(), key.get(recipient).ok()?, &mut output).ok()?;
            output.is_empty().then_some(digest)
        }
        Record::Hidden | Record::Tree { .. } => None,
    }
}

pub(super) fn overwrites_local_changes(
    managed: Option<ResourceKind>,
    observed: &ObservedPath,
    live_digest: Option<&[u8; 32]>,
    backup: &SensitiveBackup<'_>,
) -> io::Result<bool> {
    if let Some(expected) = backup
        .baseline
        .and_then(|record| digest_for(record, backup.key))
    {
        return Ok(match observed.kind() {
            Some(ResourceKind::File) => {
                let current = match live_digest {
                    Some(digest) => Zeroizing::new(*digest),
                    None => digest_reader(open_regular(observed.lookup.as_ref().unwrap())?)?,
                };
                *expected != *current
            }
            _ => true,
        });
    }
    Ok(managed.is_some()
        && backup.fingerprint.is_some_and(|previous| {
            observed
                .metadata
                .as_ref()
                .is_none_or(|current| withdrawal::metadata_fingerprint(current) != *previous)
        }))
}

pub(crate) fn successful_records(
    bundle: &VerifiedBundle,
    plan: &Plan,
) -> io::Result<Vec<(PathBuf, Option<Record>)>> {
    let trees = tree_indexes(bundle);
    plan.resources
        .iter()
        .map(|resource| {
            let desired = &resource.desired;
            let path = &desired.path;
            let contents = match &desired.kind {
                DesiredKind::File {
                    content: Some(bytes),
                } if desired.hidden_backup => Some(
                    bundle
                        .manifest
                        .age_recipient
                        .as_deref()
                        .map(|recipient| protected_digest(bytes, recipient))
                        .transpose()?
                        .unwrap_or(Record::Hidden),
                ),
                DesiredKind::File {
                    content: Some(bytes),
                } => Some(Record::File(*digest(bytes))),
                DesiredKind::Sensitive(file) => {
                    Some(protected_digest(file.bytes(), &file.backup_recipient)?)
                }
                DesiredKind::Directory => {
                    if let Some(tree) = plan
                        .sync_declarations
                        .get(path)
                        .and_then(|origin| origin.tree)
                        .and_then(|index| trees.get(&index))
                    {
                        let observed = observe_path(path, false)?;
                        observed
                            .metadata
                            .as_ref()
                            .filter(|meta| meta.is_dir())
                            .map(|meta| Record::Tree {
                                device: meta.dev(),
                                inode: meta.ino(),
                                exclude: tree.exclude.clone(),
                            })
                    } else {
                        None
                    }
                }
                _ => None,
            };
            Ok((path.clone(), contents))
        })
        .collect()
}

fn protected_digest(bytes: &[u8], recipient: &str) -> io::Result<Record> {
    let mut ciphertext = Vec::new();
    workspace::encrypt_into(
        digest(bytes).as_slice(),
        &mut ciphertext,
        workspace::encryptor(recipient)?,
    )?;
    Ok(Record::Protected {
        recipient: recipient.to_owned(),
        ciphertext,
    })
}

fn tree_indexes(bundle: &VerifiedBundle) -> BTreeMap<usize, &Tree> {
    bundle
        .manifest
        .directory_trees
        .iter()
        .map(|tree| (tree.declaration, tree))
        .collect()
}

/// Compare files covered by this verified host bundle without writing target state.
pub fn scan(
    bundle: &VerifiedBundle,
    state: &StatePaths,
    request: &Request,
) -> io::Result<Vec<Entry>> {
    let selector = Selector::new(request.path.as_deref())?;
    let lock = state.lock_sync_read_only()?;
    let machine =
        config::load_machine(Path::new(ConfigPaths::MACHINE)).map_err(|error| match error {
            config::Error::Io(error) => error,
            other => io::Error::other(other),
        })?;
    let (snapshot, binding) = if lock.is_some() {
        (
            state.read_managed_snapshot().map_err(state_error)?,
            state.read_binding().map_err(state_error)?,
        )
    } else {
        // This host has no state yet. Another process could initialize it after
        // our check, so only consult the bundle until a lock exists.
        (ManagedSnapshot::default(), None)
    };
    config::check_target_host(
        &bundle.manifest.host,
        machine.host.as_deref(),
        binding.as_deref(),
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let key = TargetKey::default();
    let mut report = Plan::default();
    // Build only the declaration view. Full plan also reads live files outside the
    // requested path and evaluates system services and withdrawal candidates.
    let mut resolved = resolve::resources_filtered(bundle, &key, &mut report, |path, user| {
        selector.intersects(path, user)
    });
    super::environment::resources(
        bundle,
        &mut resolved,
        Some(&snapshot.withdrawals),
        &mut report,
    );
    let relevant = |issue: &&super::Issue| {
        issue.path.as_ref().is_none_or(|path| {
            !path.is_absolute()
                || selector.intersects(
                    path,
                    report
                        .sync_declarations
                        .get(path)
                        .and_then(|origin| origin.user.as_ref()),
                )
                || matches!(selector, Selector::Home(_))
                    && !report.sync_declarations.contains_key(path)
        })
    };
    if let Some(issue) = report.errors.iter().find(relevant) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            issue.to_string(),
        ));
    }
    if let Some(issue) = report
        .incomplete_reasons
        .iter()
        .filter(|issue| issue.attribute != Some("secret"))
        .find(relevant)
    {
        let kind = if report.needs_privilege() {
            io::ErrorKind::PermissionDenied
        } else {
            io::ErrorKind::InvalidData
        };
        return Err(io::Error::new(kind, issue.to_string()));
    }
    let mut entries = BTreeMap::new();
    let trees = tree_indexes(bundle);
    let mut scan = Scan {
        bundle,
        snapshot: &snapshot,
        key: &key,
        selector,
        request,
        resolved: &resolved,
        report: &report,
        consumed_bytes: 0,
        visited: 0,
        can_read_live: lock.is_some(),
    };
    for (path, origin) in &report.sync_declarations {
        let resource = match resolved.get(path) {
            Some(Some(ResolvedResource::Complete(resource))) => Some(resource),
            _ => None,
        };
        if let Some(index) = origin.content {
            let declaration = &bundle.manifest.declarations[index];
            let protected = declaration.content.as_ref().is_some_and(|content| {
                matches!(content.data, crate::bundle::BlobData::Sensitive { .. })
            });
            if scan.selector.selects(path, origin.user.as_ref()) {
                let entry = if let Some(resource) = resource {
                    scan.file(resource, index, origin.ambiguous_content)?
                } else {
                    if protected && request.secret && scan.may_read_sensitive(path) {
                        if let Some(recipient) = &bundle.manifest.age_recipient {
                            key.get(recipient)?;
                        }
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("{}: cannot resolve protected file content", path.display()),
                        ));
                    }
                    unknown(path, index, protected)
                };
                entries.insert(path.clone(), entry);
            }
        }
        if let Some(resource) = resource
            && matches!(resource.kind, DesiredKind::Directory)
            && let Some(tree) = origin.tree.and_then(|index| trees.get(&index))
            && scan.selector.intersects(path, resource.user.as_ref())
        {
            scan.tree(resource, tree, &trees, &mut entries)?;
        }
    }
    Ok(entries.into_values().collect())
}

fn state_error(error: crate::state::ReadBindingError) -> io::Error {
    let kind = if error.permission_denied() {
        io::ErrorKind::PermissionDenied
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(kind, error)
}

enum Selector<'a> {
    All,
    Absolute(&'a Path),
    Home(&'a Path),
}

impl<'a> Selector<'a> {
    fn new(path: Option<&'a Path>) -> io::Result<Self> {
        let Some(path) = path else {
            return Ok(Self::All);
        };
        if path == Path::new("/") || withdrawal::valid_path(path) {
            return Ok(Self::Absolute(path));
        }
        if let Ok(relative) = path.strip_prefix("~")
            && !relative.as_os_str().as_encoded_bytes().contains(&0)
            && relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            && relative.components().collect::<PathBuf>().as_os_str() == relative.as_os_str()
        {
            return Ok(Self::Home(relative));
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a normalized absolute or home-relative path",
        ))
    }

    fn selects(&self, path: &Path, user: Option<&TargetUser>) -> bool {
        match self {
            Self::All => true,
            Self::Absolute(wanted) => path.starts_with(wanted),
            Self::Home(wanted) => user.is_some_and(|user| {
                path.strip_prefix(&user.home)
                    .is_ok_and(|relative| relative.starts_with(wanted))
            }),
        }
    }

    fn intersects(&self, path: &Path, user: Option<&TargetUser>) -> bool {
        self.selects(path, user)
            || match self {
                Self::All => true,
                Self::Absolute(wanted) => wanted.starts_with(path),
                Self::Home(wanted) => {
                    user.is_some_and(|user| user.home.join(wanted).starts_with(path))
                }
            }
    }
}

struct Scan<'a> {
    bundle: &'a VerifiedBundle,
    snapshot: &'a ManagedSnapshot,
    key: &'a TargetKey,
    selector: Selector<'a>,
    request: &'a Request,
    resolved: &'a Resolved,
    report: &'a Plan,
    consumed_bytes: u64,
    visited: usize,
    can_read_live: bool,
}

impl Scan<'_> {
    fn baseline(&self, path: &Path) -> Option<&Record> {
        self.snapshot
            .sync_baselines
            .get(&self.bundle.manifest.workspace_id, path)
    }

    fn file(
        &mut self,
        resource: &DesiredResource,
        index: usize,
        ambiguous: bool,
    ) -> io::Result<Entry> {
        let path = &resource.path;
        let explicit_secret = resource.kind.is_sensitive();
        let previously_sensitive = self.snapshot.withdrawals.sensitive.contains_key(path)
            || self.snapshot.sync_baselines.is_protected(path);
        let hidden = explicit_secret || previously_sensitive || resource.hidden_backup;
        if !self.can_read_live || self.deleting(path) || (hidden && !self.may_read_sensitive(path))
        {
            return Ok(unknown(path, index, hidden));
        }
        let Some(expected) = resource.kind.file_contents() else {
            return Ok(unknown(path, index, hidden));
        };
        if reserved(path) || !withdrawal::valid_path(path) {
            return Ok(unknown(path, index, true));
        }
        let baseline = self
            .baseline(path)
            .and_then(|record| digest_for(record, self.key));
        let workspace = digest(expected);
        let observed = match inspect(path) {
            Ok(observed) => observed,
            Err(error)
                if hidden
                    && !self.request.secret
                    && error.kind() == io::ErrorKind::PermissionDenied =>
            {
                return Ok(unknown(path, index, true));
            }
            Err(error) => return Err(error),
        };
        let Some(observed) = observed else {
            let status = match baseline {
                _ if ambiguous => Status::Unknown,
                Some(previous) if *previous == *workspace => Status::Deleted,
                Some(_) => Status::Conflict,
                None => Status::Unknown,
            };
            return Ok(Entry {
                status,
                ..unknown(path, index, hidden)
            });
        };
        let Some((file, metadata)) = observed else {
            return Ok(unknown(path, index, hidden));
        };
        let Some(bytes) = self.read(path, file, &metadata)? else {
            return Ok(unknown(path, index, hidden));
        };
        let live = digest(&bytes);
        let mut status = classify(baseline.as_deref(), &workspace, &live);
        if ambiguous && status == Status::Target {
            status = Status::Unknown;
        }
        let secret_data = explicit_secret && self.request.secret && status == Status::Target;
        let ordinary_data = !hidden && !matches!(status, Status::Unchanged | Status::Converged);
        let data = if secret_data
            && let Some(recipient) = &self.bundle.manifest.age_recipient
            && whole_secret(self.bundle, index)
        {
            let mut ciphertext = Vec::new();
            workspace::encrypt_into(
                bytes.as_slice(),
                &mut ciphertext,
                workspace::encryptor(recipient)?,
            )?;
            Some(STANDARD.encode(ciphertext))
        } else if ordinary_data {
            Some(STANDARD.encode(bytes.as_slice()))
        } else {
            None
        };
        Ok(Entry {
            status,
            data,
            mode: (!hidden).then(|| metadata.mode() & 0o7777),
            ..unknown(path, index, hidden)
        })
    }

    fn tree(
        &mut self,
        resource: &DesiredResource,
        tree: &Tree,
        indexes: &BTreeMap<usize, &Tree>,
        entries: &mut BTreeMap<PathBuf, Entry>,
    ) -> io::Result<()> {
        let path = &resource.path;
        if !self.can_read_live
            || self.deleting(path)
            || self.snapshot.resources.get(path) != Some(&ResourceKind::Directory)
            || reserved(path)
            || !withdrawal::valid_path(path)
            || path.iter().any(|component| component == ".git")
        {
            return Ok(());
        }
        let Some(Record::Tree {
            device,
            inode,
            exclude,
        }) = self.baseline(path)
        else {
            return Ok(());
        };
        let (device, inode) = (*device, *inode);
        let rules = [
            Excludes::new(exclude).map_err(io::Error::other)?,
            Excludes::new(&tree.exclude).map_err(io::Error::other)?,
        ];
        let Some(parent) = super::open_parent(path)? else {
            return Ok(());
        };
        let Some(name) = path.file_name() else {
            return Ok(());
        };
        let root = match open_scoped(&parent, Path::new(name)) {
            Ok(root) => root,
            Err(error) if unsafe_or_missing(&error) => return Ok(()),
            Err(error) => return Err(path_error(path, error)),
        };
        let metadata = root.metadata()?;
        if !metadata.is_dir() || metadata.dev() != device || metadata.ino() != inode {
            return Ok(());
        }
        let tree_scan = TreeScan {
            resource,
            tree,
            rules,
            indexes,
        };
        self.walk(&root, Path::new(""), &tree_scan, entries)
    }

    fn walk(
        &mut self,
        directory: &File,
        prefix: &Path,
        context: &TreeScan<'_>,
        entries: &mut BTreeMap<PathBuf, Entry>,
    ) -> io::Result<()> {
        for entry in fs::read_dir(descriptor_path(directory))? {
            let entry = entry?;
            self.visited += 1;
            if self.visited > MAX_ARCHIVE_ENTRIES {
                return Err(io::Error::other(
                    "recursive target scan has too many entries",
                ));
            }
            let name = entry.file_name();
            let relative = prefix.join(&name);
            let path = context.resource.path.join(&relative);
            if reserved(&path)
                || relative.to_str().is_none()
                || reserved_name(&name)
                || self.deleting(&path)
                || !self
                    .selector
                    .intersects(&path, context.resource.user.as_ref())
                || context
                    .rules
                    .iter()
                    .any(|rule| rule.matches_or_ancestor(&relative))
            {
                continue;
            }
            let claimed = self.resolved.contains_key(&path);
            if claimed && !self.own_directory(&path, context) {
                continue;
            }
            if !claimed
                && (self.snapshot.resources.contains_key(&path)
                    || self
                        .snapshot
                        .sync_baselines
                        .has_seen(&self.bundle.manifest.workspace_id, &path)
                    || self.snapshot.withdrawals.sensitive.contains_key(&path)
                    || self.snapshot.sync_baselines.is_protected(&path))
            {
                continue;
            }
            let handle = match open_scoped(directory, Path::new(&name)) {
                Ok(handle) => handle,
                Err(error) if unsafe_or_missing(&error) => continue,
                Err(error) => return Err(path_error(&path, error)),
            };
            let metadata = handle.metadata()?;
            if metadata.is_dir() {
                self.walk(&handle, &relative, context, entries)?;
            } else if !claimed
                && metadata.is_file()
                && metadata.nlink() == 1
                && self.selector.selects(&path, context.resource.user.as_ref())
            {
                let file = File::open(descriptor_path(&handle))
                    .map_err(|error| path_error(&path, error))?;
                if let Some(bytes) = self.read(&path, file, &metadata)? {
                    entries.insert(
                        path.clone(),
                        Entry {
                            path,
                            declaration: context.tree.declaration,
                            relative: Some(relative),
                            status: Status::Added,
                            data: Some(STANDARD.encode(bytes.as_slice())),
                            mode: Some(metadata.mode() & 0o7777),
                            hidden: false,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn own_directory(&self, path: &Path, context: &TreeScan<'_>) -> bool {
        let Some(Some(ResolvedResource::Complete(resource))) = self.resolved.get(path) else {
            return false;
        };
        let Some(origin) = self.report.sync_declarations.get(path) else {
            return false;
        };
        let declarations = &self.bundle.manifest.declarations;
        let expected = &declarations[context.tree.declaration];
        let actual = &declarations[origin.declaration];
        matches!(resource.kind, DesiredKind::Directory)
            && origin.tree.is_none()
            && !context.indexes.contains_key(&origin.declaration)
            && expected.source == actual.source
            && expected.target_user == actual.target_user
            && expected
                .module_origin
                .as_ref()
                .map(|module| (&module.name, &module.user))
                == actual
                    .module_origin
                    .as_ref()
                    .map(|module| (&module.name, &module.user))
            && expected
                .feature_calls
                .iter()
                .map(|call| call.order)
                .eq(actual.feature_calls.iter().map(|call| call.order))
    }

    fn deleting(&self, path: &Path) -> bool {
        path.ancestors()
            .any(|parent| self.snapshot.deletion_intents.contains(parent))
    }

    fn may_read_sensitive(&self, path: &Path) -> bool {
        self.can_read_live && !self.snapshot.has_unfinished_apply && !self.deleting(path)
    }

    fn read(
        &mut self,
        path: &Path,
        mut file: File,
        metadata: &Metadata,
    ) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let remaining = (MAX_BUNDLE_BYTES as u64).saturating_sub(self.consumed_bytes);
        if metadata.len() > remaining {
            return Err(io::Error::other(
                "target scan exceeds the content size limit",
            ));
        }
        let mut bytes = Zeroizing::new(Vec::new());
        file.by_ref().take(remaining + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > remaining {
            return Err(io::Error::other(
                "target scan exceeds the content size limit",
            ));
        }
        self.consumed_bytes += bytes.len() as u64;
        let fingerprint = withdrawal::metadata_fingerprint(metadata);
        if withdrawal::metadata_fingerprint(&file.metadata()?) != fingerprint {
            return Ok(None);
        }
        let current = match withdrawal::observe(path) {
            Ok(current) => current,
            Err(error) if unsafe_or_missing(&error) => return Ok(None),
            Err(error) => return Err(path_error(path, error)),
        };
        Ok(current
            .filter(|entry| {
                entry.kind() == ResourceKind::File && entry.metadata_fingerprint() == fingerprint
            })
            .map(|_| bytes))
    }
}

struct TreeScan<'a> {
    resource: &'a DesiredResource,
    tree: &'a Tree,
    rules: [Excludes; 2],
    indexes: &'a BTreeMap<usize, &'a Tree>,
}

fn classify(previous: Option<&[u8; 32]>, workspace: &[u8; 32], live: &[u8; 32]) -> Status {
    match previous {
        Some(previous) if live == workspace && workspace == previous => Status::Unchanged,
        Some(_) if live == workspace => Status::Converged,
        Some(previous) if live == previous => Status::Workspace,
        Some(previous) if workspace == previous => Status::Target,
        Some(_) => Status::Conflict,
        None if live == workspace => Status::Unchanged,
        None => Status::Unknown,
    }
}

fn whole_secret(bundle: &VerifiedBundle, index: usize) -> bool {
    use crate::build::SecretFormat;
    use crate::bundle::{BlobData, BlobFragment};
    bundle.manifest.declarations[index].content.as_ref().is_some_and(|content| {
        matches!(&content.data, BlobData::Sensitive { secret_parts }
            if matches!(secret_parts.as_slice(), [BlobFragment::Secret { format: SecretFormat::Raw, .. }]))
    })
}

fn unknown(path: &Path, declaration: usize, hidden: bool) -> Entry {
    Entry {
        path: path.to_owned(),
        declaration,
        relative: None,
        status: Status::Unknown,
        data: None,
        mode: None,
        hidden,
    }
}

// None is absent. Some(None) is an unsafe or non-regular object.
fn inspect(path: &Path) -> io::Result<Option<Option<(File, Metadata)>>> {
    let parent = match super::open_parent(path) {
        Ok(Some(parent)) => parent,
        Ok(None) => return Ok(None),
        Err(error) if unsafe_or_missing(&error) => return Ok(Some(None)),
        Err(error) => return Err(path_error(path, error)),
    };
    let Some(name) = path.file_name() else {
        return Ok(Some(None));
    };
    let handle = match open_scoped(&parent, Path::new(name)) {
        Ok(handle) => handle,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) if unsafe_or_missing(&error) => return Ok(Some(None)),
        Err(error) => return Err(path_error(path, error)),
    };
    let metadata = handle.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Ok(Some(None));
    }
    let file = File::open(descriptor_path(&handle)).map_err(|error| path_error(path, error))?;
    Ok(Some(Some((file, metadata))))
}

fn open_scoped(parent: &File, name: &Path) -> io::Result<File> {
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }

    let name = std::ffi::CString::new(name.as_os_str().as_bytes())?;
    let how = OpenHow {
        flags: (libc::O_PATH | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: libc::RESOLVE_NO_XDEV | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_BENEATH,
    };
    // openat2 resolves beneath the pinned parent and rejects mount and link traversal.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            parent.as_raw_fd(),
            name.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // The syscall returned a new descriptor owned by this File.
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}

fn unsafe_or_missing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidInput
        || matches!(
            error.raw_os_error(),
            Some(libc::ELOOP | libc::EXDEV | libc::ENOTDIR | libc::ENOENT)
        )
}

fn path_error(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn reserved(path: &Path) -> bool {
    [
        "/etc/dotm/age",
        "/var/lib/dotm",
        "/var/lib/dotm-login-shells",
        "/var/lib/dotm-install",
        "/run/dotm",
    ]
    .iter()
    .any(|root| path.starts_with(root))
}

fn reserved_name(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    let mut parts = bytes.rsplitn(2, |byte| *byte == b'.');
    let suffix = parts.next().unwrap_or_default();
    let numbered_backup = !suffix.is_empty()
        && suffix.iter().all(u8::is_ascii_digit)
        && parts.next().is_some_and(|stem| stem.ends_with(b".bak"));
    bytes == b".keep"
        || bytes == b".git"
        || bytes.starts_with(b".dotm-")
        || bytes.ends_with(b".bak")
        || numbered_backup
}
