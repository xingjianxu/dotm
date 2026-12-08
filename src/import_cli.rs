use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use dotm::build::{self, BuildErrorKind, ContentOrigin, Declaration, Evaluation, FileData};
use dotm::config::{self, ConfigPaths};
use dotm::state::StatePaths;
use dotm::transport::ssh;

mod managed;
mod secret;
mod source;

use managed::{Copy, Managed, Resource, Target};
use source::{EntryKind, Inventory, Reader, Request};

pub(super) const USAGE: &str = "dotm import <path> (--to-host <name> | --to-feature <name>) [--host <name>] [--user <account>] [--as <relative-name> | --secret <name>] [--sudo]";

pub(super) fn run(arguments: &[OsString]) -> io::Result<u8> {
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

struct Error(u8, String);

impl Error {
    fn usage(message: &str) -> Self {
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

#[derive(Clone, Copy)]
enum Owner<'a> {
    Host(&'a str),
    Feature(&'a str),
}

impl Owner<'_> {
    fn resource_dir(&self) -> PathBuf {
        match self {
            Self::Host(name) => Path::new("hosts").join(name),
            Self::Feature(name) => Path::new("features").join(name),
        }
    }

    fn entry(&self, workspace: &Path) -> Result<String, Error> {
        Ok(match self {
            Self::Host(name) => build::find_host_entry(workspace, name)?,
            Self::Feature(name) => build::find_feature_entry(workspace, name)?,
        }
        .path)
    }
}

struct Options<'a> {
    source: &'a str,
    owner: Owner<'a>,
    host: Option<&'a str>,
    user: Option<&'a str>,
    name: Option<PathBuf>,
    secret: Option<&'a str>,
    sudo: bool,
}

impl<'a> Options<'a> {
    fn parse(arguments: &'a [OsString]) -> Result<Self, Error> {
        let mut source = None;
        let mut owner = None;
        let mut host = None;
        let mut user = None;
        let mut name = None;
        let mut secret = None;
        let mut sudo = false;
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
                "--to-host" if owner.is_none() => owner = Some(Owner::Host(value()?)),
                "--to-feature" if owner.is_none() => owner = Some(Owner::Feature(value()?)),
                "--host" if host.is_none() => host = Some(value()?),
                "--user" if user.is_none() => user = Some(value()?),
                "--as" if name.is_none() => {
                    name = Some(source::safe_relative(Path::new(value()?)).ok_or_else(|| {
                        Error::usage("--as must be relative and contain no '..' components")
                    })?);
                }
                "--secret" if secret.is_none() => secret = Some(value()?),
                "--sudo" if !sudo => sudo = true,
                "--" if source.is_none() => {
                    source = Some(value()?);
                    if arguments.next().is_some() {
                        return Err(Error::usage("expected one source path"));
                    }
                }
                path if !path.is_empty() && !path.starts_with('-') && source.is_none() => {
                    source = Some(path)
                }
                _ => return Err(Error::usage("unexpected or repeated import option")),
            }
        }
        let owner =
            owner.ok_or_else(|| Error::usage("select one host or feature as the import owner"))?;
        if let Some(item) = secret {
            if !matches!(owner, Owner::Host(_)) || name.is_some() {
                return Err(Error::usage(
                    "--secret requires --to-host and cannot be combined with --as",
                ));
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
            source: source.ok_or_else(|| Error::usage("missing source path"))?,
            owner,
            host,
            user,
            name,
            secret,
            sudo,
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
    let entry = options.owner.entry(&workspace)?;
    let resources = options.owner.resource_dir();
    let directory = workspace.join(&resources);
    managed::ensure_parents(&workspace, &directory, false)?;
    let mut managed = Managed::open(directory.join("imports.rb"))?;

    let source_host = match options.host {
        Some(name) => name.to_owned(),
        None => config::effective_host(&settings.machine, &StatePaths::default())?.name,
    };
    let mut diagnostics = io::stderr().lock();
    let mut evaluations = evaluate(&workspace, &source_host, &options, &mut diagnostics)?;
    let host = if let Some(alias) = options.host {
        let addresses = ssh::addresses(&workspace, &mut diagnostics)?;
        Some((alias.to_owned(), addresses.get(alias).copied()))
    } else {
        None
    };
    drop(diagnostics);
    let reader = Reader {
        host,
        sudo: options.sudo,
    };
    let path =
        if options.host.is_none() && !(options.source == "~" || options.source.starts_with("~/")) {
            let absolute = std::env::current_dir()?.join(options.source);
            source::utf8(&absolute)?.to_owned()
        } else {
            options.source.to_owned()
        };
    let inv: Inventory = reader.request(Request::Inventory {
        path,
        user: options.user.map(str::to_owned),
        local_home: options.host.is_none(),
        accounts: evaluations
            .iter()
            .flat_map(|evaluation| evaluation.declarations.iter())
            .filter_map(|decl| decl.target_user.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
    })?;
    let mut plan = Plan {
        resources: &resources,
        entry: &entry,
        inv: &inv,
        managed: &mut managed,
        options: &options,
        copies: Vec::new(),
        skipped: Vec::new(),
    };
    if options.secret.is_some() {
        return plan.import_secret(&workspace, &reader, &mut evaluations, output);
    }
    plan.prepare(&evaluations)?;
    let Plan {
        mut copies,
        skipped,
        ..
    } = plan;
    managed::validate_copies(&workspace, &mut copies)?;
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
    managed::commit(&workspace, copies, bytes, &managed)?;
    for (path, reason) in &skipped {
        writeln!(output, "Skipped {path}: {reason}")?;
    }
    writeln!(
        output,
        "Imported {} entries into {} ({copied} file sources, {} skipped)",
        inv.entries.len() - skipped.len(),
        resources.display(),
        skipped.len()
    )?;
    Ok(())
}

fn evaluate(
    workspace: &Path,
    host: &str,
    options: &Options<'_>,
    diagnostics: &mut impl Write,
) -> Result<Vec<Evaluation>, Error> {
    let mut evaluations = Vec::new();
    if let Owner::Host(owner) = options.owner {
        evaluations.push(with_diagnostics(
            build::evaluate_for_import(workspace, owner),
            diagnostics,
        )?);
        if owner == host {
            return Ok(evaluations);
        }
    }
    match build::evaluate_for_import(workspace, host) {
        Err(error) if error.kind == BuildErrorKind::MissingHostEntry => {}
        result => evaluations.push(with_diagnostics(result, diagnostics)?),
    }
    if let Owner::Feature(name) = options.owner
        && !evaluations.iter().any(|evaluation| {
            evaluation
                .active_features
                .iter()
                .any(|active| active == name)
        })
    {
        // A feature in isolation needs a context for its relative declarations.
        // No user name from this synthetic context is persisted in the workspace.
        let user = options.user.unwrap_or("dotm-import");
        evaluations.push(with_diagnostics(
            build::evaluate_feature(workspace, host, name, user),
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
    resources: &'a Path,
    entry: &'a str,
    inv: &'a Inventory,
    managed: &'a mut Managed,
    options: &'a Options<'a>,
    copies: Vec<Copy>,
    skipped: Vec<(String, String)>,
}

impl Plan<'_> {
    fn prepare(&mut self, evaluations: &[Evaluation]) -> Result<(), Error> {
        let root = Path::new(&self.inv.path);
        let root = source::absolute(root)
            .ok_or_else(|| io::Error::other("source returned invalid absolute path"))?;
        let basename = self
            .options
            .name
            .clone()
            .unwrap_or_else(|| root.file_name().unwrap().into());
        let inventory = &self.inv.entries;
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
            let path = if item.relative.is_empty() {
                root.clone()
            } else {
                root.join(relative)
            };
            let target = self.resolve_target(&path)?;
            self.plan_entry(target, &path, item, &basename, evaluations)?;
        }
        Ok(())
    }

    fn resolve_target(&self, path: &Path) -> Result<Target, Error> {
        let scope_home = self
            .inv
            .scope_user
            .as_ref()
            .and_then(|user| self.inv.homes.get(user));
        Ok(
            match scope_home.and_then(|home| path.strip_prefix(home).ok()) {
                Some(relative) => Target {
                    path: if relative.as_os_str().is_empty() {
                        "~".to_owned()
                    } else {
                        format!("~/{}", source::utf8(relative)?)
                    },
                    user: if matches!(self.options.owner, Owner::Host(_)) {
                        self.inv.scope_user.clone()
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
        let imports = self.resources.join("imports.rb");
        let declarations = evaluations
            .iter()
            .flat_map(|result| &result.declarations)
            .filter(|decl| matches!(decl.kind.as_str(), "file" | "directory" | "symlink"))
            .filter(|decl| self.matches(decl, &target, path));
        let owned: Vec<_> = declarations
            .clone()
            .filter(|decl| {
                Path::new(&decl.source.path) == imports || decl.source.path == self.entry
            })
            .collect();
        let handwritten: Vec<_> = owned
            .iter()
            .copied()
            .filter(|decl| decl.source.path == self.entry)
            .collect();

        let expected_kind = match item.kind {
            EntryKind::File { .. } => "file",
            EntryKind::Directory { .. } => "directory",
            EntryKind::Symlink { .. } => "symlink",
        };
        let mut matching = self.managed.records.keys().filter(|record| {
            **record == target
                || owned.iter().any(|decl| {
                    Path::new(&decl.source.path) == imports
                        && declared_path(decl) == Some(&record.path)
                        && record
                            .user
                            .as_ref()
                            .is_none_or(|user| decl.target_user.as_ref() == Some(user))
                })
        });
        let existing_target = matching.next().cloned();
        if matching.next().is_some() {
            return Err(Error::conflict(format!(
                "{}: multiple managed import declarations match",
                path.display()
            )));
        }
        let target = existing_target.unwrap_or_else(|| target.clone());
        let existing = self.managed.records.get(&target);
        let generated = declarations
            .clone()
            .find_map(sensitive_at)
            .or_else(|| handwritten.iter().copied().find_map(generated_at))
            .or_else(|| {
                let check_inherited = matches!(self.options.owner, Owner::Feature(_))
                    && existing.is_none()
                    && handwritten.is_empty();
                check_inherited
                    .then(|| declarations.clone().find_map(generated_at))
                    .flatten()
            });
        if let Some(location) = generated {
            self.skipped
                .push((target.path, format!("generated by {location}")));
            return Ok(());
        }

        if handwritten.iter().any(|decl| decl.kind != expected_kind) {
            return Err(Error::conflict(format!(
                "{}: source type differs from declaration in {}",
                path.display(),
                self.entry
            )));
        }
        if existing.is_none()
            && owned
                .iter()
                .any(|decl| Path::new(&decl.source.path) == imports)
        {
            return Err(Error::conflict(format!(
                "{}: already imported with a different user or path spelling",
                path.display()
            )));
        }
        let updated = match &item.kind {
            EntryKind::File { stamp } => {
                let origins: std::collections::BTreeSet<_> = handwritten
                    .iter()
                    .filter_map(
                        |decl| match decl.content.as_ref().map(|content| &content.origin) {
                            Some(ContentOrigin::Source { path }) => Some(Path::new(path)),
                            _ => None,
                        },
                    )
                    .collect();
                if origins.len() > 1 || (existing.is_some() && !origins.is_empty()) {
                    return Err(Error::conflict(format!(
                        "{}: multiple declarations use different sources in {}",
                        path.display(),
                        self.entry
                    )));
                }
                let (name, replace) = if let Some(src) = origins.first() {
                    (
                        src.strip_prefix(self.resources)
                            .map_err(|_| {
                                Error::conflict(format!(
                                    "{}: declared source lies outside {}",
                                    src.display(),
                                    self.resources.display()
                                ))
                            })?
                            .to_owned(),
                        true,
                    )
                } else {
                    match existing {
                        Some(Resource::File { source, .. }) => (source.clone(), true),
                        Some(_) => {
                            return Err(Error::conflict(format!(
                                "{}: imported source type has changed",
                                path.display()
                            )));
                        }
                        None if item.relative.is_empty() => (basename.to_owned(), false),
                        None => (basename.join(&item.relative), false),
                    }
                };
                self.check_name(&name)?;
                let companion = self.resources.join(&name);
                if !replace
                    && evaluations
                        .iter()
                        .flat_map(|evaluation| &evaluation.declarations)
                        .any(|declaration| {
                            matches!(declaration.content.as_ref().map(|content| &content.origin),
                        Some(ContentOrigin::Source { path }) if Path::new(path) == companion)
                        })
                {
                    return Err(Error::conflict(format!(
                        "{}: source name is already declared. Choose another name with --as",
                        companion.display()
                    )));
                }
                let other_record = self.managed.records.iter().find(|(other, resource)| {
                    **other != target
                        && matches!(resource, Resource::File { source, .. } if *source == name)
                });
                if let Some((other, _)) = other_record {
                    return Err(Error::conflict(format!(
                        "{}: source name is already used by {}. Choose another name with --as",
                        self.resources.join(&name).display(),
                        other.path
                    )));
                }
                self.copies.push(Copy {
                    path: self.resources.join(&name),
                    relative: item.relative.clone(),
                    stamp: stamp.clone(),
                    replace,
                });
                if !origins.is_empty() {
                    return Ok(());
                }
                Resource::File {
                    source: name,
                    mode: stamp.mode,
                }
            }
            EntryKind::Directory { mode } => Resource::Directory { mode: *mode },
            EntryKind::Symlink { to } => Resource::Symlink { to: to.clone() },
        };
        if !handwritten.is_empty() && expected_kind != "file" {
            self.skipped
                .push((target.path, format!("already declared in {}", self.entry)));
        } else {
            if existing
                .is_some_and(|old| std::mem::discriminant(old) != std::mem::discriminant(&updated))
            {
                return Err(Error::conflict(format!(
                    "{}: imported source type has changed",
                    path.display()
                )));
            }
            self.managed.records.insert(target, updated);
        }
        Ok(())
    }

    fn matches(&self, decl: &Declaration, target: &Target, absolute: &Path) -> bool {
        let Some(path) = declared_path(decl) else {
            return false;
        };
        if path == "~" || path.starts_with("~/") {
            let in_selected_feature = matches!(self.options.owner, Owner::Feature(_))
                && (decl.source.path == self.entry
                    || Path::new(&decl.source.path) == self.resources.join("imports.rb"));
            let contextual = in_selected_feature
                || self.inv.scope_user.as_deref() == decl.target_user.as_deref()
                || decl.target_user.as_deref() == Some("dotm-import");
            if contextual && target.path == path {
                return true;
            }
            let Some(home) = decl
                .target_user
                .as_ref()
                .and_then(|name| self.inv.homes.get(name))
            else {
                return false;
            };
            return home.join(path.get(2..).unwrap_or("").trim_start_matches('/')) == absolute;
        }
        source::absolute(Path::new(path)).as_deref() == Some(absolute)
    }

    fn check_name(&self, path: &Path) -> Result<(), Error> {
        let reserved = path
            .components()
            .next()
            .and_then(|part| part.as_os_str().to_str())
            .is_some_and(|first| {
                matches!(first, "imports.rb" | "host.rb" | "feature.rb" | ".git")
                    || (first == "secrets" && matches!(self.options.owner, Owner::Host(_)))
            });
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
