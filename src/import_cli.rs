use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use dotm::build::{
    self, BuildErrorKind, ContentOrigin, Declaration, Evaluation, Excludes, FileData,
};
use dotm::config::{self, ConfigPaths};
use dotm::state::StatePaths;

mod destination;
mod managed;
mod secret;
mod source;
mod tree;

use destination::Owner;
use managed::{Copy, Managed, Resource, StaticDeclaration, Target};
use source::{EntryKind, Inventory, Reader, Request};

pub(super) const USAGE: &str = "dotm import <local-path> <destination.rb> [--user <account>] [--as <relative-name> | --secret <name>] [--exclude <pattern> ...] [--sudo]";

pub(super) fn run(arguments: &[OsString]) -> io::Result<u8> {
    if matches!(arguments, [flag] if flag == "--help" || flag == "-h") {
        writeln!(io::stdout().lock(), "Usage: {USAGE}")?;
        return Ok(0);
    }
    let result =
        Options::parse(arguments).and_then(|options| import(options, &mut io::stdout().lock()));
    match result {
        Ok(()) => Ok(0),
        Err(Error(code, reason)) => {
            eprintln!("dotm: {reason}");
            Ok(code)
        }
    }
}

pub(super) fn serve(arguments: &[OsString]) -> io::Result<u8> {
    if !arguments.is_empty() {
        return Ok(2);
    }
    source::serve(io::stdin().lock(), io::stdout().lock())?;
    Ok(0)
}

#[derive(Debug)]
struct Error(u8, String);

impl Error {
    fn usage(message: impl std::fmt::Display) -> Self {
        Self(2, format!("{message}\nUsage: {USAGE}"))
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self(4, message.into())
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self(1, value.to_string())
    }
}

impl From<config::Error> for Error {
    fn from(value: config::Error) -> Self {
        Self(value.exit_code(), value.to_string())
    }
}

impl From<build::BuildError> for Error {
    fn from(value: build::BuildError) -> Self {
        Self(
            if value.kind == BuildErrorKind::Io {
                1
            } else {
                2
            },
            value.to_string(),
        )
    }
}

struct Options<'a> {
    source: &'a str,
    destination: &'a str,
    user: Option<&'a str>,
    name: Option<PathBuf>,
    secret: Option<&'a str>,
    sudo: bool,
    exclude: Vec<String>,
}

impl<'a> Options<'a> {
    fn parse(arguments: &'a [OsString]) -> Result<Self, Error> {
        let mut positional = Vec::new();
        let mut user = None;
        let mut name = None;
        let mut secret = None;
        let mut sudo = false;
        let mut exclude = Vec::new();
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            let argument = argument
                .to_str()
                .ok_or_else(|| Error::usage("arguments must be UTF-8"))?;
            let mut value = || {
                arguments
                    .next()
                    .and_then(|path| path.to_str())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| Error::usage("missing or invalid option value"))
            };
            match argument {
                "--user" if user.is_none() => user = Some(value()?),
                "--as" if name.is_none() => {
                    name = Some(source::safe_relative(Path::new(value()?)).ok_or_else(|| {
                        Error::usage("--as must be relative and contain no '..' components")
                    })?);
                }
                "--secret" if secret.is_none() => secret = Some(value()?),
                "--exclude" => {
                    let pattern = value()?.to_owned();
                    if !exclude.contains(&pattern) {
                        exclude.push(pattern);
                    }
                }
                "--sudo" if !sudo => sudo = true,
                "--" => {
                    for arg in arguments.by_ref() {
                        positional.push(
                            arg.to_str()
                                .ok_or_else(|| Error::usage("arguments must be UTF-8"))?,
                        );
                    }
                }
                path if !path.is_empty() && !path.starts_with('-') => positional.push(path),
                _ => return Err(Error::usage("unexpected or repeated import option")),
            }
        }
        let [source, destination] = positional.as_slice() else {
            return Err(Error::usage(
                "expected a source path and destination Ruby file",
            ));
        };
        Excludes::new(&exclude).map_err(Error::usage)?;
        if let Some(item) = secret {
            if !exclude.is_empty() {
                return Err(Error::usage("--exclude cannot be combined with --secret"));
            }
            if name.is_some() {
                return Err(Error::usage("--secret cannot be combined with --as"));
            }
            if !(dotm::secrets::workspace::SecretItem {
                name: item.to_owned(),
                user: user.map(str::to_owned),
            })
            .valid()
            {
                return Err(Error::usage("invalid secret item name or user"));
            }
        }
        Ok(Self {
            source,
            destination,
            user,
            name,
            secret,
            sudo,
            exclude,
        })
    }
}

