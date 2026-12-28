use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::build::{self, Inputs, Resolution};

use super::{
    BundleError, EncodedBundle, VerifiedBundle, encode, fingerprint, invalid, is_sha256,
    read_verified, secrets, sha256,
};

const INDEX_VERSION: u32 = 10;
const BUNDLES_PER_HOST: usize = 5;

#[derive(Debug, Serialize, Deserialize)]
pub struct BundleInfo {
    pub host: String,
    pub path: PathBuf,
    pub sha256: String,
    pub workspace_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
}

#[derive(Debug)]
pub struct BuildOutput {
    pub info: BundleInfo,
    pub logs: Vec<u8>,
}

#[derive(Clone, Copy)]
pub enum BundleSelector<'a> {
    Digest(&'a str),
    Path(&'a Path),
}

#[derive(Debug)]
pub struct LocatedBundle {
    pub info: BundleInfo,
    pub bytes: Vec<u8>,
    pub verified: VerifiedBundle,
}

#[derive(Debug)]
pub struct BuiltBundle {
    pub bundle: LocatedBundle,
    pub logs: Vec<u8>,
}

#[derive(Debug)]
pub struct Cache {
    root: PathBuf,
    batch: Option<build::EvaluationBatch>,
}

#[derive(Deserialize, Serialize)]
struct Index {
    version: u32,
    entries: Vec<IndexEntry>,
    #[serde(default)]
    pending_prune: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
struct IndexEntry {
    sha256: String,
    workspace_id: String,
    host: String,
    workspace_fingerprint: String,
    inputs: Inputs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution: Option<Resolution>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    secret_paths: BTreeSet<String>,
}

impl Cache {
    pub fn at(root: PathBuf) -> Self {
        Self { root, batch: None }
    }

    /// Share installed resources for this command's cache misses only. A cache
    /// hit still skips staging, and publication still rechecks live inputs.
    pub fn for_batch(mut self) -> Self {
        self.batch = Some(build::EvaluationBatch::default());
        self
    }

    pub fn from_environment() -> io::Result<Self> {
        let base = match env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(
                env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "XDG_CACHE_HOME and HOME are unset")
                    })?,
            )
            .join(".cache"),
        };
        Ok(Self::at(base.join("dotm/bundles")))
    }

    /// Produce a package for the current workspace and logical host, reusing a valid cached package.
    pub fn build(&self, workspace: &Path, host: &str) -> Result<BuildOutput, BundleError> {
        self.build_with(
            workspace,
            host,
            |bundle, logs| BuildOutput {
                info: bundle.info,
                logs,
            },
            |output, _bytes| Ok(output),
        )
    }

    pub fn build_located(&self, workspace: &Path, host: &str) -> Result<BuiltBundle, BundleError> {
        self.build_with(
            workspace,
            host,
            |bundle, logs| BuiltBundle { bundle, logs },
            |BuildOutput { info, logs }, bytes| {
                let verified = read_verified(&bytes, &info.sha256)?;
                Ok(BuiltBundle {
                    bundle: LocatedBundle {
                        info,
                        bytes,
                        verified,
                    },
                    logs,
                })
            },
        )
    }

    fn build_with<T>(
        &self,
        workspace: &Path,
        host: &str,
        reuse: impl FnOnce(LocatedBundle, Vec<u8>) -> T,
        finish: impl FnOnce(BuildOutput, Vec<u8>) -> Result<T, BundleError>,
    ) -> Result<T, BundleError> {
        let workspace = fs::canonicalize(workspace)?;
        let _reader = lock_workspace_reader(&workspace)?;
        let workspace_id = workspace_id(&workspace);
        {
            let _lock = self.lock()?;
            let mut index = self.read_index()?;
            for entry in index.entries.iter().rev() {
                if entry.is_current(&workspace, &workspace_id, host) {
                    let path = self.bundle_path(&entry.sha256);
                    if let Ok(bytes) = fs::read(&path)
                        && let Ok(located) = entry.locate(path, bytes)
                        && located.verified.manifest.is_current_format()
                    {
                        let mut logs = Vec::new();
                        self.retry_prune(&mut index, &mut logs);
                        return Ok(reuse(located, logs));
                    }
                }
            }
        }

        let evaluation = match &self.batch {
            Some(batch) => batch.evaluate(&workspace, host),
            None => build::evaluate(&workspace, host),
        }
        .map_err(BundleError::Build)?;
        let EncodedBundle {
            manifest,
            resolution,
            bytes,
            inputs,
            mut logs,
        } = encode(evaluation, &workspace, &workspace_id)?;
        let entry = IndexEntry {
            secret_paths: manifest
                .secret_items()
                .map(|item| item.name.clone())
                .collect(),
            sha256: sha256(&bytes),
            workspace_id,
            host: manifest.host,
            workspace_fingerprint: manifest.workspace_fingerprint,
            inputs,
            resolution,
        };
        let _lock = self.lock()?;
        if !entry.matches_workspace(&workspace) {
            return Err(BundleError::WorkspaceChanged(host.to_owned()));
        }
        let mut index = self.read_index()?;
        let info = entry.info(self.bundle_path(&entry.sha256));
        write_atomic(&info.path, &bytes)?;
        index.entries.retain(|old| old.sha256 != entry.sha256);
        index.pending_prune.remove(&entry.sha256);
        index.entries.push(entry);
        index.expire(host);
        self.write_index(&index)?;
        self.retry_prune(&mut index, &mut logs);
        finish(BuildOutput { info, logs }, bytes)
    }

    /// Find an explicitly selected artifact that still represents this workspace and host.
    /// A missing or stale index entry is a cache miss and requires a fresh evaluation.
    pub fn find_current(
        &self,
        workspace: &Path,
        host: &str,
        selector: BundleSelector<'_>,
    ) -> Result<Option<LocatedBundle>, BundleError> {
        let workspace = fs::canonicalize(workspace)?;
        let _reader = lock_workspace_reader(&workspace)?;
        let workspace_id = workspace_id(&workspace);
        let _lock = self.lock()?;
        let index = self.read_index()?;
        let (digest, path, bytes) = match selector {
            BundleSelector::Digest(digest) if is_sha256(digest) => {
                (digest.to_owned(), self.bundle_path(digest), None)
            }
            BundleSelector::Digest(_) => return Err(invalid("invalid cache lookup SHA-256")),
            BundleSelector::Path(path) => match fs::read(path) {
                Ok(bytes) => (sha256(&bytes), path.to_path_buf(), Some(bytes)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            },
        };
        let Some(entry) = index.entries.iter().find(|entry| entry.sha256 == digest) else {
            return Ok(None);
        };
        if !entry.is_current(&workspace, &workspace_id, host) {
            return Ok(None);
        }
        let bytes = match bytes {
            Some(bytes) => bytes,
            None => match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            },
        };
        let located = entry.locate(path, bytes)?;
        Ok(located
            .verified
            .manifest
            .is_current_format()
            .then_some(located))
    }

    /// Report the latest indexed artifact for this workspace and host without
    /// locking or modifying the cache, reading package contents, or hashing inputs.
    pub fn latest_cached_digest(&self, workspace: &Path, host: &str) -> io::Result<Option<String>> {
        let workspace_id = workspace_id(&fs::canonicalize(workspace)?);
        let index = self.read_index()?;
        for entry in index.entries.into_iter().rev() {
            if entry.host == host && entry.workspace_id == workspace_id {
                match fs::symlink_metadata(self.bundle_path(&entry.sha256)) {
                    Ok(metadata) if metadata.is_file() => return Ok(Some(entry.sha256)),
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(None)
    }

    fn bundle_path(&self, sha256: &str) -> PathBuf {
        self.root.join(format!("{sha256}.tar.zst"))
    }

    fn read_index(&self) -> io::Result<Index> {
        match fs::read(self.root.join("index.json")) {
            Ok(data) => Ok(serde_json::from_slice::<Index>(&data)
                .map(Index::upgrade)
                .unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Index::default()),
            Err(error) => Err(error),
        }
    }

    fn write_index(&self, index: &Index) -> io::Result<()> {
        let data = serde_json::to_vec(index).map_err(io::Error::other)?;
        write_atomic(&self.root.join("index.json"), &data)
    }

    fn retry_prune(&self, index: &mut Index, logs: &mut Vec<u8>) {
        // Keep pending work on disk until cleanup completes. Missing files are already pruned.
        let pending = index.pending_prune.len();
        index.pending_prune.retain(|digest| {
            let path = self.bundle_path(digest);
            match remove_expired(&path) {
                Ok(()) => false,
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => {
                    logs.extend_from_slice(
                        format!(
                            "dotm: cannot prune cached package {}: {error}\n",
                            path.display()
                        )
                        .as_bytes(),
                    );
                    true
                }
            }
        });
        if index.pending_prune.len() != pending
            && let Err(error) = self.write_index(index)
        {
            logs.extend_from_slice(
                format!("dotm: cannot save cache cleanup results: {error}\n").as_bytes(),
            );
        }
    }

    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.root)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("index.lock"))?;
        file.lock()?;
        Ok(file)
    }
}

