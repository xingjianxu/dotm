use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::bundle::sha256;
use crate::resources;
use crate::secrets::workspace::SecretItem;

mod builtin;
mod excludes;
mod resolution;
mod tree;
pub use excludes::{Excludes, scope_exclude};
pub use resolution::Resolution;
pub use tree::{TREE_DIRECTORY_MODE, legacy_tree_error, legacy_tree_path, tree_file_mode};

// Ruby compiles repeated -e arguments as one script. This keeps __FILE__
// stable for input tracking and avoids a single oversized command argument.
// Definitions precede the entry point, which invokes Evaluation after setup.
const RUBY_API: &[&str] = &[
    "src/build/prelude.rb",
    "src/build/content.rb",
    "src/build/dsl_version.rb",
    "src/build/arch.rb",
    "src/build/resolution.rb",
    "src/build/sysctl.rb",
    "src/build/secret_path.rb",
    "src/build/validator.rb",
    "src/build/ports.rb",
    "src/build/modules.rb",
    "src/build/queries.rb",
    "src/build/networks/address.rb",
    "src/build/networks/topology.rb",
    "src/build/networks/registry.rb",
    "src/build/networks/dsl.rb",
    "src/build/networks/dns_dhcp.rb",
    "src/build/networks/interfaces.rb",
    "src/build/networks/overlays.rb",
    "src/build/networks/firewall.rb",
    "src/build/networks/policies.rb",
    "src/build/networks/validator.rb",
    "src/build/networks/backends/networkmanager.rb",
    "src/build/networks/backends/pppoe.rb",
    "src/build/networks/backends/easytier.rb",
    "src/build/networks/backends/dnsmasq.rb",
    "src/build/networks/backends/ddns_go.rb",
    "src/build/networks/backends/sysctl.rb",
    "src/build/networks/backends/nftables.rb",
    "src/build/networks/backends/dae.rb",
    "src/build/networks/compiler.rb",
    "src/build/evaluation.rb",
    "src/build/systemd.rb",
    "src/install_cli/boot_declaration.rb",
    "src/build/context.rb",
    "src/build/accounts.rb",
    "src/build/login.rb",
    "src/build/web.rb",
    "src/build/tasks.rb",
    "src/build/parameters.rb",
    "src/build/systemd_resources.rb",
    "src/disk_cli/declarations.rb",
    "src/disk_cli/layout.rb",
    "src/disk_cli/source.rb",
    "src/build/evaluate.rb",
];

