//! Private wire format shared by the diff/pull initiator and target.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub path: Option<PathBuf>,
    pub secret: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tree {
    /// Index of the expanded directory root in the verified manifest.
    pub declaration: usize,
    pub exclude: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unchanged,
    Workspace,
    Target,
    Converged,
    Conflict,
    Unknown,
    Added,
    Deleted,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub path: PathBuf,
    /// Winning content declaration, or the directory root for additions.
    pub declaration: usize,
    /// Relative to the tree root, only for additions.
    pub relative: Option<PathBuf>,
    pub status: Status,
    /// Base64 of ordinary content or of age ciphertext, never secret plaintext.
    pub data: Option<String>,
    pub mode: Option<u32>,
    pub hidden: bool,
}
