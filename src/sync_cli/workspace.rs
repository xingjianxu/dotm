use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::build::{
    self, ContentOrigin, Declaration, Evaluation, Excludes, FileData, FileFragment, Inputs,
    SecretFormat, SourceLocation, call_locations,
};
use dotm::bundle::{BlobData, BlobFragment, VerifiedBundle};
use dotm::secrets::workspace::{SecretItem, commit_ciphertext_updates, prepare_ciphertext_updates};
use dotm::sync::{Entry, Status};

use super::{PullArgs, adapter};

mod transaction;
use transaction::{Change, Expected, digest, safe_relative};

type Notes = Vec<(String, bool)>;

/// The caller holds the workspace lock, exclusively when publishing, and passes the inputs
/// used to encode the bundle.
pub(super) fn pull(
    workspace: &Path,
    bundle: &VerifiedBundle,
    inputs: &Inputs,
    entries: &[Entry],
    options: &PullArgs,
) -> io::Result<Notes> {
    let workspace = &fs::canonicalize(workspace)?;
    let root = File::open(workspace)?;
    let mut notes = vec![(String::new(), false); entries.len()];
    let mut proposals = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        match entry.status {
            Status::Workspace | Status::Unchanged | Status::Converged => continue,
            Status::Conflict => {
                notes[index] = ("both workspace and target changed".to_owned(), true);
                continue;
            }
            Status::Unknown => {
                notes[index] = ("cannot establish a safe deployed baseline".to_owned(), true);
                continue;
            }
            Status::Target | Status::Added | Status::Deleted => {}
        }
        if entry.hidden && !options.secret {
            notes[index] = (
                "protected file content is hidden. Whole raw secrets require --secret".to_owned(),
                true,
            );
            continue;
        }
        match proposal(workspace, bundle, inputs, entry, options) {
            Ok(proposal) => proposals.push((index, proposal)),
            Err(reason) => notes[index] = (reason, true),
        }
    }
    if proposals.is_empty() {
        return Ok(notes);
    }

    let hosts = host_names(workspace)?;
    let others = evaluate_others(workspace, &hosts, &bundle.manifest.host)?;
    let mut changes = BTreeMap::new();
    let mut selected: BTreeMap<PathBuf, (usize, &Change)> = BTreeMap::new();
    let mut ciphertext = BTreeMap::new();
    let mut deleted_parents = BTreeSet::new();
    for (index, proposal) in &proposals {
        let observed = transaction::inspect(&root, &proposal.path);
        if !observed.is_ok_and(|observed| observed == proposal.change.expected) {
            notes[*index] = (
                format!(
                    "{} is occupied, unsafe, or changed during pull",
                    proposal.path.display()
                ),
                true,
            );
            continue;
        }
        if matches!(proposal.usage, Usage::Source | Usage::Secret(_))
            && executable_input(workspace, &proposal.path, bundle, inputs, &others)
        {
            notes[*index] = (
                format!(
                    "{} is also a workspace input executed by Ruby",
                    proposal.path.display()
                ),
                true,
            );
            continue;
        }
        let (impacted, required) = shared_consumers(workspace, bundle, inputs, &others, proposal);
        let resource_users = if matches!(proposal.usage, Usage::Source | Usage::Secret(_)) {
            resource_consumers(
                workspace,
                &bundle.manifest.host,
                inputs,
                &others,
                &proposal.path,
            )
        } else {
            BTreeSet::new()
        };
        if !required.is_empty()
            || (proposal.change.replacement.is_none() && !resource_users.is_empty())
        {
            notes[*index] = (
                format!(
                    "cannot remove {} because it is required by {}",
                    proposal.path.display(),
                    describe_consumers(&required, &resource_users)
                ),
                true,
            );
            continue;
        }
        let mut description = proposal.description();
        let shared = !impacted.is_empty() || !resource_users.is_empty();
        if shared {
            description.push_str(&format!(
                ". Also used by {}",
                describe_consumers(&impacted, &resource_users)
            ));
            if !options.allow_shared {
                description.push_str(". Use --allow-shared to confirm");
            }
        }
        notes[*index] = (description, shared && !options.allow_shared);
        if let Some((first, other)) = selected.get(&proposal.path) {
            if *other != &proposal.change {
                for index in [*first, *index] {
                    notes[index] = (
                        format!("different changes selected for {}", proposal.path.display()),
                        true,
                    );
                }
            }
            continue;
        }
        selected.insert(proposal.path.clone(), (*index, &proposal.change));
        if let Usage::Secret(item) = &proposal.usage {
            let bytes = proposal
                .change
                .replacement
                .as_ref()
                .expect("ciphertext replacement");
            ciphertext.insert(item.clone(), bytes.clone());
        } else {
            changes.insert(
                proposal.path.clone(),
                Change {
                    expected: match &proposal.change.expected {
                        Expected::File(digest) => Expected::File(digest.clone()),
                        Expected::Missing => Expected::Missing,
                    },
                    replacement: proposal.change.replacement.clone(),
                    mode: proposal.change.mode,
                },
            );
        }
        if proposal.change.replacement.is_none() {
            deleted_parents.insert(proposal.path.parent().expect("tree file has a parent"));
        }
    }
    for (path, (index, _)) in &selected {
        if let Some((parent, (other, _))) = path
            .ancestors()
            .skip(1)
            .find_map(|parent| selected.get(parent).map(|change| (parent, change)))
        {
            let reason = format!(
                "selected workspace paths overlap: {} and {}",
                parent.display(),
                path.display()
            );
            notes[*index] = (reason.clone(), true);
            notes[*other] = (reason, true);
        }
    }
    if notes.iter().any(|(_, blocked)| *blocked) {
        return Ok(notes);
    }
    for directory in deleted_parents {
        if !transaction::has_children_after_removals(&root, directory, &changes)? {
            let marker = directory.join(".keep");
            if executable_input(workspace, &marker, bundle, inputs, &others) {
                return Err(io::Error::other(format!(
                    "{} is a workspace input executed by Ruby",
                    marker.display()
                )));
            }
            let change = changes.entry(marker).or_insert_with(|| Change {
                expected: Expected::Missing,
                replacement: None,
                mode: Some(0o644),
            });
            change.replacement = Some(Vec::new());
        }
    }
    let mut secret_updates = None;
    if !ciphertext.is_empty() {
        let recipient = bundle
            .manifest
            .age_recipient
            .as_deref()
            .ok_or_else(|| io::Error::other("missing workspace age recipient"))?;
        let updates = prepare_ciphertext_updates(workspace, recipient, &ciphertext)?;
        for update in &updates {
            let path = Path::new(&update.path);
            let before = Expected::File(digest(&update.before));
            if selected
                .get(path)
                .is_none_or(|(_, change)| change.expected != before)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{path:?} changed during pull. Retry the command"),
                ));
            }
        }
        secret_updates = Some((recipient, updates));
    }
    let check = || {
        if host_names(workspace)? != hosts
            || !inputs.matches_workspace(workspace)
            || others
                .iter()
                .any(|other| !other.inputs.matches_workspace(workspace))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "workspace changed during pull. Retry the command",
            ));
        }
        Ok(())
    };
    if options.dry_run {
        check()?;
    } else {
        transaction::commit(&root, changes, check, || {
            let Some((recipient, updates)) = secret_updates else {
                return Ok(());
            };
            commit_ciphertext_updates(workspace, recipient, updates).map_err(|(committed, error)| {
                if committed {
                    let error = io::Error::other(format!(
                        "ciphertext updates were committed to the workspace journal. Recovery did not finish. {error}"
                    ));
                    (true, error)
                } else {
                    (false, error)
                }
            })
        })?;
    }
    Ok(notes)
}

