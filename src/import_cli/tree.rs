use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use dotm::build::{ContentOrigin, Declaration, DirectoryMetadata, Evaluation};

use super::managed::{self, Copy, Managed, Resource, StaticDeclaration, Target, TreeWrites};
use super::source::{self, Entry, EntryKind};
use super::{Error, Owner, Plan, destination, generated_at};

/// The declaration target may be an ancestor of the imported path (e.g. importing one file).
pub(super) struct TreeSource {
    root: PathBuf,
    source: PathBuf,
    metadata: PathBuf,
    line: Option<u64>,
}

fn sidecar(source: &Path) -> PathBuf {
    let mut name = source.as_os_str().to_owned();
    name.push(".dotm-tree.json");
    name.into()
}

fn relative_name(directory: &Path, value: &str) -> Result<PathBuf, Error> {
    destination::declared_source(directory, value).ok_or_else(|| {
        Error::conflict(format!(
            "{value:?}: expected a static companion path inside {}",
            directory.display()
        ))
    })
}

fn conflict(path: &Path) -> Error {
    Error::conflict(format!(
        "{}: source name collision. Choose another name with --as",
        path.display()
    ))
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl Plan<'_> {
    fn destination_includes(&self, evaluation: &Evaluation, decl: &Declaration) -> bool {
        decl.source.path == self.entry
            || match self.owner {
                Some(Owner::Host(name)) => evaluation.host == name,
                Some(Owner::Feature(name)) => {
                    decl.feature_calls.iter().any(|call| call.name == name)
                }
                None => false,
            }
    }

    pub(super) fn check_external_tree_target(
        &self,
        target: &Target,
        path: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        for evaluation in evaluations {
            for (_, _, site) in evaluation
                .inputs
                .directory_sources()
                .filter(|(_, _, site)| site.path != self.entry)
            {
                if evaluation.declarations.iter().any(|decl| {
                    decl.source.path == site.path
                        && decl.source.line == site.line
                        && self.destination_includes(evaluation, decl)
                        && self.matches(decl, target, path)
                }) {
                    return Err(Error::conflict(format!(
                        "{}:{}: recursive declaration already owns {}; select its Ruby file to update it",
                        site.path, site.line, target.path
                    )));
                }
            }
        }
        Ok(())
    }

    pub(super) fn check_tree_overlap(
        &self,
        output: &Path,
        selected: Option<(&str, u64)>,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        let check = |file: &str, line: u64, source: &Path, meta: &Path| {
            if selected != Some((file, line))
                && (overlaps(output, source) || overlaps(output, meta))
            {
                return Err(Error::conflict(format!(
                    "{}: source name collision with recursive declaration {file}:{line}",
                    output.display()
                )));
            }
            Ok(())
        };
        for (src, meta, site) in evaluations
            .iter()
            .flat_map(|eval| eval.inputs.directory_sources())
        {
            check(&site.path, site.line, Path::new(src), Path::new(meta))?;
        }
        // Unreferenced split files are inspected without a host evaluation.
        for decl in self
            .managed
            .declarations
            .iter()
            .filter(|d| d.kind == "directory")
        {
            if let Some(source) = decl.source.as_deref() {
                let source = self.resources.join(relative_name(self.resources, source)?);
                let meta = match decl.metadata.as_deref() {
                    Some(path) => self.resources.join(relative_name(self.resources, path)?),
                    None => sidecar(&source),
                };
                check(self.entry, decl.line as u64, &source, &meta)?;
            }
        }
        Ok(())
    }

    pub(super) fn find_tree(&self, path: &Path) -> Result<Option<TreeSource>, Error> {
        let mut selected = None;
        for decl in self.managed.declarations.iter().filter(|d| d.recursive) {
            for root in path.ancestors() {
                let target = self.resolve_target(root)?;
                if decl.path.is_some() && !self.match_static(decl, &target, root) {
                    continue;
                }
                if decl.conditional || decl.source.is_none() || selected.is_some() {
                    return Err(Error::conflict(format!(
                        "{}:{}: ambiguous recursive declaration for {}",
                        self.entry,
                        decl.line,
                        path.display()
                    )));
                }
                let source = relative_name(
                    self.resources,
                    decl.source.as_deref().expect("directory source"),
                )?;
                let metadata = match decl.metadata.as_deref() {
                    Some(name) => relative_name(self.resources, name)?,
                    None => sidecar(&source),
                };
                selected = Some(TreeSource {
                    root: root.to_owned(),
                    source,
                    metadata,
                    line: Some(decl.line as u64),
                });
                break;
            }
        }
        Ok(selected)
    }

    pub(super) fn prepare_tree(
        &mut self,
        workspace: &Path,
        input: &Path,
        basename: &Path,
        selected: Option<TreeSource>,
        evaluations: &[Evaluation],
    ) -> Result<TreeWrites, Error> {
        let tree = selected.unwrap_or_else(|| TreeSource {
            root: input.to_owned(),
            source: basename.to_owned(),
            metadata: sidecar(basename),
            line: None,
        });
        self.check_name(&tree.source)?;
        self.check_name(&tree.metadata)?;
        let directory = self.resources.join(&tree.source);
        let metadata_path = self.resources.join(&tree.metadata);
        if overlaps(&directory, &metadata_path) || overlaps(&directory, Path::new(self.entry)) {
            return Err(conflict(&directory));
        }
        let root_target = self.resolve_target(&tree.root)?;
        let site = tree.line.map(|line| (self.entry, line));
        if site.is_none() {
            self.check_external_tree_target(&root_target, &tree.root, evaluations)?;
        }
        self.check_tree_overlap(&directory, site, evaluations)?;
        self.check_tree_overlap(&metadata_path, site, evaluations)?;
        self.check_companion(&directory, site, &root_target, &tree.root, evaluations)?;
        self.check_companion(&metadata_path, site, &root_target, &tree.root, evaluations)?;
        for path in [&directory, &metadata_path] {
            let path = workspace.join(path);
            managed::ensure_parents(workspace, path.parent().expect("companion parent"), false)?;
        }
        let dir_meta = managed::metadata(&workspace.join(&directory))?;
        if dir_meta.as_ref().is_some_and(|m| !m.is_dir()) {
            return Err(conflict(&directory));
        }
        let previous_metadata = match managed::metadata(&workspace.join(&metadata_path))? {
            Some(meta) if tree.line.is_some() && meta.is_file() => {
                Some(fs::read(workspace.join(&metadata_path))?)
            }
            Some(_) => return Err(conflict(&metadata_path)),
            None => None,
        };
        let mut metadata = if let Some(bytes) = &previous_metadata {
            let data: DirectoryMetadata = serde_json::from_slice(bytes)
                .map_err(|err| Error::conflict(format!("{}: {err}", metadata_path.display())))?;
            data.validate()
                .map_err(|err| Error::conflict(format!("{}: {err}", metadata_path.display())))?;
            data
        } else {
            DirectoryMetadata {
                version: 1,
                directories: BTreeMap::new(),
                files: BTreeMap::new(),
                links: BTreeSet::new(),
                excluded: BTreeSet::new(),
            }
        };
        let mut external = BTreeMap::new();
        if previous_metadata.is_none() && dir_meta.is_some() {
            record_tree(&workspace.join(&directory), Path::new(""), &mut metadata)?;
            // Legacy directory imports have individual Ruby declarations. Only
            // adopt a pre-existing directory if every asset belongs to one.
            if tree.line.is_none() {
                if !metadata.links.is_empty() || metadata.files.is_empty() {
                    return Err(conflict(&directory));
                }
                let mut parents = BTreeSet::new();
                for name in metadata.files.keys() {
                    let relative = Path::new(name);
                    let path = tree.root.join(relative);
                    let target = self.resolve_target(&path)?;
                    let expected = directory.join(relative);
                    let existing = self.tree_match(
                        workspace,
                        &path,
                        &target,
                        None,
                        evaluations,
                        &mut external,
                    )?;
                    if existing.and_then(|entry| entry.companion).as_ref() != Some(&expected) {
                        return Err(conflict(&expected));
                    }
                    parents.extend(relative.ancestors().skip(1));
                    metadata.excluded.insert(name.clone());
                }
                if let Some(other) = metadata
                    .directories
                    .keys()
                    .find(|name| !parents.contains(Path::new(name)))
                {
                    return Err(conflict(&directory.join(other)));
                }
            }
        }
        let base = input.strip_prefix(&tree.root).expect("selected ancestor");
        let mut absent: BTreeSet<_> = metadata
            .directories
            .keys()
            .chain(metadata.files.keys())
            .chain(&metadata.links)
            .chain(&metadata.excluded)
            .filter(|key| Path::new(key).starts_with(base))
            .cloned()
            .collect();
        let mut writes = TreeWrites {
            directories: Vec::new(),
            links: Vec::new(),
            metadata_path,
            previous_metadata,
            metadata: Vec::new(),
        };
        for relative in base.ancestors().skip(1) {
            let key = source::utf8(relative)?;
            if metadata.directories.contains_key(key) || metadata.excluded.contains(key) {
                continue;
            }
            let path = tree.root.join(relative);
            let target = self.resolve_target(&path)?;
            if let Some(existing) = self.tree_match(
                workspace,
                &path,
                &target,
                tree.line,
                evaluations,
                &mut external,
            )? {
                if existing.kind != "directory" {
                    return Err(Error::conflict(format!(
                        "{}:{}: expected directory ancestor for {}",
                        existing.file,
                        existing.line,
                        input.display()
                    )));
                }
                metadata.excluded.insert(key.to_owned());
                continue;
            }
            let mode = self.inv.ancestor_modes.get(&path).ok_or_else(|| Error::conflict(format!(
                "{}: source reader did not report ancestor permissions; import the parent directory or the full tree", path.display()
            )))?;
            let companion = directory.join(relative);
            self.check_name(&tree.source.join(relative))?;
            self.check_companion(&companion, site, &target, &path, evaluations)?;
            managed::ensure_parents(workspace, &workspace.join(&companion), false)?;
            metadata.directories.insert(key.to_owned(), *mode);
            writes.directories.push(companion);
        }
        for item in &self.inv.entries {
            let relative = base.join(&item.relative);
            let key = source::utf8(&relative)?;
            let relative = Path::new(key.trim_end_matches('/'));
            let key = source::utf8(relative)?;
            absent.remove(key);
            let path = tree.root.join(relative);
            let target = self.resolve_target(&path)?;
            let matches = self.tree_match(
                workspace,
                &path,
                &target,
                tree.line,
                evaluations,
                &mut external,
            )?;
            let companion = directory.join(relative);
            if let Some(matched) = matches {
                let site = (matched.file.as_str(), matched.line);
                if matched.kind != kind(item) {
                    return Err(Error::conflict(format!(
                        "{}:{}: source type differs for {}",
                        site.0,
                        site.1,
                        path.display()
                    )));
                }
                metadata.excluded.insert(key.to_owned());
                if let Some(reason) = matched.generated {
                    self.skipped
                        .push((target.path, format!("generated by {reason}")));
                } else if let EntryKind::File { stamp } = &item.kind {
                    let origin = matched.companion.ok_or_else(|| {
                        Error::conflict(format!(
                            "{}:{}: expected a static file source",
                            site.0, site.1
                        ))
                    })?;
                    if destination::reserved_companion(&origin)
                        || origin == writes.metadata_path
                        || (origin.starts_with(&directory) && origin != companion)
                    {
                        return Err(conflict(&origin));
                    }
                    self.check_tree_overlap(
                        &origin,
                        tree.line.map(|line| (self.entry, line)),
                        evaluations,
                    )?;
                    self.check_companion(&origin, Some(site), &target, &path, evaluations)?;
                    self.copies.push(Copy {
                        path: origin,
                        relative: item.relative.clone(),
                        stamp: stamp.clone(),
                        replace: true,
                    });
                }
                continue;
            }
            if relative.as_os_str().is_empty() && !matches!(item.kind, EntryKind::Directory { .. })
            {
                return Err(Error::conflict(format!(
                    "{}: recursive source root must be a directory",
                    path.display()
                )));
            }
            self.check_name(&tree.source.join(relative))?;
            self.check_companion(&companion, site, &target, &path, evaluations)?;
            let landing = workspace.join(&companion);
            managed::ensure_parents(workspace, landing.parent().expect("tree parent"), false)?;
            let present = managed::metadata(&landing)?;
            metadata.excluded.remove(key);
            let previous_kind = if metadata.files.contains_key(key) {
                Some("file")
            } else if metadata.directories.contains_key(key) {
                Some("directory")
            } else if metadata.links.contains(key) {
                Some("symlink")
            } else {
                None
            };
            if previous_kind.is_some_and(|v| v != kind(item)) {
                return Err(Error::conflict(format!(
                    "{}: entry type changed",
                    path.display()
                )));
            }
            match &item.kind {
                EntryKind::File { stamp } => {
                    metadata.files.insert(key.to_owned(), stamp.mode);
                    self.copies.push(Copy {
                        path: companion,
                        relative: item.relative.clone(),
                        stamp: stamp.clone(),
                        replace: previous_kind.is_some(),
                    });
                }
                EntryKind::Directory { mode } => {
                    if present.is_some_and(|m| !m.is_dir() || previous_kind.is_none()) {
                        return Err(conflict(&companion));
                    }
                    metadata.directories.insert(key.to_owned(), *mode);
                    writes.directories.push(companion);
                }
                EntryKind::Symlink { to } => {
                    if present
                        .as_ref()
                        .is_some_and(|m| !m.is_symlink() || previous_kind.is_none())
                    {
                        return Err(conflict(&companion));
                    }
                    metadata.links.insert(key.to_owned());
                    writes
                        .links
                        .push((companion, to.clone(), present.is_some()));
                }
            }
        }
        for relative in absent {
            self.retained
                .push(self.resolve_target(&tree.root.join(relative))?.path);
        }
        // A handwritten declaration may own the root itself; children still need a real source directory.
        if !writes.directories.contains(&directory) {
            writes.directories.push(directory.clone());
        }
        if self.options.host.is_none() {
            self.inv.ensure_separate(
                workspace,
                writes
                    .directories
                    .iter()
                    .map(PathBuf::as_path)
                    .chain(writes.links.iter().map(|(p, _, _)| p.as_path()))
                    .chain(std::iter::once(writes.metadata_path.as_path())),
            )?;
        }
        self.check_tree_landings(&writes)?;
        metadata
            .validate()
            .map_err(|err| Error::conflict(format!("{}: {err}", writes.metadata_path.display())))?;
        writes.metadata = serde_json::to_vec_pretty(&metadata).map_err(std::io::Error::other)?;
        writes.metadata.push(b'\n');
        if tree.line.is_none() {
            self.managed.append(
                &root_target,
                &Resource::Tree {
                    source: tree.source,
                    metadata: tree.metadata,
                },
            );
        }
        Ok(writes)
    }

    fn check_tree_landings(&self, writes: &TreeWrites) -> Result<(), Error> {
        let mut files: BTreeSet<&Path> = BTreeSet::from([Path::new(self.entry)]);
        for path in self
            .copies
            .iter()
            .map(|c| c.path.as_path())
            .chain(writes.links.iter().map(|(p, _, _)| p.as_path()))
            .chain(std::iter::once(writes.metadata_path.as_path()))
        {
            if !files.insert(path) {
                return Err(conflict(path));
            }
        }
        for path in &files {
            if path.ancestors().skip(1).any(|p| files.contains(p)) {
                return Err(conflict(path));
            }
        }
        for dir in &writes.directories {
            if dir.ancestors().any(|p| files.contains(p)) {
                return Err(conflict(dir));
            }
        }
        Ok(())
    }
}