impl Default for Index {
    fn default() -> Self {
        Self {
            version: INDEX_VERSION,
            entries: Vec::new(),
            pending_prune: BTreeSet::new(),
        }
    }
}

impl Index {
    fn upgrade(mut self) -> Self {
        if (2..INDEX_VERSION).contains(&self.version) {
            // Old indices may contain packages whose secret inputs were resolved by name.
            // Rebuild entries while retaining responsibility for cached files.
            self.pending_prune
                .extend(self.entries.drain(..).map(|entry| entry.sha256));
            self.pending_prune.retain(|digest| is_sha256(digest));
            self.version = INDEX_VERSION;
        }
        if self.version == INDEX_VERSION
            && self.entries.iter().all(|entry| {
                is_sha256(&entry.sha256) && !self.pending_prune.contains(&entry.sha256)
            })
            && self.pending_prune.iter().all(|digest| is_sha256(digest))
        {
            self
        } else {
            Self::default()
        }
    }

    fn expire(&mut self, host: &str) {
        let mut remaining = self
            .entries
            .iter()
            .filter(|entry| entry.host == host)
            .count();
        self.entries.retain(|entry| {
            if entry.host == host && remaining > BUNDLES_PER_HOST {
                self.pending_prune.insert(entry.sha256.clone());
                remaining -= 1;
                return false;
            }
            true
        });
    }
}