fn import(options: Options<'_>, output: &mut impl Write) -> Result<(), Error> {
    let settings = ConfigPaths::from_environment()?.load()?;
    let workspace = settings
        .user
        .workspace(&std::env::current_dir()?)?
        .ok_or(config::Error::NoWorkspace)?
        .root;
    let _lock = managed::lock(&workspace)?;
    let entry_path = destination::relative(&workspace, options.destination)?;
    let entry = source::utf8(&entry_path)?;
    let (owner, resources) = destination::classify(&workspace, &entry_path)?;
    if options.secret.is_some() && !matches!(owner, Some(Owner::Host(_))) {
        return Err(Error::usage(
            "--secret requires a destination belonging to one host",
        ));
    }
    let mut managed = Managed::open(&workspace, &entry_path)?;

    let source_host = config::effective_host(&settings.machine, &StatePaths::default())?.name;
    let mut evaluations = evaluate(
        &workspace,
        &source_host,
        owner,
        &options,
        &mut io::stderr().lock(),
    )?;
    let (owner, resources) =
        destination::resolve_module_destination(&workspace, entry, owner, resources, &evaluations)?;
    managed::ensure_parents(&workspace, &workspace.join(&resources), false)?;
    let reader = Reader { sudo: options.sudo };
    let path = if options.source == "~" || options.source.starts_with("~/") {
        options.source.to_owned()
    } else {
        source::utf8(&std::env::current_dir()?.join(options.source))?.to_owned()
    };
    let check_directory = !options.exclude.is_empty();
    let inv: Inventory = reader.request(Request::Locate {
        check_directory,
        path,
        user: options.user.map(str::to_owned),
        accounts: evaluations
            .iter()
            .flat_map(|evaluation| evaluation.declarations.iter())
            .filter_map(|decl| decl.target_user.clone())
            .chain(managed.declarations.iter().filter_map(|d| d.user.clone()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
    })?;
    if check_directory && !inv.directory {
        return Err(Error::usage("--exclude requires a directory source"));
    }
    let input = PathBuf::from(&inv.path);
    let (selected, prefix, exclude) = {
        let plan = Plan::new(&resources, entry, owner, &inv, &mut managed, &options);
        let mut selected = if options.secret.is_none() {
            plan.find_tree(&input)?
        } else {
            None
        };
        let (prefix, exclude) = plan.tree_excludes(&input, selected.as_mut(), &evaluations)?;
        (selected, prefix, exclude)
    };
    let scan = reader.request(Request::Inventory {
        check_directory,
        path: inv.path.clone(),
        prefix,
        exclude,
    })?;
    let inv = Inventory { scan, ..inv };
    let mut plan = Plan::new(&resources, entry, owner, &inv, &mut managed, &options);
    if check_directory && !inv.scan.directory {
        return Err(Error::usage("--exclude requires a directory source"));
    }
    let remaining =
        plan.excluded_declarations(&input, selected.as_ref().and_then(|t| t.line), &evaluations);
    if plan.inv.scan.entries.is_empty() && !plan.inv.scan.excluded.is_empty() {
        writeln!(
            output,
            "Skipped {}: excluded by directory rule",
            input.display()
        )?;
        for note in remaining {
            writeln!(output, "{note}")?;
        }
        return Ok(());
    }
    plan.inv
        .ensure_separate(&workspace, std::iter::once(entry_path.as_path()))?;
    if options.secret.is_some() {
        return plan.import_secret(&workspace, &reader, &mut evaluations, output);
    }
    let tree = plan.prepare(&workspace, selected, &evaluations)?;
    let Plan {
        mut copies,
        skipped,
        retained,
        mode_notes,
        ..
    } = plan;
    managed::validate_copies(&workspace, &entry_path, &mut copies)?;
    inv.ensure_separate(&workspace, copies.iter().map(|copy| copy.path.as_path()))?;
    let files = copies
        .iter()
        .map(|copy| (copy.relative.clone(), copy.stamp.clone()))
        .collect();
    let bytes = if copies.is_empty() {
        BTreeMap::new()
    } else {
        reader.request(Request::Read {
            path: inv.path,
            files,
        })?
    };
    let copied = copies.len();
    managed::commit(&workspace, copies, bytes, &managed, tree.as_ref())?;
    for note in mode_notes {
        writeln!(output, "{note}")?;
    }
    for path in retained {
        writeln!(output, "Retained {path}: missing from import source")?;
    }
    for path in &inv.scan.excluded {
        writeln!(
            output,
            "Skipped {}: excluded by directory rule",
            input.join(path).display()
        )?;
    }
    for note in remaining {
        writeln!(output, "{note}")?;
    }
    for (path, reason) in &skipped {
        writeln!(output, "Skipped {path}: {reason}")?;
    }
    writeln!(
        output,
        "Imported {} entries into {} ({copied} file sources, {} skipped)",
        inv.scan.entries.len() - skipped.len(),
        entry,
        skipped.len() + inv.scan.excluded.len()
    )?;
    Ok(())
}

fn evaluate(
    workspace: &Path,
    host: &str,
    owner: Option<Owner<'_>>,
    options: &Options<'_>,
    diagnostics: &mut impl Write,
) -> Result<Vec<Evaluation>, Error> {
    let mut evaluations = Vec::new();
    let owner_host = match owner {
        Some(Owner::Host(name)) => Some(name),
        _ => None,
    };
    for name in owner_host
        .into_iter()
        .chain(std::iter::once(host).filter(|_| owner_host != Some(host)))
    {
        match build::evaluate_for_import(workspace, name) {
            Err(error)
                if error.kind == BuildErrorKind::MissingHostEntry
                    && !(options.secret.is_some() && owner_host == Some(name)) => {}
            result => evaluations.push(with_diagnostics(result, diagnostics)?),
        }
    }
    if let Some(Owner::Feature(feature)) = owner
        && !evaluations
            .iter()
            .any(|e| e.active_features.iter().any(|f| f == feature))
        && build::find_feature_entry(workspace, feature).is_ok()
    {
        evaluations.push(with_diagnostics(
            build::evaluate_feature(
                workspace,
                host,
                feature,
                options.user.unwrap_or("dotm-import"),
            ),
            diagnostics,
        )?);
    }
    Ok(evaluations)
}

fn with_diagnostics(
    result: Result<Evaluation, build::BuildError>,
    diagnostics: &mut impl Write,
) -> Result<Evaluation, Error> {
    match result {
        Ok(result) => {
            diagnostics.write_all(&result.logs)?;
            Ok(result)
        }
        Err(error) => {
            diagnostics.write_all(&error.logs)?;
            Err(error.into())
        }
    }
}

struct Plan<'a> {
    owner: Option<Owner<'a>>,
    resources: &'a Path,
    entry: &'a str,
    inv: &'a Inventory,
    managed: &'a mut Managed,
    options: &'a Options<'a>,
    copies: Vec<Copy>,
    skipped: Vec<(String, String)>,
    retained: Vec<String>,
    mode_notes: Vec<String>,
}

impl<'a> Plan<'a> {
    fn new(
        resources: &'a Path,
        entry: &'a str,
        owner: Option<Owner<'a>>,
        inv: &'a Inventory,
        managed: &'a mut Managed,
        options: &'a Options<'a>,
    ) -> Self {
        Self {
            resources,
            entry,
            owner,
            inv,
            managed,
            options,
            copies: Vec::new(),
            skipped: Vec::new(),
            retained: Vec::new(),
            mode_notes: Vec::new(),
        }
    }

    fn prepare(
        &mut self,
        workspace: &Path,
        tree: Option<tree::TreeSource>,
        evaluations: &[Evaluation],
    ) -> Result<Option<managed::TreeWrites>, Error> {
        let root = Path::new(&self.inv.path);
        let root = source::absolute(root)
            .ok_or_else(|| io::Error::other("source returned invalid absolute path"))?;
        let basename = self
            .options
            .name
            .clone()
            .unwrap_or_else(|| root.file_name().unwrap().into());
        let inventory = &self.inv.scan.entries;
        let mut seen = std::collections::BTreeSet::new();
        if inventory
            .first()
            .is_none_or(|entry| !entry.relative.is_empty())
            || inventory.iter().any(|entry| !seen.insert(&entry.relative))
        {
            return Err(io::Error::other("invalid source inventory").into());
        }
        for item in inventory {
            let relative = Path::new(&item.relative);
            if !item.relative.is_empty()
                && source::safe_relative(relative).as_deref() != Some(relative)
            {
                return Err(io::Error::other("invalid source inventory path").into());
            }
        }
        if tree.is_some() || matches!(inventory[0].kind, EntryKind::Directory { .. }) {
            return self
                .prepare_tree(workspace, &root, &basename, tree, evaluations)
                .map(Some);
        }
        if inventory.len() != 1 {
            return Err(io::Error::other("invalid source inventory").into());
        }
        let target = self.resolve_target(&root)?;
        self.plan_entry(target, &root, &inventory[0], &basename, evaluations)?;
        Ok(None)
    }

    // An exclude applies to the recursive source only. Report independent
    // declarations even under a skipped directory, without walking its contents.
    fn excluded_declarations(
        &self,
        input: &Path,
        tree_line: Option<u64>,
        evaluations: &[Evaluation],
    ) -> BTreeSet<String> {
        let mut notes = BTreeSet::new();
        if self.inv.scan.excluded.is_empty() {
            return notes;
        }
        let excluded: BTreeSet<_> = self
            .inv
            .scan
            .excluded
            .iter()
            .map(|p| input.join(p))
            .collect();
        let mut check = |raw: &str, user: Option<&str>, file: &str, line: u64| {
            let path = if let Ok(relative) = Path::new(raw).strip_prefix("~") {
                let user = match user {
                    None if file == self.entry => &self.inv.scope_user,
                    Some("dotm-import") => &self.inv.scope_user,
                    Some(user) => user,
                    None => return,
                };
                let Some(home) = self.inv.homes.get(user) else {
                    return;
                };
                home.join(relative)
            } else {
                PathBuf::from(raw)
            };
            if path.ancestors().any(|p| excluded.contains(p)) {
                notes.insert(format!("Still declared: {} at {file}:{line}. Review this declaration to stop managing the path.", path.display()));
            }
        };
        for decl in &self.managed.declarations {
            if !decl.recursive
                && !decl.conditional
                && let Some(path) = &decl.path
            {
                check(path, decl.user.as_deref(), self.entry, decl.line as u64);
            }
        }
        for eval in evaluations {
            for decl in &eval.declarations {
                if matches!(decl.kind.as_str(), "file" | "directory" | "symlink")
                    && self.destination_includes(eval, decl)
                    && !(decl.source.is_workspace_file(self.entry)
                        && Some(decl.source.line) == tree_line)
                    && let Some(path) = declared_path(decl)
                {
                    check(
                        path,
                        decl.target_user.as_deref(),
                        &decl.source.path,
                        decl.source.line,
                    );
                }
            }
        }
        notes
    }

    fn resolve_target(&self, path: &Path) -> Result<Target, Error> {
        let scope_home = self.inv.homes.get(&self.inv.scope_user);
        Ok(
            match scope_home.and_then(|home| path.strip_prefix(home).ok()) {
                Some(relative) => Target {
                    path: if relative.as_os_str().is_empty() {
                        "~".to_owned()
                    } else {
                        format!("~/{}", source::utf8(relative)?)
                    },
                    user: if matches!(self.owner, Some(Owner::Host(_))) {
                        Some(self.inv.scope_user.clone())
                    } else {
                        None
                    },
                },
                None => Target {
                    path: source::utf8(path)?.to_owned(),
                    user: None,
                },
            },
        )
    }

    fn plan_entry(
        &mut self,
        target: Target,
        path: &Path,
        item: &source::Entry,
        basename: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        self.ensure_unambiguous(&target, path)?;
        let declarations = evaluations
            .iter()
            .flat_map(|result| result.declarations.iter().map(move |decl| (result, decl)))
            .filter(|(_, decl)| matches!(decl.kind.as_str(), "file" | "directory" | "symlink"))
            .filter(|(_, decl)| self.matches(decl, &target, path));
        let existing = self
            .managed
            .declarations
            .iter()
            .find(|decl| self.match_static(decl, &target, path));
        let expected_kind = match item.kind {
            EntryKind::File { .. } => "file",
            EntryKind::Directory { .. } => "directory",
            EntryKind::Symlink { .. } => "symlink",
        };
        if let Some(decl) = existing
            && decl.kind != expected_kind
        {
            return Err(Error::conflict(format!(
                "{}:{}: source type differs for {}",
                self.entry,
                decl.line,
                path.display()
            )));
        }
        let generated = declarations
            .clone()
            .find_map(|(_, decl)| sensitive_at(decl))
            .or_else(|| {
                existing.filter(|decl| decl.generated).map(|decl| {
                    let location = format!("{}:{}", self.entry, decl.line);
                    decl.template
                        .as_ref()
                        .map_or_else(|| location.clone(), |t| format!("{t} ({location})"))
                })
            })
            .or_else(|| {
                declarations
                    .clone()
                    .map(|(_, decl)| decl)
                    .filter(|decl| {
                        decl.source.is_workspace_file(self.entry)
                            || matches!(self.owner, Some(Owner::Feature(_) | Owner::Module(_)))
                                && existing.is_none()
                    })
                    .find_map(generated_at)
            });
        if let Some(location) = generated {
            self.skipped
                .push((target.path, format!("generated by {location}")));
            return Ok(());
        }
        // Evaluated declarations can originate in arbitrary Ruby code. Never
        // append a second declaration when its source cannot be identified.
        if declarations
            .clone()
            .any(|(_, decl)| decl.source.is_workspace_file(self.entry))
            && existing.is_none()
        {
            return Err(Error::conflict(format!(
                "{}: cannot identify an unconditional declaration for {}",
                self.entry,
                path.display()
            )));
        }
        if existing.is_none() {
            self.check_external_tree_target(&target, path, evaluations)?;
            if let Some((_, decl)) = declarations.clone().find(|(evaluation, decl)| {
                decl.source.builtin && self.destination_includes(evaluation, decl)
            }) {
                return Err(self.builtin_conflict(&decl.source, &target.path));
            }
        }
        let updated = match &item.kind {
            EntryKind::File { stamp } => {
                let (name, replace) = match existing {
                    Some(decl) => {
                        let source = decl.source.as_deref().and_then(|s| destination::declared_source(self.resources, s)).ok_or_else(|| {
                            Error::conflict(format!("{}:{}: file needs a static source inside its resource directory", self.entry, decl.line))
                        })?;
                        (source, true)
                    }
                    None if item.relative.is_empty() => (basename.to_owned(), false),
                    None => (basename.join(&item.relative), false),
                };
                self.check_name(&name)?;
                let companion = self.resources.join(&name);
                self.check_tree_overlap(&companion, None, evaluations)?;
                self.check_companion(
                    &companion,
                    existing.map(|decl| (self.entry, decl.line as u64)),
                    &target,
                    path,
                    evaluations,
                )?;
                self.copies.push(Copy {
                    path: companion,
                    relative: item.relative.clone(),
                    stamp: stamp.clone(),
                    replace,
                });
                Resource::File {
                    source: name,
                    mode: stamp.mode,
                }
            }
            EntryKind::Directory { mode } => Resource::Directory { mode: *mode },
            EntryKind::Symlink { to } => Resource::Symlink { to: to.clone() },
        };
        if existing.is_none() {
            self.managed.append(&target, &updated);
        }
        Ok(())
    }

    fn check_companion(
        &self,
        companion: &Path,
        site: Option<(&str, u64)>,
        target: &Target,
        path: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        self.check_companion_with_tree(companion, site, None, target, path, evaluations)
    }

    fn check_companion_with_tree(
        &self,
        companion: &Path,
        site: Option<(&str, u64)>,
        tree: Option<(&str, u64)>,
        target: &Target,
        path: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        self.check_configuration_input(companion, evaluations)?;
        let shared_static = self.managed.declarations.iter().any(|decl| {
            [decl.source.as_deref(), decl.metadata.as_deref()]
                .into_iter()
                .flatten()
                .filter_map(|s| destination::declared_source(self.resources, s))
                .any(|name| self.resources.join(name) == companion)
                && site != Some((self.entry, decl.line as u64))
        });
        let shared_active = evaluations.iter().flat_map(|eval| &eval.declarations).any(|decl| {
            let origin = decl.content.as_ref().map(|content| &content.origin);
            let location = Some((decl.source.path.as_str(), decl.source.line));
            !decl.source.builtin
                && matches!(origin, Some(ContentOrigin::Source { path }) if Path::new(path) == companion)
                && !((site == location || tree == location) && self.matches(decl, target, path))
        });
        if shared_static || shared_active {
            return Err(Error::conflict(format!(
                "{}: source name already declared. Choose another name with --as",
                companion.display()
            )));
        }
        Ok(())
    }

    fn check_configuration_input(
        &self,
        companion: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        let name = source::utf8(companion)?;
        if companion == Path::new(self.entry)
            || evaluations.iter().any(|evaluation| {
                evaluation.inputs.read_files.contains_key(name)
                    || evaluation.declarations.iter().any(|decl| {
                        decl.source.is_workspace_file(name)
                            || decl
                                .feature_calls
                                .iter()
                                .any(|call| call.site.is_workspace_file(name))
                    })
            })
        {
            return Err(Error::conflict(format!(
                "{name}: source is also used to evaluate the configuration"
            )));
        }
        Ok(())
    }

    fn match_static(&self, decl: &StaticDeclaration, target: &Target, absolute: &Path) -> bool {
        decl.path
            .as_deref()
            .is_some_and(|p| self.path_matches(p, decl.user.as_deref(), true, target, absolute))
    }

    fn ensure_unambiguous(&self, target: &Target, absolute: &Path) -> Result<(), Error> {
        let mut matched = false;
        for decl in &self.managed.declarations {
            if decl.path.is_none() || self.match_static(decl, target, absolute) {
                if decl.conditional || matched {
                    return Err(Error::conflict(format!(
                        "{}:{}: ambiguous declaration for {}",
                        self.entry, decl.line, target.path
                    )));
                }
                matched = true;
            }
        }
        Ok(())
    }

    fn matches(&self, decl: &Declaration, target: &Target, absolute: &Path) -> bool {
        let Some(path) = declared_path(decl) else {
            return false;
        };
        self.path_matches(
            path,
            decl.target_user.as_deref(),
            decl.source.is_workspace_file(self.entry),
            target,
            absolute,
        )
    }

    fn path_matches(
        &self,
        path: &str,
        user: Option<&str>,
        owned: bool,
        target: &Target,
        absolute: &Path,
    ) -> bool {
        if path == "~" || path.starts_with("~/") {
            let contextual = Some(self.inv.scope_user.as_str()) == user
                || (owned && user.is_none())
                || user == Some("dotm-import");
            if contextual && Path::new(&target.path) == Path::new(path) {
                return true;
            }
            let Some(home) = user.and_then(|name| self.inv.homes.get(name)) else {
                return false;
            };
            return home.join(path.get(2..).unwrap_or("").trim_start_matches('/')) == absolute;
        }
        source::absolute(Path::new(path)).as_deref() == Some(absolute)
    }

    fn check_name(&self, path: &Path) -> Result<(), Error> {
        let companion = self.resources.join(path);
        let reserved =
            destination::reserved_companion(self.managed.workspace(), &companion, self.owner);
        if source::safe_relative(path).is_none() || reserved {
            return Err(Error::conflict(format!(
                "{}: reserved or invalid source name. Choose another name with --as",
                self.resources.join(path).display()
            )));
        }
        Ok(())
    }
}

fn declared_path(declaration: &Declaration) -> Option<&str> {
    declaration
        .arguments
        .first()
        .and_then(|value| value.get("value").unwrap_or(value).as_str())
}

fn generated_at(declaration: &Declaration) -> Option<String> {
    let location = || format!("{}:{}", declaration.source.path, declaration.source.line);
    match declaration.content.as_ref().map(|content| &content.origin) {
        Some(ContentOrigin::Template { path }) => Some(format!("{path} ({})", location())),
        Some(ContentOrigin::Literal) => Some(location()),
        _ => None,
    }
}

fn sensitive_at(declaration: &Declaration) -> Option<String> {
    if matches!(
        declaration.content.as_ref().map(|content| &content.data),
        Some(FileData::Sensitive { .. })
    ) {
        generated_at(declaration)
    } else {
        None
    }
}