fn kind(item: &Entry) -> &'static str {
    match item.kind {
        EntryKind::File { .. } => "file",
        EntryKind::Directory { .. } => "directory",
        EntryKind::Symlink { .. } => "symlink",
    }
}

fn record_tree(
    root: &Path,
    relative: &Path,
    metadata: &mut DirectoryMetadata,
) -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join(relative);
    let info = fs::symlink_metadata(&path)?;
    let mode = info.permissions().mode() & 0o7777;
    let key = source::utf8(relative)?.to_owned();
    if info.is_symlink() {
        metadata.links.insert(key);
    } else if info.is_file() {
        metadata.files.insert(key, mode);
    } else if info.is_dir() {
        metadata.directories.insert(key, mode);
        for entry in fs::read_dir(path)? {
            record_tree(root, &relative.join(entry?.file_name()), metadata)?;
        }
    } else {
        return Err(conflict(&path));
    }
    Ok(())
}

struct Existing {
    file: String,
    line: u64,
    kind: String,
    companion: Option<PathBuf>,
    generated: Option<String>,
}

impl Existing {
    fn from_static(file: &str, resources: &Path, decl: &StaticDeclaration) -> Result<Self, Error> {
        let location = format!("{file}:{}", decl.line);
        let generated = decl.generated.then(|| match &decl.template {
            Some(template) => format!("{template} ({location})"),
            None => location,
        });
        Ok(Self {
            file: file.to_owned(),
            line: decl.line as u64,
            kind: decl.kind.clone(),
            companion: decl
                .source
                .as_deref()
                .map(|s| relative_name(resources, s).map(|p| resources.join(p)))
                .transpose()?,
            generated,
        })
    }
}

