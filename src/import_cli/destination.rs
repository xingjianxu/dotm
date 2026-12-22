use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::{Error, managed, source};
use dotm::build::{self, BuildErrorKind, Evaluation};
use dotm::config::WORKSPACE_CURRENT;

#[derive(Clone, Copy)]
pub(super) enum Owner<'a> {
    Host(&'a str),
    Feature(&'a str),
    Module(&'a str),
}

impl Owner<'_> {
    pub fn resource_dir(self) -> PathBuf {
        match self {
            Self::Host(name) => Path::new("hosts").join(name),
            Self::Feature(name) => Path::new("features").join(name),
            Self::Module(name) => Path::new("modules").join(name),
        }
    }
}

pub(super) fn relative(workspace: &Path, value: &str) -> Result<PathBuf, Error> {
    let path = std::env::current_dir()?.join(value);
    let mut cleaned = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                // A link before ".." would change what the user's path denotes.
                if cleaned.starts_with(workspace) {
                    managed::ensure_parents(workspace, &cleaned, false)?;
                }
                cleaned.pop();
            }
            Component::CurDir => {}
            _ => cleaned.push(part),
        }
    }
    let relative = cleaned
        .strip_prefix(workspace)
        .map_err(|_| Error::usage("destination must be inside the selected workspace"))?;
    if relative.extension().is_none_or(|ext| ext != "rb")
        || relative.components().any(|p| p.as_os_str() == ".git")
    {
        return Err(Error::usage(
            "destination must be a workspace Ruby file ending in .rb",
        ));
    }
    if relative.starts_with("keys") || relative.starts_with("secrets") {
        return Err(Error::conflict(
            "the workspace keys and secrets directories are reserved",
        ));
    }
    if relative.starts_with(WORKSPACE_CURRENT) {
        return Err(Error::conflict(
            "the workspace .current directory is reserved",
        ));
    }
    Ok(relative.to_owned())
}

pub(super) fn classify<'a>(
    workspace: &Path,
    entry: &'a Path,
) -> Result<(Option<Owner<'a>>, PathBuf), Error> {
    let parent = entry.parent().expect("Ruby destination parent");
    let path = source::utf8(entry)?;
    let parts: Vec<_> = path.split('/').collect();
    let (owner, standard, found) = if let Some(tail) = path.strip_prefix("modules/") {
        let (name, standard) = module_owner(workspace, tail)?;
        (
            Owner::Module(name),
            standard,
            build::find_module_entry(workspace, name),
        )
    } else {
        let (collection, name, standard) = match parts.as_slice() {
            [c @ ("hosts" | "features"), file] => (*c, file.strip_suffix(".rb").unwrap(), true),
            [c @ ("hosts" | "features"), name, tail @ ..] => (
                *c,
                *name,
                matches!(
                    (*c, tail),
                    ("hosts", ["host.rb"]) | ("features", ["feature.rb"])
                ),
            ),
            _ => return Ok((None, parent.to_owned())),
        };
        match collection {
            "hosts" => (
                Owner::Host(name),
                standard,
                build::find_host_entry(workspace, name),
            ),
            "features" => (
                Owner::Feature(name),
                standard,
                build::find_feature_entry(workspace, name),
            ),
            _ => unreachable!(),
        }
    };
    match found {
        Ok(found) if standard && Path::new(&found.path) != entry => {
            return Err(Error::conflict(format!(
                "{}: alternate entry already exists at {}",
                entry.display(),
                found.path
            )));
        }
        Err(e) if e.kind == BuildErrorKind::DuplicateHostEntry => {
            return Err(Error::conflict(e.to_string()));
        }
        Err(e) if e.kind != BuildErrorKind::MissingHostEntry => return Err(e.into()),
        _ => {}
    }
    let resources = if standard {
        owner.resource_dir()
    } else {
        parent.to_owned()
    };
    Ok((Some(owner), resources))
}