struct Proposal {
    path: PathBuf,
    change: Change,
    usage: Usage,
    selected: Consumer,
    note: Option<String>,
}

impl Proposal {
    fn description(&self) -> String {
        let verb = match (&self.change.expected, &self.change.replacement) {
            (_, None) => "remove",
            (Expected::Missing, _) => "add",
            (Expected::File(_), _) => "update",
        };
        let mut description = format!("{verb} {}", self.path.display());
        if let Some(note) = &self.note {
            description.push_str(". ");
            description.push_str(note);
        }
        description
    }
}

enum Usage {
    Source,
    Secret(SecretItem),
    ModuleCall(SourceLocation),
}

fn proposal(
    workspace: &Path,
    bundle: &VerifiedBundle,
    inputs: &Inputs,
    entry: &Entry,
    options: &PullArgs,
) -> Result<Proposal, String> {
    let manifest = &bundle.manifest;
    let declaration = manifest
        .declarations
        .get(entry.declaration)
        .ok_or("target returned an invalid declaration index")?;
    let target = target_path(declaration).ok_or("declaration has no file path")?;
    let consumer = Consumer::new(&manifest.host, declaration, target.to_owned());
    if entry.status == Status::Added {
        let relative = entry
            .relative
            .as_deref()
            .filter(|relative| safe_relative(relative))
            .ok_or("invalid path relative to the directory source")?;
        let tree = manifest
            .directory_trees
            .iter()
            .find(|tree| tree.declaration == entry.declaration)
            .ok_or("target did not select a workspace directory source")?;
        let (source, site, root_target, exclude) = inputs
            .workspace_tree(tree.declaration)
            .filter(|(_, site, root, exclude)| {
                *site == &declaration.source
                    && *root == target
                    && *exclude == tree.exclude.as_slice()
            })
            .ok_or("directory source could not be matched to its declaration")?;
        let target = join_target(root_target, relative);
        if !matches_target(&target, &entry.path)
            || entry.hidden
            || Excludes::new(exclude)?.matches_or_ancestor(relative)
            || manifest.declarations.iter().any(|other| {
                matches!(other.kind.as_str(), "file" | "directory" | "symlink")
                    && target_path(other).is_some_and(|raw| {
                        Path::new(raw) == entry.path
                            || other.target_user == declaration.target_user
                                && Path::new(raw) == Path::new(&target)
                    })
            })
        {
            return Err(
                "new file overlaps a declaration or falls outside the selected directory"
                    .to_owned(),
            );
        }
        let path = source_path(Path::new(source).join(relative))?;
        let bytes = read_bytes(entry)?;
        reject_placeholder(&path, &bytes)?;
        let mode = entry
            .mode
            .filter(|mode| *mode <= 0o7777)
            .ok_or("target did not provide a valid file mode")?;
        let repository_mode = build::tree_file_mode(mode);
        let mut modes = inputs
            .directory_modes(&site.path, site.line)
            .map(|(_, mode)| mode);
        let override_mode = modes.next().flatten();
        let note = if modes.any(|other| other != override_mode) {
            Some("check the effective directory file mode before applying".to_owned())
        } else {
            let deployed_mode = override_mode.unwrap_or(repository_mode);
            (deployed_mode != mode).then(|| {
                format!("directory rules deploy mode {deployed_mode:04o}, target has {mode:04o}")
            })
        };
        return Ok(Proposal {
            path,
            change: Change {
                expected: Expected::Missing,
                replacement: Some(bytes),
                mode: Some(repository_mode),
            },
            usage: Usage::Source,
            selected: Consumer { target, ..consumer },
            note,
        });
    }
    if declaration.kind != "file"
        || entry.relative.is_some()
        || !matches_target(target, &entry.path)
    {
        return Err("target did not select a corresponding file declaration".to_owned());
    }
    let content = declaration
        .content
        .as_ref()
        .ok_or("no file content declaration")?;
    let mut note = None;
    let (path, expected, replacement, usage) = match &content.data {
        BlobData::Plain { blob } if !entry.hidden => match &content.origin {
            ContentOrigin::Source { path } if !declaration.source.builtin => {
                let path = source_path(PathBuf::from(path))?;
                let replacement = if entry.status == Status::Deleted {
                    if !options.delete {
                        return Err(
                            "use --delete to confirm removal of a directory source file".to_owned()
                        );
                    }
                    if !is_tree_file(bundle, inputs, declaration, target, &path) {
                        return Err(
                            "remove this standalone file declaration and its source manually"
                                .to_owned(),
                        );
                    }
                    if entry.data.is_some() {
                        return Err("target returned content for a removed file".to_owned());
                    }
                    None
                } else {
                    let bytes = read_bytes(entry)?;
                    if is_tree_file(bundle, inputs, declaration, target, &path) {
                        reject_placeholder(&path, &bytes)?;
                    }
                    Some(bytes)
                };
                (path, blob.clone(), replacement, Usage::Source)
            }
            _ if entry.status == Status::Target
                && declaration.source.builtin
                && let Some(origin) = declaration.module_origin.as_deref() =>
            {
                let previous = bundle
                    .blobs
                    .get(blob)
                    .ok_or("bundle is missing file content")?;
                let edit = adapter::edit(
                    workspace,
                    &manifest.host,
                    origin,
                    previous,
                    &read_bytes(entry)?,
                )
                .map_err(|error| {
                    format!("{error}. {}", generated_input(declaration, &content.origin))
                })?;
                let call = origin
                    .calls
                    .first()
                    .ok_or("generated file has no module call")?;
                if !safe_relative(&edit.path)
                    || !call
                        .site
                        .is_workspace_file(edit.path.to_str().unwrap_or(""))
                {
                    return Err("adapter did not return the workspace module call".to_owned());
                }
                if edit.normalizes {
                    note =
                        Some("the next apply restores the generated Git config quoting".to_owned());
                }
                (
                    edit.path,
                    digest(&edit.before),
                    Some(edit.after),
                    Usage::ModuleCall(call.site.clone()),
                )
            }
            origin => return Err(generated_input(declaration, origin)),
        },
        BlobData::Sensitive { secret_parts }
            if entry.hidden && options.secret && entry.status == Status::Target =>
        {
            let [
                BlobFragment::Secret {
                    item,
                    format: SecretFormat::Raw,
                    blob,
                },
            ] = secret_parts.as_slice()
            else {
                return Err("only a whole raw secret file can be pulled".to_owned());
            };
            if !matches!(content.origin, ContentOrigin::Literal) || !item.valid() {
                return Err("only a whole raw secret file can be pulled".to_owned());
            }
            (
                PathBuf::from(item.relative_path()),
                blob.clone(),
                Some(read_bytes(entry)?),
                Usage::Secret(item.clone()),
            )
        }
        _ => return Err("target content does not match the declaration's sensitivity".to_owned()),
    };
    Ok(Proposal {
        path,
        change: Change {
            expected: Expected::File(expected),
            replacement,
            mode: None,
        },
        usage,
        selected: consumer,
        note,
    })
}

