use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use dotm::build::{
    ContentOrigin, Declaration, Evaluation, Excludes, SourceLocation, TREE_DIRECTORY_MODE,
    legacy_tree_error, legacy_tree_path, tree_file_mode,
};

use super::managed::{self, Copy, Managed, Resource, StaticDeclaration, Target, TreeWrites};
use super::source::{self, Entry, EntryKind};
use super::{Error, Owner, Plan, destination, generated_at};

/// The declaration target may be an ancestor of the imported path (e.g. importing one file).
pub(super) struct TreeSource {
    root: PathBuf,
    source: PathBuf,
    mode: Mode,
    file_mode: Mode,
    pub(super) line: Option<u64>,
    target: String,
    exclude: Option<Vec<String>>,
    exclude_edit: Option<managed::ExcludeEdit>,
    added: Vec<String>,
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Implicit,
    Literal(u32),
    Expression,
}

impl Mode {
    fn from_static(present: bool, literal: Option<u32>) -> Self {
        match (present, literal) {
            (true, Some(mode)) => Self::Literal(mode),
            (true, None) => Self::Expression,
            (false, _) => Self::Implicit,
        }
    }
    fn resolve(self, modes: impl Iterator<Item = u32>) -> Self {
        if !matches!(self, Self::Expression) {
            return self;
        }
        let mut modes = modes;
        if let Some(mode) = modes.next()
            && modes.all(|other| other == mode)
        {
            Self::Literal(mode)
        } else {
            self
        }
    }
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
    pub(super) fn destination_includes(&self, evaluation: &Evaluation, decl: &Declaration) -> bool {
        decl.source.is_workspace_file(self.entry)
            || match self.owner {
                Some(Owner::Host(name)) => evaluation.host == name,
                Some(Owner::Feature(name)) => {
                    decl.feature_calls.iter().any(|call| call.name == name)
                        || decl.module_origin.as_ref().is_some_and(|origin| {
                            origin
                                .feature_ancestors
                                .iter()
                                .any(|ancestor| ancestor == name)
                        })
                }
                Some(Owner::Module(name)) => decl.module_origin.as_ref().is_some_and(|origin| {
                    origin.name == name
                        || origin
                            .module_ancestors
                            .iter()
                            .any(|ancestor| ancestor == name)
                }),
                None => false,
            }
    }

    pub(super) fn builtin_conflict(&self, source: &SourceLocation, target: &str) -> Error {
        Error::conflict(format!(
            "{}:{}: built-in declaration already owns {target}",
            source.path, source.line
        ))
    }