pub(super) fn resolve_module_destination<'a>(
    workspace: &Path,
    entry: &str,
    owner: Option<Owner<'a>>,
    resources: PathBuf,
    evaluations: &[Evaluation],
) -> Result<(Option<Owner<'a>>, PathBuf), Error> {
    let Some(module @ Owner::Module(_)) = owner else {
        return Ok((owner, resources));
    };
    if resources != module.resource_dir() {
        return Ok((owner, resources));
    }

    let path = Path::new(entry);
    let parent = path.parent().expect("Ruby destination parent");
    let modules = evaluations
        .iter()
        .flat_map(|evaluation| &evaluation.workspace_module_entries);
    if parent != Path::new("modules")
        && resources != parent
        && evaluations
            .iter()
            .flat_map(|evaluation| &evaluation.workspace_includes)
            .any(|include| include == entry)
    {
        if modules.clone().any(|module| module == entry) {
            return Err(Error::conflict(format!(
                "{entry}: used as both a module entry and an included file with different resource directories"
            )));
        }
        return Ok((None, parent.to_owned()));
    }

    if fs::symlink_metadata(workspace.join(path))
        .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
    {
        let child = modules
            .map(PathBuf::from)
            .find(|child| child != path && child.starts_with(&resources));
        let child = match child {
            Some(child) => Some(child),
            None => namespace_child(workspace, &resources)?,
        };
        if let Some(child) = child {
            return Err(Error::conflict(format!(
                "{entry}: creating a module here would hide the module at {}",
                child.display()
            )));
        }
    }
    Ok((owner, resources))
}

fn namespace_child(workspace: &Path, directory: &Path) -> io::Result<Option<PathBuf>> {
    let path = workspace.join(directory);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let child = directory.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            if let Some(path) = namespace_child(workspace, &child)? {
                return Ok(Some(path));
            }
        } else if child.extension().is_some_and(|ext| ext == "rb") {
            return Ok(Some(child));
        }
    }
    Ok(None)
}

fn module_owner<'a>(workspace: &Path, tail: &'a str) -> Result<(&'a str, bool), Error> {
    let name = tail
        .strip_suffix("/module.rb")
        .unwrap_or_else(|| tail.strip_suffix(".rb").unwrap());
    for (index, _) in name.match_indices('/') {
        let ancestor = &name[..index];
        match build::find_module_entry(workspace, ancestor) {
            Ok(_) => return Ok((ancestor, false)),
            Err(error) if error.kind == BuildErrorKind::MissingHostEntry => {}
            Err(error) if error.kind == BuildErrorKind::DuplicateHostEntry => {
                return Err(Error::conflict(error.to_string()));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok((name, true))
}

/// Data must not occupy a path the workspace interprets as configuration or
/// encrypted material, regardless of which declaration file requested it.
pub(super) fn reserved_companion(workspace: &Path, path: &Path, owner: Option<Owner<'_>>) -> bool {
    let parts: Vec<_> = path.iter().filter_map(|p| p.to_str()).collect();
    parts.contains(&".git")
        || match parts.as_slice() {
            ["hosts.rb" | "keys" | "secrets" | WORKSPACE_CURRENT, ..] => true,
            ["modules", ..] => reserved_module_companion(workspace, path, owner),
            ["hosts" | "features", name, ..] if name.ends_with(".rb") => true,
            ["hosts", _, "host.rb", ..] | ["features", _, "feature.rb", ..] => true,
            _ => false,
        }
}

fn reserved_module_companion(workspace: &Path, path: &Path, owner: Option<Owner<'_>>) -> bool {
    if let Some(owner @ Owner::Module(_)) = owner
        && let Ok(resource) = path.strip_prefix(owner.resource_dir())
    {
        return resource.starts_with("module.rb");
    }
    path.ancestors()
        .filter_map(|prefix| prefix.strip_prefix("modules").ok()?.to_str())
        .filter(|prefix| prefix.ends_with(".rb"))
        .any(|prefix| match module_owner(workspace, prefix) {
            Ok((_, standard)) => standard,
            Err(_) => true,
        })
}

/// Resolve a handwritten source with the same lexical path rules as the Ruby
/// evaluator. Only the normalized path beneath its resource directory is used.
pub(super) fn declared_source(directory: &Path, source: &str) -> Option<PathBuf> {
    let source = Path::new(source);
    if source.is_absolute() {
        return None;
    }
    let base = Path::new("/").join(directory);
    let mut absolute = base.clone();
    for part in source.components() {
        match part {
            Component::Normal(part) => absolute.push(part),
            Component::ParentDir => {
                absolute.pop();
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    super::source::safe_relative(absolute.strip_prefix(base).ok()?)
}