fn generated_input<C>(declaration: &Declaration<C>, origin: &ContentOrigin) -> String {
    let source = &declaration.source;
    let mut reason = format!(
        "review the generated file at {}:{}",
        source.path, source.line
    );
    if let ContentOrigin::Template { path } = origin {
        reason.push_str(&format!(" (template {path})"));
    }
    let calls = call_locations(
        &declaration.feature_calls,
        declaration.module_origin.as_deref(),
    )
    .filter(|site| !site.builtin)
    .map(|site| format!("{}:{}", site.path, site.line))
    .collect::<BTreeSet<_>>();
    if !calls.is_empty() {
        reason.push_str(&format!(
            ". Called at {}",
            calls.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    reason
}

fn read_bytes(entry: &Entry) -> Result<Vec<u8>, String> {
    STANDARD
        .decode(
            entry
                .data
                .as_deref()
                .ok_or("target did not provide file contents")?,
        )
        .map_err(|_| "target returned invalid file contents".to_owned())
}

fn source_path(path: PathBuf) -> Result<PathBuf, String> {
    if path
        .file_name()
        .is_some_and(|name| name.as_encoded_bytes().ends_with(b".age"))
    {
        return Err(format!(
            "cannot write ordinary content to age ciphertext path {}",
            path.display()
        ));
    }
    if !safe_relative(&path)
        || ["keys", "secrets", "hosts.rb", "ports.rb"]
            .iter()
            .any(|reserved| path.starts_with(reserved))
        || path
            .components()
            .any(|part| part.as_os_str().as_encoded_bytes().starts_with(b".dotm-"))
    {
        return Err(format!("unsafe workspace source {}", path.display()));
    }
    Ok(path)
}

fn reject_placeholder(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() && path.file_name().is_some_and(|name| name == ".keep") {
        return Err("an empty .keep file is a directory placeholder".to_owned());
    }
    Ok(())
}

fn target_path<C>(declaration: &Declaration<C>) -> Option<&str> {
    let value = declaration.arguments.first()?;
    value.get("value").unwrap_or(value).as_str()
}

fn matches_target(raw: &str, path: &Path) -> bool {
    path.is_absolute()
        && if let Ok(relative) = Path::new(raw).strip_prefix("~") {
            path.ends_with(relative)
        } else {
            Path::new(raw) == path
        }
}

fn join_target(root: &str, relative: &Path) -> String {
    format!("{}/{}", root.trim_end_matches('/'), relative.display())
}

fn is_tree_file<C>(
    bundle: &VerifiedBundle,
    inputs: &Inputs,
    decl: &Declaration<C>,
    target: &str,
    path: &Path,
) -> bool {
    bundle.manifest.directory_trees.iter().any(|tree| {
        let root = &bundle.manifest.declarations[tree.declaration];
        root.target_user == decl.target_user
            && inputs
                .workspace_tree(tree.declaration)
                .is_some_and(|(source, site, root, _)| {
                    site == &decl.source && is_tree_child(source, root, target, path)
                })
    })
}

fn is_tree_child(source: &str, root: &str, target: &str, path: &Path) -> bool {
    path.strip_prefix(source).is_ok_and(|relative| {
        !relative.as_os_str().is_empty()
            && Path::new(&join_target(root, relative)) == Path::new(target)
    })
}

fn host_names(workspace: &Path) -> io::Result<BTreeSet<String>> {
    let mut hosts = BTreeSet::new();
    let directory = workspace.join("hosts");
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| io::Error::other("non-UTF-8 entry in hosts/"))?;
        let kind = entry.file_type()?;
        if let Some(host) = name.strip_suffix(".rb")
            && (kind.is_file() || kind.is_symlink() && entry.path().is_file())
        {
            hosts.insert(host.to_owned());
        }
        if (kind.is_dir() || kind.is_symlink() && entry.path().is_dir())
            && entry.path().join("host.rb").is_file()
        {
            hosts.insert(name);
        }
    }
    Ok(hosts)
}

fn evaluate_others(
    workspace: &Path,
    hosts: &BTreeSet<String>,
    current: &str,
) -> io::Result<Vec<Evaluation>> {
    hosts
        .iter()
        .filter(|host| *host != current)
        .map(|host| {
            build::evaluate(workspace, host).map_err(|error| {
                io::Error::other(format!(
                    "cannot check shared sources for host {host:?}: {error}"
                ))
            })
        })
        .collect()
}

fn executable_input(
    workspace: &Path,
    path: &Path,
    bundle: &VerifiedBundle,
    inputs: &Inputs,
    others: &[Evaluation],
) -> bool {
    let ruby_entry = path.extension().is_some_and(|extension| extension == "rb")
        && (path.starts_with("modules")
            || ["hosts", "features"].iter().any(|directory| {
                path.strip_prefix(directory).is_ok_and(|relative| {
                    relative.components().count() == 1
                        || relative.file_name().is_some_and(|name| {
                            matches!(name.to_str(), Some("host.rb" | "feature.rb"))
                        })
                })
            }));
    let absolute = workspace.join(path);
    ruby_entry
        || inputs
            .ruby_files
            .iter()
            .chain(others.iter().flat_map(|e| &e.inputs.ruby_files))
            .chain(inputs.missing_paths.iter())
            .chain(others.iter().flat_map(|e| &e.inputs.missing_paths))
            .any(|input| same_workspace_file(workspace, path, &absolute, input))
        || bundle
            .manifest
            .declarations
            .iter()
            .any(|decl| is_executable_at(decl, decl.content.as_ref().map(|c| &c.origin), path))
        || others
            .iter()
            .flat_map(|e| &e.declarations)
            .any(|decl| is_executable_at(decl, decl.content.as_ref().map(|c| &c.origin), path))
}

fn is_executable_at<C>(decl: &Declaration<C>, origin: Option<&ContentOrigin>, path: &Path) -> bool {
    std::iter::once(&decl.source)
        .chain(call_locations(
            &decl.feature_calls,
            decl.module_origin.as_deref(),
        ))
        .any(|site| !site.builtin && Path::new(&site.path) == path)
        || !decl.source.builtin
            && matches!(origin, Some(ContentOrigin::Template { path: template })
            if Path::new(template) == path)
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Consumer {
    host: String,
    target: String,
    user: Option<String>,
    file: String,
    line: u64,
}

impl Consumer {
    fn new<C>(host: &str, decl: &Declaration<C>, target: String) -> Self {
        Self {
            host: host.to_owned(),
            target,
            user: decl.target_user.clone(),
            file: decl.source.path.clone(),
            line: decl.source.line,
        }
    }

    fn describe(&self) -> String {
        let user = self
            .user
            .as_ref()
            .map(|user| format!(" (user {user})"))
            .unwrap_or_default();
        format!(
            "{} {}{} ({}:{})",
            self.host, self.target, user, self.file, self.line
        )
    }
}

fn shared_consumers(
    workspace: &Path,
    bundle: &VerifiedBundle,
    inputs: &Inputs,
    others: &[Evaluation],
    proposal: &Proposal,
) -> (BTreeSet<Consumer>, BTreeSet<Consumer>) {
    let mut result = BTreeSet::new();
    let mut required = BTreeSet::new();
    let host = &bundle.manifest.host;
    let absolute = workspace.join(&proposal.path);
    for decl in &bundle.manifest.declarations {
        let content = decl.content.as_ref();
        let references = match &proposal.usage {
            Usage::Source => content.is_some_and(|content| {
                is_source(workspace, decl, &content.origin, &proposal.path, &absolute)
            }),
            Usage::Secret(item) => content.is_some_and(|content| {
                is_source(workspace, decl, &content.origin, &proposal.path, &absolute)
                    || matches!(&content.data, BlobData::Sensitive { secret_parts }
                        if secret_parts.iter().any(|part| matches!(part,
                            BlobFragment::Secret { item: used, .. } if used == item)))
            }),
            Usage::ModuleCall(call) => module_call(decl, call, &proposal.selected.target),
        };
        if references && let Some(target) = target_path(decl) {
            if proposal.change.replacement.is_none()
                && !is_tree_file(bundle, inputs, decl, target, &proposal.path)
            {
                required.insert(Consumer::new(host, decl, target.to_owned()));
            }
            result.insert(Consumer::new(host, decl, target.to_owned()));
        }
    }
    for evaluation in others {
        for decl in &evaluation.declarations {
            let content = decl.content.as_ref();
            let references = match &proposal.usage {
                Usage::Source => content.is_some_and(|content| {
                    is_source(workspace, decl, &content.origin, &proposal.path, &absolute)
                }),
                Usage::Secret(item) => content.is_some_and(|content| {
                    is_source(workspace, decl, &content.origin, &proposal.path, &absolute)
                        || matches!(&content.data, FileData::Sensitive { fragments }
                            if fragments.iter().any(|part| matches!(part,
                                FileFragment::Secret { item: used, .. } if used == item)))
                }),
                Usage::ModuleCall(call) => module_call(decl, call, &proposal.selected.target),
            };
            if references && let Some(target) = target_path(decl) {
                if proposal.change.replacement.is_none()
                    && !evaluation
                        .inputs
                        .workspace_trees()
                        .any(|(source, site, root, _)| {
                            site == &decl.source
                                && is_tree_child(source, root, target, &proposal.path)
                        })
                {
                    required.insert(Consumer::new(&evaluation.host, decl, target.to_owned()));
                }
                result.insert(Consumer::new(&evaluation.host, decl, target.to_owned()));
            }
        }
    }
    if matches!(proposal.usage, Usage::Source) && proposal.change.expected == Expected::Missing {
        add_tree_consumers(
            &mut result,
            host,
            inputs,
            &bundle.manifest.declarations,
            &proposal.path,
        );
        for evaluation in others {
            add_tree_consumers(
                &mut result,
                &evaluation.host,
                &evaluation.inputs,
                &evaluation.declarations,
                &proposal.path,
            );
        }
    }
    result.remove(&proposal.selected);
    (result, required)
}

fn describe_consumers(consumers: &BTreeSet<Consumer>, resource_users: &BTreeSet<String>) -> String {
    consumers
        .iter()
        .map(Consumer::describe)
        .chain(resource_users.iter().cloned())
        .collect::<Vec<_>>()
        .join(", ")
}

fn resource_consumers(
    workspace: &Path,
    host: &str,
    inputs: &Inputs,
    others: &[Evaluation],
    path: &Path,
) -> BTreeSet<String> {
    let absolute = &workspace.join(path);
    std::iter::once((host, inputs))
        .chain(
            others
                .iter()
                .map(|other| (other.host.as_str(), &other.inputs)),
        )
        .flat_map(|(host, inputs)| {
            inputs
                .resource_reads
                .iter()
                .filter(move |resource| same_workspace_file(workspace, path, absolute, resource))
                .map(move |resource| format!("{host} (resource {resource})"))
        })
        .collect()
}

fn add_tree_consumers<C>(
    result: &mut BTreeSet<Consumer>,
    host: &str,
    inputs: &Inputs,
    declarations: &[Declaration<C>],
    path: &Path,
) {
    for (source, location, target, exclude) in inputs.workspace_trees() {
        let Ok(relative) = path.strip_prefix(source) else {
            continue;
        };
        if relative.as_os_str().is_empty()
            || Excludes::new(exclude).is_ok_and(|rules| rules.matches_or_ancestor(relative))
        {
            continue;
        }
        for decl in declarations.iter().filter(|decl| {
            decl.kind == "directory"
                && &decl.source == location
                && target_path(decl) == Some(target)
        }) {
            result.insert(Consumer::new(host, decl, join_target(target, relative)));
        }
    }
}

fn is_source<C>(
    workspace: &Path,
    decl: &Declaration<C>,
    origin: &ContentOrigin,
    path: &Path,
    absolute: &Path,
) -> bool {
    !decl.source.builtin
        && matches!(origin, ContentOrigin::Source { path: source }
        if same_workspace_file(workspace, path, absolute, source))
}

fn same_workspace_file(
    workspace: &Path,
    relative: &Path,
    absolute: &Path,
    reference: &str,
) -> bool {
    Path::new(reference) == relative
        || fs::canonicalize(workspace.join(reference)).is_ok_and(|real| real == absolute)
}

fn module_call<C>(decl: &Declaration<C>, call: &SourceLocation, target: &str) -> bool {
    decl.kind == "file"
        && target_path(decl) == Some(target)
        && decl
            .module_origin
            .as_deref()
            .is_some_and(|origin| origin.calls.iter().any(|used| &used.site == call))
}