impl IndexEntry {
    fn info(&self, path: PathBuf) -> BundleInfo {
        BundleInfo {
            host: self.host.clone(),
            path,
            sha256: self.sha256.clone(),
            workspace_fingerprint: self.workspace_fingerprint.clone(),
            resolution: self.resolution.clone(),
        }
    }

    fn is_current(&self, workspace: &Path, workspace_id: &str, host: &str) -> bool {
        self.workspace_id == workspace_id
            && self.host == host
            && self.inputs.reusable
            && self.matches_workspace(workspace)
    }

    fn matches_workspace(&self, workspace: &Path) -> bool {
        let public_key = secrets::PUBLIC_KEY;
        let public_key_matches = if self.inputs.read_files.contains_key(public_key) {
            secrets::is_regular_input(workspace, public_key)
        } else {
            self.inputs
                .missing_paths
                .iter()
                .any(|path| path == public_key)
        };
        public_key_matches
            && self.secret_paths.iter().all(|path| {
                self.inputs.read_files.contains_key(path)
                    && secrets::is_regular_input(workspace, path)
            })
            && self.inputs.matches_workspace(workspace)
    }

    fn locate(&self, path: PathBuf, bytes: Vec<u8>) -> Result<LocatedBundle, BundleError> {
        let verified = read_verified(&bytes, &self.sha256)?;
        let manifest = &verified.manifest;
        if manifest.workspace_id != self.workspace_id
            || manifest.workspace_fingerprint != self.workspace_fingerprint
            || manifest.host != self.host
            || manifest.directory_trees.len() != self.inputs.workspace_directory_sources().count()
            || manifest
                .secret_items()
                .map(|item| &item.name)
                .collect::<BTreeSet<_>>()
                != self.secret_paths.iter().collect::<BTreeSet<_>>()
            || manifest.target_platform != self.resolution.as_ref().map(|entry| entry.platform)
            || manifest.workspace_fingerprint
                != fingerprint(&self.inputs, manifest, self.resolution.as_ref())?
        {
            return Err(invalid("manifest does not match cache index"));
        }
        Ok(LocatedBundle {
            info: self.info(path),
            bytes,
            verified,
        })
    }
}

fn remove_expired(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_file() {
        fs::remove_file(path)
    } else {
        Err(io::Error::other("cache path is not a regular file"))
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().expect("cache path has a parent directory");
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

/// Diff and pull previews must not publish a previous writer's journal.
pub fn lock_workspace_preview(workspace: &Path) -> io::Result<File> {
    let file = File::open(workspace)?;
    file.lock_shared()?;
    if crate::secrets::workspace::recovery_pending(workspace)? {
        return Err(io::Error::other(
            "pending workspace secret transaction. Run dotm build to recover before previewing",
        ));
    }
    Ok(file)
}

/// Hold a shared workspace lock throughout evaluation so import can publish files atomically.
/// Acquire this lock before taking the cache index lock.
pub fn lock_workspace_reader(workspace: &Path) -> io::Result<File> {
    let file = File::open(workspace)?;
    loop {
        file.lock_shared()?;
        if !crate::secrets::workspace::recovery_pending(workspace)? {
            return Ok(file);
        }
        file.unlock()?;
        file.lock()?;
        crate::secrets::workspace::recover(workspace)?;
        file.unlock()?;
    }
}

fn workspace_id(workspace: &Path) -> String {
    sha256(workspace.as_os_str().as_encoded_bytes())
}