impl Plan<'_> {
    fn tree_match(
        &self,
        workspace: &Path,
        path: &Path,
        target: &Target,
        tree_line: Option<u64>,
        evaluations: &[Evaluation],
        external: &mut BTreeMap<String, Managed>,
    ) -> Result<Option<Existing>, Error> {
        let ambiguous = |file: &str, line| {
            Error::conflict(format!(
                "{file}:{line}: ambiguous declaration for {}",
                target.path
            ))
        };
        let mut found = None;
        for decl in &self.managed.declarations {
            if decl.recursive && tree_line == Some(decl.line as u64) {
                continue;
            }
            if decl.path.is_some() && !self.match_static(decl, target, path) {
                continue;
            }
            if found.is_some() || decl.conditional || decl.recursive {
                return Err(ambiguous(self.entry, decl.line as u64));
            }
            found = Some(Existing::from_static(self.entry, self.resources, decl)?);
        }
        let mut source_generated = None;
        for (eval, decl) in evaluations
            .iter()
            .flat_map(|e| e.declarations.iter().map(move |d| (e, d)))
        {
            if !matches!(decl.kind.as_str(), "file" | "symlink" | "directory")
                || !self.matches(decl, target, path)
            {
                continue;
            }
            let file = decl.source.path.as_str();
            let line = decl.source.line;
            if !self.destination_includes(eval, decl) {
                // Never read generated or sensitive bytes from the source host.
                // An ordinary declaration on that host does not own the destination.
                if let Some(reason) = generated_at(decl) {
                    source_generated = Some(Existing {
                        file: file.to_owned(),
                        line,
                        kind: decl.kind.clone(),
                        companion: None,
                        generated: Some(reason),
                    });
                }
                continue;
            }
            if file == self.entry && Some(line) == tree_line {
                continue;
            }
            if let Some(previous) = &found {
                if previous.file == file && previous.line == line {
                    continue;
                }
                return Err(ambiguous(file, line));
            }
            if file == self.entry
                || source::safe_relative(Path::new(file)).is_none()
                || !file.ends_with(".rb")
            {
                return Err(ambiguous(file, line));
            }
            // An active declaration outside the selected file can come from arbitrary
            // Ruby. Confirm its literal DSL origin before changing any companion.
            if !external.contains_key(file) {
                external.insert(file.to_owned(), Managed::open(workspace, Path::new(file))?);
            }
            let definitions = &external[file].declarations;
            let mut candidates = definitions.iter().filter(|d| {
                d.path.is_none()
                    || d.path.as_deref().is_some_and(|p| {
                        self.path_matches(
                            p,
                            d.user.as_deref().or(decl.target_user.as_deref()),
                            false,
                            target,
                            path,
                        )
                    })
            });
            let definition = candidates
                .next()
                .filter(|d| d.line as u64 == line && !d.conditional)
                .ok_or_else(|| ambiguous(file, line))?;
            if let Some(other) = candidates.next() {
                return Err(ambiguous(file, other.line as u64));
            }
            if definition.kind != decl.kind || definition.recursive {
                return Err(ambiguous(file, line));
            }
            let (_, resources) = destination::classify(workspace, Path::new(file))?;
            let mut existing = Existing::from_static(file, &resources, definition)?;
            if let Some(ContentOrigin::Source { path }) = decl.content.as_ref().map(|c| &c.origin)
                && existing.companion.as_deref() != Some(Path::new(path))
            {
                return Err(ambiguous(file, line));
            }
            existing.generated = generated_at(decl).or(existing.generated);
            found = Some(existing);
        }
        Ok(source_generated.or(found))
    }
}