fn read_ruby_api() -> io::Result<(Vec<String>, String)> {
    let mut digest = Sha256::new();
    let mut sources = Vec::with_capacity(RUBY_API.len());
    for path in RUBY_API {
        let source = resources::read_text(path)?;
        digest.update((source.len() as u64).to_le_bytes());
        digest.update(source.as_bytes());
        sources.push(source);
    }
    Ok((sources, format!("{:x}", digest.finalize())))
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Evaluation {
    pub host: String,
    pub(crate) default_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    pub declarations: Vec<Declaration>,
    #[serde(default)]
    pub ports: Vec<PortEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub networks: Option<Value>,
    #[serde(default)]
    pub active_features: Vec<String>,
    #[serde(default, skip_serializing)]
    pub workspace_module_entries: Vec<String>,
    #[serde(default, skip_serializing)]
    pub workspace_includes: Vec<String>,
    pub inputs: Inputs,
    #[serde(default, skip_serializing)]
    pub(crate) install_connections: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing)]
    pub(crate) install_rust: Option<Vec<Value>>,
    #[serde(skip)]
    pub logs: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PortEntry {
    pub name: String,
    pub status: PortStatus,
    pub value: PortValue,
    pub shared: bool,
    pub source: SourceLocation,
    pub claims: Vec<SourceLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortStatus {
    Active,
    Fixed,
    Reserved,
    Defined,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PortValue {
    Single { port: u16 },
    List { ports: Vec<u16> },
    Range { start: u16, end: u16 },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Declaration<C = FileContent> {
    pub kind: String,
    pub arguments: Vec<Value>,
    // Ruby priority modifiers appear as {"$dotm": "default" | "force", "value": ...}.
    pub attributes: BTreeMap<String, Value>,
    pub target_user: Option<String>,
    pub source: SourceLocation,
    pub feature_calls: Vec<FeatureCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_origin: Option<Box<ModuleOrigin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<C>,
}

pub fn call_locations<'a>(
    feature_calls: &'a [FeatureCall],
    module_origin: Option<&'a ModuleOrigin>,
) -> impl Iterator<Item = &'a SourceLocation> {
    feature_calls
        .iter()
        .map(|call| &call.site)
        .chain(module_origin.into_iter().flat_map(|origin| {
            origin
                .calls
                .iter()
                .flat_map(|call| {
                    std::iter::once(&call.site)
                        .chain(call.feature_calls.iter().map(|feature| &feature.site))
                })
                .chain(&origin.ancestor_calls)
        }))
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SourceLocation {
    pub path: String,
    pub line: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub builtin: bool,
}

impl SourceLocation {
    pub fn is_workspace_file(&self, path: &str) -> bool {
        !self.builtin && self.path == path
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FeatureCall {
    pub name: String,
    pub site: SourceLocation,
    // A unique, increasing index in this host's depth-first expansion.
    pub order: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModuleOrigin {
    pub name: String,
    pub user: Option<String>,
    pub calls: Vec<ModuleCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestor_calls: Vec<SourceLocation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub module_ancestors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feature_ancestors: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModuleCall {
    pub site: SourceLocation,
    pub feature_calls: Vec<FeatureCall>,
    pub parent: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Inputs {
    // Paths are relative to the workspace. Values are SHA-256 of the bytes read.
    pub read_files: BTreeMap<String, String>,
    /// Ruby and ERB inputs must never be replaced with raw target bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ruby_files: Vec<String>,
    /// Files also consumed as data by a generated declaration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_reads: Vec<String>,
    /// Inputs whose symbolic links must keep resolving inside the workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workspace_resource_reads: Vec<String>,
    pub missing_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ruby_api_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    builtin_definitions: BTreeMap<String, Option<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    trees: Vec<tree::TreeInput>,
    // Known Ruby input operations outside the DSL prevent reuse without evaluation.
    pub reusable: bool,
}

impl Inputs {
    /// Verify the bytes and absences used by the current evaluation.
    pub fn matches_workspace(&self, workspace: &Path) -> bool {
        if !self.workspace_resource_reads.is_empty() {
            let Ok(root) = fs::canonicalize(workspace) else {
                return false;
            };
            if !self.workspace_resource_reads.iter().all(|path| {
                relative_path(path)
                    && fs::canonicalize(root.join(path))
                        .is_ok_and(|resolved| resolved != root && resolved.starts_with(&root))
            }) {
                return false;
            }
        }
        let untracked_catalog = (!self.read_files.contains_key("ports.rb")
            && !self.missing_paths.iter().any(|path| path == "ports.rb"))
        .then_some("ports.rb");
        self.read_files.iter().all(|(path, digest)| {
            relative_path(path)
                && fs::metadata(workspace.join(path)).is_ok_and(|meta| meta.is_file())
                && fs::read(workspace.join(path)).is_ok_and(|bytes| sha256(&bytes) == *digest)
        }) && self
            .missing_paths
            .iter()
            .map(String::as_str)
            .chain(untracked_catalog)
            .all(|path| {
                relative_path(path)
                    && fs::symlink_metadata(workspace.join(path))
                        .is_err_and(|error| missing(&error))
            })
            && self.ruby_api_sha256.as_ref().is_some_and(|expected| {
                read_ruby_api().is_ok_and(|(_, digest)| digest == *expected)
            })
            && builtin::matches(&self.builtin_definitions)
            && self.trees.iter().all(|tree| tree.matches(workspace))
    }
}

pub(crate) fn relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

pub(crate) fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

#[derive(Debug, Deserialize, Serialize)]
pub struct FileContent {
    #[serde(flatten)]
    pub data: FileData,
    pub origin: ContentOrigin,
    pub priority: Priority,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum FileData {
    Plain {
        #[serde(with = "base64_bytes")]
        bytes: Vec<u8>,
    },
    Sensitive {
        fragments: Vec<FileFragment>,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretFormat {
    #[default]
    Raw,
    JsonString,
    TomlString,
    UrlUserinfo,
    NmPsk,
    PppWord,
}

impl SecretFormat {
    pub fn is_raw(&self) -> bool {
        matches!(self, Self::Raw)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileFragment {
    Literal {
        #[serde(with = "base64_bytes")]
        bytes: Vec<u8>,
    },
    Secret {
        item: SecretItem,
        source: SourceLocation,
        #[serde(default, skip_serializing_if = "SecretFormat::is_raw")]
        format: SecretFormat,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentOrigin {
    Literal,
    Source { path: String },
    Template { path: String },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Default,
    Normal,
    Force,
}

#[derive(Debug)]
pub struct BuildError {
    pub kind: BuildErrorKind,
    pub logs: Vec<u8>,
    host: String,
    diagnostic: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildErrorKind {
    MissingHostEntry,
    DuplicateHostEntry,
    InvalidHostName,
    Io,
    Ruby,
    SecretAuthorization,
}

impl BuildError {
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            BuildErrorKind::Io => 1,
            BuildErrorKind::SecretAuthorization => 4,
            _ => 2,
        }
    }

    pub(crate) fn with_diagnostic(
        kind: BuildErrorKind,
        host: String,
        diagnostic: String,
        logs: Vec<u8>,
    ) -> Self {
        Self {
            kind,
            host,
            diagnostic,
            logs,
        }
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "host {:?}: {}", self.host, self.diagnostic)
    }
}

impl std::error::Error for BuildError {}

#[derive(Debug)]
pub struct HostEntry {
    pub path: String,
    missing_alternate: String,
}

pub(crate) fn valid_host_name(host: &str) -> bool {
    !host.is_empty() && !matches!(host, "." | "..") && !host.contains(['/', '\0'])
}

/// Check that both built-in collections contain readable entry files.
pub fn check_builtin_assets() -> io::Result<()> {
    builtin::check_assets()
}

/// Find the selected host's entry without starting Ruby or reading its code.
pub fn find_host_entry(workspace: &Path, host: &str) -> Result<HostEntry, BuildError> {
    find_entry(workspace, host, "hosts", "host")
}

#[derive(Debug, Default)]
pub struct DiscoveredHosts {
    pub hosts: Vec<String>,
    pub conflicts: Vec<HostEntryConflict>,
    pub invalid: Vec<InvalidHostEntry>,
    pub ignored: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct HostEntryConflict {
    pub host: String,
    pub flat: PathBuf,
    pub nested: PathBuf,
}

#[derive(Debug)]
pub struct InvalidHostEntry {
    pub host: String,
    pub path: PathBuf,
    pub error: io::Error,
}

/// Find the logical hosts represented by the two supported entry layouts.
pub fn discover_hosts(workspace: &Path) -> io::Result<DiscoveredHosts> {
    let directory = workspace.join("hosts");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DiscoveredHosts::default());
        }
        Err(error) => return Err(error),
    };
    let mut candidates = BTreeSet::new();
    let mut discovered = DiscoveredHosts::default();
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name();
        let relative = Path::new("hosts").join(&file_name);
        let is_dir = match fs::metadata(entry.path()) {
            Ok(metadata) => metadata.is_dir(),
            // Preserve a flat entry even if its symlink target is missing.
            // An unreadable directory without a host entry name is not a host.
            Err(_) if file_name.as_encoded_bytes().ends_with(b".rb") => false,
            Err(error) if missing(&error) => {
                discovered.ignored.push(relative);
                continue;
            }
            Err(error) => return Err(error),
        };
        let host = file_name.to_str().and_then(|name| {
            if is_dir {
                Some(name)
            } else {
                name.strip_suffix(".rb")
            }
        });
        if let Some(host) = host.filter(|host| valid_host_name(host)) {
            candidates.insert(host.to_owned());
        } else {
            discovered.ignored.push(relative);
        }
    }
    for host in candidates {
        match find_host_entry(workspace, &host) {
            Ok(entry) => {
                let path = PathBuf::from(entry.path);
                let error = match fs::metadata(workspace.join(&path)) {
                    Ok(metadata) if metadata.is_file() => {
                        discovered.hosts.push(host);
                        continue;
                    }
                    Ok(_) => io::Error::new(io::ErrorKind::InvalidData, "主机入口不是普通文件"),
                    Err(error) => error,
                };
                discovered
                    .invalid
                    .push(InvalidHostEntry { host, path, error });
            }
            Err(error) if error.kind == BuildErrorKind::DuplicateHostEntry => {
                discovered.conflicts.push(HostEntryConflict {
                    flat: PathBuf::from(format!("hosts/{host}.rb")),
                    nested: PathBuf::from(format!("hosts/{host}/host.rb")),
                    host,
                });
            }
            Err(error) if error.kind == BuildErrorKind::Io => {
                return Err(io::Error::other(error));
            }
            _ => discovered.ignored.push(Path::new("hosts").join(host)),
        }
    }
    discovered.ignored.sort_unstable();
    Ok(discovered)
}

pub fn find_feature_entry(workspace: &Path, feature: &str) -> Result<HostEntry, BuildError> {
    find_entry(workspace, feature, "features", "feature")
}

pub fn find_module_entry(workspace: &Path, name: &str) -> Result<HostEntry, BuildError> {
    find_entry(workspace, name, "modules", "module")
}

fn valid_module_name(name: &str) -> bool {
    !name.starts_with('@')
        && name.split('/').next() != Some("builtin")
        && name.split('/').all(valid_host_name)
}

fn find_entry(
    workspace: &Path,
    host: &str,
    collection: &str,
    kind: &str,
) -> Result<HostEntry, BuildError> {
    let error = |kind, diagnostic| BuildError {
        kind,
        host: host.to_owned(),
        diagnostic,
        logs: Vec::new(),
    };
    let valid = if kind == "module" {
        valid_module_name(host)
    } else {
        valid_host_name(host)
    };
    if !valid {
        return Err(error(
            BuildErrorKind::InvalidHostName,
            format!("invalid logical {kind} name"),
        ));
    }

    let flat = format!("{collection}/{host}.rb");
    let nested = format!("{collection}/{host}/{kind}.rb");
    let exists = |path: &str| match fs::symlink_metadata(workspace.join(path)) {
        Ok(_) => Ok(true),
        Err(cause) if missing(&cause) => Ok(false),
        Err(cause) => Err(error(
            BuildErrorKind::Io,
            format!("cannot check {path}: {cause}"),
        )),
    };

    if kind == "module" {
        for (index, _) in host.match_indices('/') {
            let parent = &host[..index];
            for entry in [
                format!("{collection}/{parent}.rb"),
                format!("{collection}/{parent}/module.rb"),
            ] {
                if exists(&entry)? {
                    return Err(error(
                        BuildErrorKind::InvalidHostName,
                        format!("module {host:?} is inside the module at {entry}"),
                    ));
                }
            }
        }
    }

    match (exists(&flat)?, exists(&nested)?) {
        (true, false) => Ok(HostEntry {
            path: flat,
            missing_alternate: nested,
        }),
        (false, true) => Ok(HostEntry {
            path: nested,
            missing_alternate: flat,
        }),
        (false, false) => Err(error(
            BuildErrorKind::MissingHostEntry,
            format!("no {kind} entry; checked {flat} and {nested}"),
        )),
        (true, true) => Err(error(
            BuildErrorKind::DuplicateHostEntry,
            format!("two {kind} entries: {flat} and {nested}"),
        )),
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RubyResponse {
    Success { evaluation: Box<Evaluation> },
    Error { diagnostic: String },
}

/// Start system Ruby in the workspace with gem and Bundler options disabled.
pub fn ruby_command(workspace: &Path) -> Command {
    let mut ruby = Command::new("ruby");
    ruby.current_dir(workspace)
        .arg("--disable-gems")
        .env_remove("RUBYOPT")
        .env_remove("GEM_HOME")
        .env_remove("GEM_PATH");
    for (key, _) in env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"BUNDLE_") {
            ruby.env_remove(key);
        }
    }
    ruby
}

/// Escape a canonical absolute path for use as a systemd unit name stem.
pub fn systemd_path_escape(path: &str) -> String {
    use std::fmt::Write as _;

    if path == "/" {
        return "-".to_owned();
    }

    let mut name = String::new();
    for (index, byte) in path.trim_start_matches('/').bytes().enumerate() {
        match byte {
            b'/' => name.push('-'),
            b'.' if index == 0 => name.push_str("\\x2e"),
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'.' | b':' => {
                name.push(char::from(byte));
            }
            _ => write!(name, "\\x{byte:02x}").expect("writing a string"),
        }
    }
    name
}

/// One invocation may inspect several hosts concurrently. Only the installed
/// declarations are shared, never the Ruby process, workspace data or inputs.
#[derive(Debug, Default)]
pub struct EvaluationBatch {
    runtime: OnceLock<io::Result<Runtime>>,
}

#[derive(Debug)]
struct Runtime {
    builtin: Option<builtin::Snapshot>,
    api: Vec<String>,
    digest: String,
}

impl Runtime {
    fn load() -> io::Result<Self> {
        let builtin = builtin::stage().map_err(|cause| {
            io::Error::new(
                cause.kind(),
                format!("could not prepare built-in resources: {cause}"),
            )
        })?;
        let (api, digest) = read_ruby_api()?;
        Ok(Self {
            builtin,
            api,
            digest,
        })
    }
}

impl EvaluationBatch {
    pub fn evaluate(&self, workspace: &Path, host: &str) -> Result<Evaluation, BuildError> {
        let entry = find_host_entry(workspace, host)?;
        evaluate_entry(self, workspace, host, entry, "build", None)
    }
}

/// Run the shipped declaration API in a fresh system Ruby process for one host.
pub fn evaluate(workspace: &Path, host: &str) -> Result<Evaluation, BuildError> {
    EvaluationBatch::default().evaluate(workspace, host)
}

/// Inspect declarations without reading ordinary companion source files.
pub fn evaluate_for_import(workspace: &Path, host: &str) -> Result<Evaluation, BuildError> {
    let entry = find_host_entry(workspace, host)?;
    evaluate_entry(
        &EvaluationBatch::default(),
        workspace,
        host,
        entry,
        "import",
        None,
    )
}

/// Inspect a feature that is not enabled by a source host. Its required
/// parameters can only be supplied by a real host invocation.
pub fn evaluate_feature(
    workspace: &Path,
    host: &str,
    feature: &str,
    user: &str,
    host_resolution: Option<&Resolution>,
) -> Result<Evaluation, BuildError> {
    let entry = find_feature_entry(workspace, feature)?;
    let dsl = host_resolution.map_or(1, |resolution| resolution.dsl);
    evaluate_entry(
        &EvaluationBatch::default(),
        workspace,
        host,
        entry,
        "import",
        Some((feature, user, dsl)),
    )
}

pub(crate) fn evaluate_installation(
    workspace: &Path,
    host: &str,
) -> Result<Evaluation, BuildError> {
    let entry = find_host_entry(workspace, host)?;
    evaluate_entry(
        &EvaluationBatch::default(),
        workspace,
        host,
        entry,
        "install",
        None,
    )
}

fn evaluate_entry(
    batch: &EvaluationBatch,
    workspace: &Path,
    host: &str,
    entry: HostEntry,
    mode: &str,
    feature: Option<(&str, &str, u32)>,
) -> Result<Evaluation, BuildError> {
    let inspecting = mode == "import";
    let error = |kind, diagnostic, logs| BuildError {
        kind,
        host: host.to_owned(),
        diagnostic,
        logs,
    };
    let runtime = batch
        .runtime
        .get_or_init(Runtime::load)
        .as_ref()
        .map_err(|cause| error(BuildErrorKind::Io, cause.to_string(), Vec::new()))?;
    let builtin_root = runtime.builtin.as_ref().map(builtin::Snapshot::path);
    let mut ruby = ruby_command(workspace);
    // The prelude sets the source encoding. Also set Ruby's IO encoding so
    // non-ASCII workspace paths and host names work under the C locale.
    ruby.arg("--encoding=UTF-8:UTF-8");
    for source in &runtime.api {
        ruby.arg("-e").arg(source);
    }
    ruby.args(["--", host, &entry.path, &entry.missing_alternate, mode]);
    ruby.arg(builtin_root.unwrap_or_else(|| Path::new("")));
    if let Some((name, user, dsl)) = feature {
        ruby.args([name, user]).arg(dsl.to_string());
    }

    let output = ruby.output().map_err(|cause| {
        error(
            BuildErrorKind::Io,
            format!(
                "could not start system Ruby 3.2+ in {}: {cause}",
                workspace.display()
            ),
            Vec::new(),
        )
    })?;

    match serde_json::from_slice(&output.stdout) {
        Ok(RubyResponse::Success { mut evaluation }) if output.status.success() => {
            if let Err(cause) = tree::expand(&mut evaluation, workspace, builtin_root, inspecting) {
                return Err(error(
                    BuildErrorKind::Ruby,
                    cause.to_string(),
                    output.stderr,
                ));
            }
            evaluation.inputs.ruby_api_sha256 = Some(runtime.digest.clone());
            evaluation.inputs.reusable &= !inspecting;
            evaluation.logs = output.stderr;
            Ok(*evaluation)
        }
        Ok(RubyResponse::Error { diagnostic }) => {
            Err(error(BuildErrorKind::Ruby, diagnostic, output.stderr))
        }
        Ok(RubyResponse::Success { .. }) => Err(error(
            BuildErrorKind::Ruby,
            format!("Ruby exited with {}", output.status),
            output.stderr,
        )),
        Err(cause) => Err(error(
            BuildErrorKind::Ruby,
            format!(
                "Ruby returned no valid evaluation ({}): {cause}",
                output.status
            ),
            output.stderr,
        )),
    }
}

mod base64_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(deserializer)?)
            .map_err(de::Error::custom)
    }
}