    pub(super) fn check_external_tree_target(
        &self,
        target: &Target,
        path: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        for evaluation in evaluations {
            for (_, site) in evaluation
                .inputs
                .directory_sources()
                .filter(|(_, site)| !site.is_workspace_file(self.entry))
            {
                if evaluation.declarations.iter().any(|decl| {
                    decl.source.path == site.path
                        && decl.source.line == site.line
                        && decl.source.builtin == site.builtin
                        && self.destination_includes(evaluation, decl)
                        && self.matches(decl, target, path)
                }) {
                    if site.builtin {
                        return Err(self.builtin_conflict(site, &target.path));
                    }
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
        let check = |file: &str, line: u64, source: &Path| {
            if output.starts_with(legacy_tree_path(source)) {
                return Err(Error::conflict(format!(
                    "{file}:{line}: {} is reserved for legacy directory metadata detection",
                    output.display()
                )));
            }
            if selected != Some((file, line)) && overlaps(output, source) {
                return Err(Error::conflict(format!(
                    "{}: source name collision with recursive declaration {file}:{line}",
                    output.display()
                )));
            }
            Ok(())
        };
        for (src, site) in evaluations
            .iter()
            .flat_map(|eval| eval.inputs.workspace_directory_sources())
        {
            check(&site.path, site.line, Path::new(src))?;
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
                check(self.entry, decl.line as u64, &source)?;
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
                if decl.legacy_metadata {
                    let legacy = decl.metadata.as_deref().map_or_else(
                        || PathBuf::from(format!("{}:{} metadata:", self.entry, decl.line)),
                        |name| self.resources.join(name),
                    );
                    return Err(Error::conflict(legacy_tree_error(&legacy).to_string()));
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
                selected = Some(TreeSource {
                    root: root.to_owned(),
                    source,
                    mode: Mode::from_static(decl.has_mode, decl.mode),
                    file_mode: Mode::from_static(decl.has_file_mode, decl.file_mode),
                    line: Some(decl.line as u64),
                    target: decl.path.clone().expect("static directory target"),
                    exclude: decl.exclude.clone(),
                    exclude_edit: decl.exclude_edit,
                    added: Vec::new(),
                });
                break;
            }
        }
        Ok(selected)
    }

    pub(super) fn tree_excludes(
        &self,
        input: &Path,
        selected: Option<&mut TreeSource>,
        evaluations: &[Evaluation],
    ) -> Result<(PathBuf, Vec<String>), Error> {
        let Some(tree) = selected else {
            return Ok((PathBuf::new(), self.options.exclude.clone()));
        };
        let line = tree.line.expect("existing tree");
        let conflict = || {
            Error::conflict(format!(
                "{}:{line}: cannot determine or update dynamic directory exclude rules; edit the declaration directly",
                self.entry
            ))
        };
        let prefix = input.strip_prefix(&tree.root).expect("selected ancestor");
        if tree.exclude.is_none() {
            let source = self.resources.join(&tree.source);
            let source = source::utf8(&source)?;
            let mut values = evaluations.iter().flat_map(|evaluation| {
                evaluation
                    .inputs
                    .directory_excludes(self.entry, line, source, &tree.target)
            });
            let value = values.next().ok_or_else(conflict)?;
            if values.any(|other| other != value) {
                return Err(conflict());
            }
            tree.exclude = Some(value.to_vec());
        }
        let rules = tree.exclude.as_mut().unwrap();
        let matcher = Excludes::new(rules)
            .map_err(|error| Error::conflict(format!("{}:{line}: {error}", self.entry)))?;
        if !matcher.matches_or_ancestor(prefix) {
            for pattern in &self.options.exclude {
                let pattern = dotm::build::scope_exclude(source::utf8(prefix)?, pattern);
                if !rules.contains(&pattern) {
                    if tree.exclude_edit.is_none() {
                        return Err(conflict());
                    }
                    rules.push(pattern.clone());
                    tree.added.push(pattern);
                }
            }
        }
        Ok((prefix.to_owned(), rules.clone()))
    }

    pub(super) fn prepare_tree(
        &mut self,
        workspace: &Path,
        input: &Path,
        basename: &Path,
        selected: Option<TreeSource>,
        evaluations: &[Evaluation],
    ) -> Result<TreeWrites, Error> {
        let mut tree = selected.unwrap_or_else(|| TreeSource {
            root: input.to_owned(),
            source: basename.to_owned(),
            mode: Mode::Implicit,
            file_mode: Mode::Implicit,
            line: None,
            target: String::new(),
            exclude: Some(self.options.exclude.clone()),
            exclude_edit: None,
            added: Vec::new(),
        });
        if let Some(line) = tree.line {
            let modes = || {
                evaluations
                    .iter()
                    .flat_map(|eval| eval.inputs.directory_modes(self.entry, line))
            };
            tree.mode = tree.mode.resolve(modes().filter_map(|(root, _)| root));
            tree.file_mode = tree
                .file_mode
                .resolve(modes().filter_map(|(_, files)| files));
        }
        let matcher =
            Excludes::new(tree.exclude.as_deref().unwrap_or_default()).map_err(Error::conflict)?;
        self.check_name(&tree.source)?;
        let directory = self.resources.join(&tree.source);
        let legacy = legacy_tree_path(&directory);
        if overlaps(&directory, Path::new(self.entry)) {
            return Err(conflict(&directory));
        }
        let root_target = self.resolve_target(&tree.root)?;
        let site = tree.line.map(|line| (self.entry, line));
        if site.is_none() {
            self.check_external_tree_target(&root_target, &tree.root, evaluations)?;
        }
        self.check_tree_overlap(&directory, site, evaluations)?;
        self.check_companion(&directory, site, &root_target, &tree.root, evaluations)?;
        managed::ensure_parents(
            workspace,
            workspace
                .join(&directory)
                .parent()
                .expect("companion parent"),
            false,
        )?;
        if managed::metadata(&workspace.join(&legacy))?.is_some() {
            return Err(Error::conflict(legacy_tree_error(&legacy).to_string()));
        }
        let mut existing = BTreeMap::new();
        if let Some(info) = managed::metadata(&workspace.join(&directory))? {
            if !info.is_dir() {
                return Err(conflict(&directory));
            }
            record_tree(
                &workspace.join(&directory),
                Path::new(""),
                info,
                &matcher,
                &mut existing,
            )?;
        }
        let mut external = BTreeMap::new();
        if site.is_none() && !existing.is_empty() {
            self.check_existing_tree(
                &tree,
                &directory,
                &existing,
                evaluations,
                workspace,
                &mut external,
            )?;
        }
        let base = input.strip_prefix(&tree.root).expect("selected ancestor");
        let mut absent: BTreeSet<_> = existing
            .iter()
            .filter(|(path, kind)| path.starts_with(base) && **kind != "marker")
            .map(|(path, _)| path.clone())
            .collect();
        let mut writes = TreeWrites {
            directories: vec![directory.clone()],
            links: Vec::new(),
            markers: Vec::new(),
        };
        let mut modes = BTreeMap::new();
        let mut root_mode = None;
        for relative in base.ancestors().skip(1) {
            if existing.contains_key(relative) {
                continue;
            }
            let path = tree.root.join(relative);
            let target = self.resolve_target(&path)?;
            let declaration = self.tree_match(
                workspace,
                &path,
                &target,
                tree.line,
                evaluations,
                &mut external,
            )?;
            if let Some(existing) = &declaration
                && existing.kind != "directory"
            {
                return Err(Error::conflict(format!(
                    "{}:{}: expected directory ancestor for {}",
                    existing.file,
                    existing.line,
                    input.display()
                )));
            }
            let mode = self.inv.scan.ancestor_modes.get(&path).ok_or_else(|| Error::conflict(format!(
                "{}: source reader did not report ancestor permissions; import the parent directory or the full tree", path.display()
            )))?;
            let companion = directory.join(relative);
            self.check_name(&tree.source.join(relative))?;
            self.check_companion(&companion, site, &target, &path, evaluations)?;
            managed::ensure_parents(workspace, &workspace.join(&companion), false)?;
            let inherited = if relative.as_os_str().is_empty() {
                tree.mode
            } else {
                Mode::Implicit
            };
            let setting = declaration.as_ref().map_or(inherited, |d| match d.mode {
                Mode::Implicit => inherited,
                mode => mode,
            });
            if self.record_mode(&target, setting, *mode, TREE_DIRECTORY_MODE) {
                modes.insert(
                    relative.to_owned(),
                    (target, Resource::Directory { mode: *mode }),
                );
            }
            writes.directories.push(companion);
        }
        for item in &self.inv.scan.entries {
            let relative = base.join(&item.relative);
            let relative = PathBuf::from(source::utf8(&relative)?.trim_end_matches('/'));
            let path = tree.root.join(&relative);
            let target = self.resolve_target(&path)?;
            let companion = directory.join(&relative);
            let marker = matches!(&item.kind, EntryKind::File { stamp } if stamp.size == 0)
                && relative.file_name().is_some_and(|name| name == ".keep");
            absent.remove(&relative);
            let previous = existing.get(&relative).copied();
            if let Some(previous) = previous
                && previous != kind(item)
                && !(previous == "marker" && kind(item) != "directory")
            {
                return Err(Error::conflict(format!(
                    "{}: entry type changed",
                    path.display()
                )));
            }
            if relative.as_os_str().is_empty() && !matches!(item.kind, EntryKind::Directory { .. })
            {
                return Err(Error::conflict(format!(
                    "{}: recursive source root must be a directory",
                    path.display()
                )));
            }
            let matched = self.tree_match(
                workspace,
                &path,
                &target,
                tree.line,
                evaluations,
                &mut external,
            )?;
            let had_payload = previous.is_some_and(|kind| kind != "marker");
            if let Some(matched) = &matched {
                let matched_site = (matched.file.as_str(), matched.line);
                if matched.kind != kind(item) {
                    return Err(Error::conflict(format!(
                        "{}:{}: source type differs for {}",
                        matched_site.0, matched_site.1, target.path
                    )));
                }
                if let Some(reason) = &matched.generated {
                    if had_payload {
                        return Err(Error::conflict(format!(
                            "{}:{}: remove recursive copy {} that conflicts with {}",
                            matched_site.0,
                            matched_site.1,
                            companion.display(),
                            target.path
                        )));
                    }
                    self.skipped
                        .push((target.path, format!("generated by {reason}")));
                    continue;
                }
                if let EntryKind::File { stamp } = &item.kind
                    && let Some(origin) = &matched.companion
                {
                    if destination::reserved_companion(self.managed.workspace(), origin, self.owner)
                        || (origin.starts_with(&directory) || had_payload) && *origin != companion
                    {
                        return Err(conflict(origin));
                    }
                    self.check_tree_overlap(origin, site, evaluations)?;
                    self.check_companion_with_tree(
                        origin,
                        Some(matched_site),
                        site,
                        &target,
                        &path,
                        evaluations,
                    )?;
                    // A separate source owns both the content and its manual permission policy.
                    self.record_mode(&target, matched.mode, stamp.mode, stamp.mode);
                    self.copies.push(Copy {
                        path: origin.clone(),
                        relative: item.relative.clone(),
                        stamp: stamp.clone(),
                        replace: true,
                    });
                    continue;
                }
                if matches!(item.kind, EntryKind::Symlink { .. }) {
                    if had_payload {
                        return Err(Error::conflict(format!(
                            "{}:{}: remove recursive copy {} that conflicts with {}",
                            matched_site.0,
                            matched_site.1,
                            companion.display(),
                            target.path
                        )));
                    }
                    continue;
                }
                if marker {
                    return Err(Error::conflict(format!(
                        "{}:{}: remove the explicit file declaration before using {} as an empty directory marker",
                        matched.file, matched.line, target.path
                    )));
                }
            }
            self.check_name(&tree.source.join(&relative))?;
            self.check_companion(&companion, site, &target, &path, evaluations)?;
            managed::ensure_parents(
                workspace,
                workspace.join(&companion).parent().expect("tree parent"),
                false,
            )?;
            let explicit = matched.as_ref().map_or(Mode::Implicit, |d| d.mode);
            match &item.kind {
                EntryKind::File { stamp } => {
                    let setting = match explicit {
                        Mode::Implicit => tree.file_mode,
                        setting => setting,
                    };
                    if !marker
                        && self.record_mode(
                            &target,
                            setting,
                            stamp.mode,
                            tree_file_mode(stamp.mode),
                        )
                    {
                        modes.insert(relative, (target, Resource::FileMode { mode: stamp.mode }));
                    }
                    self.copies.push(Copy {
                        path: companion,
                        relative: item.relative.clone(),
                        stamp: stamp.clone(),
                        replace: previous.is_some(),
                    });
                }
                EntryKind::Directory { mode } => {
                    let root = relative.as_os_str().is_empty();
                    let setting = match explicit {
                        Mode::Implicit if root => tree.mode,
                        setting => setting,
                    };
                    if self.record_mode(&target, setting, *mode, TREE_DIRECTORY_MODE) {
                        if root && site.is_none() {
                            root_mode = Some(*mode);
                        } else {
                            modes.insert(relative, (target, Resource::Directory { mode: *mode }));
                        }
                    }
                    writes.directories.push(companion);
                }
                EntryKind::Symlink { to } => {
                    writes
                        .links
                        .push((companion, to.clone(), previous.is_some()));
                }
            }
        }
        let mut retained = BTreeSet::new();
        for relative in absent {
            let path = tree.root.join(&relative);
            let target = self.resolve_target(&path)?;
            let companion = directory.join(&relative);
            if let Some(matched) = self.tree_match(
                workspace,
                &path,
                &target,
                tree.line,
                evaluations,
                &mut external,
            )? && matched.conflicts_with_copy(existing[&relative], &companion)
            {
                return Err(Error::conflict(format!(
                    "{}:{}: remove recursive copy {} that conflicts with {}",
                    matched.file,
                    matched.line,
                    companion.display(),
                    target.path
                )));
            }
            retained.insert(target.path);
        }
        if site.is_some() {
            self.find_missing_static_sources(
                input,
                &tree.root,
                &matcher,
                evaluations,
                &mut retained,
            )?;
        }
        self.retained.extend(retained);
        let occupied: BTreeSet<_> = existing
            .keys()
            .filter(|path| !path.as_os_str().is_empty())
            .map(|path| directory.join(path))
            .chain(
                writes
                    .directories
                    .iter()
                    .filter(|path| **path != directory)
                    .cloned(),
            )
            .chain(writes.links.iter().map(|(path, _, _)| path.clone()))
            .chain(
                self.copies
                    .iter()
                    .filter(|copy| copy.path.starts_with(&directory))
                    .map(|copy| copy.path.clone()),
            )
            .flat_map(|path| {
                path.ancestors()
                    .skip(1)
                    .take_while(|p| p.starts_with(&directory))
                    .map(Path::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        writes.directories.sort();
        writes.directories.dedup();
        for dir in &writes.directories {
            if !occupied.contains(dir) {
                let marker = dir.join(".keep");
                if managed::metadata(&workspace.join(&marker))?.is_some() {
                    continue;
                }
                self.check_companion(&marker, site, &root_target, &tree.root, evaluations)?;
                writes.markers.push(marker);
            }
        }
        self.inv.ensure_separate(
            workspace,
            writes
                .directories
                .iter()
                .map(PathBuf::as_path)
                .chain(writes.links.iter().map(|(p, _, _)| p.as_path()))
                .chain(writes.markers.iter().map(PathBuf::as_path)),
        )?;
        self.check_tree_landings(&writes)?;
        if site.is_none() {
            self.managed.append(
                &root_target,
                &Resource::Tree {
                    source: tree.source,
                    mode: root_mode,
                    exclude: tree.exclude.clone().unwrap_or_default(),
                },
            );
        }
        if !tree.added.is_empty() {
            self.managed.add_excludes(
                tree.exclude_edit.expect("literal exclude edit"),
                &tree.added,
                tree.exclude.as_deref().unwrap_or_default(),
            );
        }
        for (_, (target, resource)) in modes {
            self.managed.append(&target, &resource);
        }
        Ok(writes)
    }

    fn find_missing_static_sources(
        &self,
        input: &Path,
        root: &Path,
        matcher: &Excludes,
        evaluations: &[Evaluation],
        retained: &mut BTreeSet<String>,
    ) -> Result<(), Error> {
        let items: BTreeSet<_> = self
            .inv
            .scan
            .entries
            .iter()
            .map(|item| input.join(&item.relative))
            .collect();
        let active = evaluations
            .iter()
            .flat_map(|evaluation| {
                let roots: BTreeSet<_> = evaluation
                    .inputs
                    .directory_sources()
                    .map(|(_, site)| (site.path.as_str(), site.line))
                    .collect();
                evaluation.declarations.iter().filter(move |decl| {
                    self.destination_includes(evaluation, decl)
                        && !roots.contains(&(decl.source.path.as_str(), decl.source.line))
                        && matches!(
                            decl.content.as_ref().map(|c| &c.origin),
                            Some(ContentOrigin::Source { .. })
                        )
                })
            })
            .filter_map(|decl| {
                super::declared_path(decl).map(|path| (path, decl.target_user.as_deref()))
            });
        let static_paths = self
            .managed
            .declarations
            .iter()
            .filter(|decl| !decl.conditional && decl.kind == "file" && decl.source.is_some())
            .filter_map(|decl| Some((decl.path.as_deref()?, decl.user.as_deref())));
        for (path, user) in static_paths.chain(active) {
            let absolute = if path == "~" || path.starts_with("~/") {
                let account = user
                    .filter(|user| *user != "dotm-import")
                    .unwrap_or(&self.inv.scope_user);
                self.inv
                    .homes
                    .get(account)
                    .map(|home| home.join(path.get(2..).unwrap_or("")))
            } else {
                source::absolute(Path::new(path))
            };
            if let Some(absolute) = absolute
                && absolute.starts_with(input)
                && !items.contains(&absolute)
                && !matcher.matches_or_ancestor(absolute.strip_prefix(root).expect("descendant"))
            {
                retained.insert(self.resolve_target(&absolute)?.path);
            }
        }
        Ok(())
    }

    fn record_mode(&mut self, target: &Target, setting: Mode, source: u32, default: u32) -> bool {
        match setting {
            Mode::Implicit => return source != default,
            Mode::Literal(mode) if mode != source => self.mode_notes.push(format!(
                "Retained {} permissions: Ruby {:04o}, source {:04o}",
                target.path, mode, source
            )),
            Mode::Expression => self.mode_notes.push(format!(
                "Retained {} permissions: Ruby expression, source {:04o}",
                target.path, source
            )),
            Mode::Literal(_) => (),
        }
        false
    }

    fn check_existing_tree(
        &self,
        tree: &TreeSource,
        directory: &Path,
        existing: &BTreeMap<PathBuf, &'static str>,
        evaluations: &[Evaluation],
        workspace: &Path,
        external: &mut BTreeMap<String, Managed>,
    ) -> Result<(), Error> {
        let mut parents = BTreeSet::new();
        for (relative, kind) in existing {
            match *kind {
                "directory" => continue,
                "file" => (),
                _ => return Err(conflict(&directory.join(relative))),
            }
            let path = tree.root.join(relative);
            let target = self.resolve_target(&path)?;
            let expected = directory.join(relative);
            let matched =
                self.tree_match(workspace, &path, &target, None, evaluations, external)?;
            if matched.and_then(|entry| entry.companion).as_ref() != Some(&expected) {
                return Err(conflict(&expected));
            }
            parents.extend(relative.ancestors().skip(1));
        }
        if let Some((other, _)) = existing
            .iter()
            .find(|(name, kind)| **kind == "directory" && !parents.contains(name.as_path()))
        {
            return Err(conflict(&directory.join(other)));
        }
        Ok(())
    }

    fn check_tree_landings(&self, writes: &TreeWrites) -> Result<(), Error> {
        let mut files: BTreeSet<&Path> = BTreeSet::from([Path::new(self.entry)]);
        for path in self
            .copies
            .iter()
            .map(|c| c.path.as_path())
            .chain(writes.links.iter().map(|(p, _, _)| p.as_path()))
            .chain(writes.markers.iter().map(PathBuf::as_path))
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
    info: fs::Metadata,
    matcher: &Excludes,
    inventory: &mut BTreeMap<PathBuf, &'static str>,
) -> Result<(), Error> {
    source::utf8(relative)?;
    let kind = if info.is_symlink() {
        "symlink"
    } else if info.is_file() {
        if relative.file_name().is_some_and(|name| name == ".keep") && info.len() == 0 {
            "marker"
        } else {
            "file"
        }
    } else if info.is_dir() {
        for entry in fs::read_dir(root.join(relative))? {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            if !matcher.matches(&path) {
                record_tree(
                    root,
                    &path,
                    fs::symlink_metadata(entry.path())?,
                    matcher,
                    inventory,
                )?;
            }
        }
        "directory"
    } else {
        return Err(conflict(&root.join(relative)));
    };
    inventory.insert(relative.to_owned(), kind);
    Ok(())
}

struct Existing {
    file: String,
    line: u64,
    kind: String,
    companion: Option<PathBuf>,
    generated: Option<String>,
    mode: Mode,
}

impl Existing {
    fn provides_content(&self) -> bool {
        self.generated.is_some() || self.companion.is_some() || self.kind == "symlink"
    }

    fn conflicts_with_copy(&self, kind: &str, companion: &Path) -> bool {
        self.kind != kind
            || (self.provides_content() && self.companion.as_deref() != Some(companion))
    }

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
            mode: Mode::from_static(decl.has_mode, decl.mode),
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
        let mut candidates = Vec::new();
        for decl in &self.managed.declarations {
            if decl.recursive && tree_line == Some(decl.line as u64) {
                continue;
            }
            if decl.path.is_some() && !self.match_static(decl, target, path) {
                continue;
            }
            if decl.conditional || decl.recursive {
                return Err(ambiguous(self.entry, decl.line as u64));
            }
            candidates.push(Existing::from_static(self.entry, self.resources, decl)?);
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
                        mode: Mode::Implicit,
                    });
                }
                continue;
            }
            if decl.source.builtin {
                if let Some(reason) = generated_at(decl) {
                    source_generated = Some(Existing {
                        file: file.to_owned(),
                        line,
                        kind: decl.kind.clone(),
                        companion: None,
                        generated: Some(reason),
                        mode: Mode::Implicit,
                    });
                    continue;
                }
                return Err(self.builtin_conflict(&decl.source, &target.path));
            }
            if file == self.entry && Some(line) == tree_line {
                continue;
            }
            if candidates
                .iter()
                .any(|candidate| candidate.file == file && candidate.line == line)
            {
                continue;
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
            let mut matches = definitions.iter().filter(|d| {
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
            let mut definition = None;
            for matched in &mut matches {
                if matched.conditional || matched.recursive {
                    return Err(ambiguous(file, matched.line as u64));
                }
                if matched.line as u64 == line && definition.replace(matched).is_some() {
                    return Err(ambiguous(file, line));
                }
            }
            let definition = definition.ok_or_else(|| ambiguous(file, line))?;
            if definition.kind != decl.kind || definition.recursive {
                return Err(ambiguous(file, line));
            }
            let (owner, resources) = destination::classify(workspace, Path::new(file))?;
            let (_, resources) = destination::resolve_module_destination(
                workspace,
                file,
                owner,
                resources,
                evaluations,
            )?;
            let mut existing = Existing::from_static(file, &resources, definition)?;
            if let Some(ContentOrigin::Source { path }) = decl.content.as_ref().map(|c| &c.origin)
                && existing.companion.as_deref() != Some(Path::new(path))
            {
                return Err(ambiguous(file, line));
            }
            existing.generated = generated_at(decl).or(existing.generated);
            candidates.push(existing);
        }
        for candidate in &mut candidates {
            if !matches!(candidate.mode, Mode::Expression) {
                continue;
            }
            let modes = evaluations
                .iter()
                .flat_map(|evaluation| &evaluation.declarations)
                .filter(|decl| {
                    decl.source.is_workspace_file(&candidate.file)
                        && decl.source.line == candidate.line
                        && self.matches(decl, target, path)
                })
                .filter_map(|decl| {
                    let value = decl.attributes.get("mode")?;
                    value
                        .get("value")
                        .unwrap_or(value)
                        .as_u64()?
                        .try_into()
                        .ok()
                });
            candidate.mode = candidate.mode.resolve(modes);
        }
        let mut candidates = candidates.into_iter();
        let Some(mut found) = candidates.next() else {
            return Ok(source_generated);
        };
        for mut candidate in candidates {
            if found.kind != candidate.kind
                || (found.provides_content() && candidate.provides_content())
            {
                return Err(ambiguous(&candidate.file, candidate.line));
            }
            let mode = match (found.mode, candidate.mode) {
                (Mode::Implicit, mode) | (mode, Mode::Implicit) => mode,
                (Mode::Literal(a), Mode::Literal(b)) if a == b => found.mode,
                _ => return Err(ambiguous(&candidate.file, candidate.line)),
            };
            if candidate.provides_content() {
                candidate.mode = mode;
                found = candidate;
            } else {
                found.mode = mode;
            }
        }
        Ok(source_generated.or(Some(found)))
    }
}
