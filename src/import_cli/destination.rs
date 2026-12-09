use std::path::{Component, Path, PathBuf};

use super::{Error, managed, source};
use dotm::build::{self, BuildErrorKind};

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
    Ok(relative.to_owned())
}

pub(super) fn classify<'a>(
    workspace: &Path,
    entry: &'a Path,
) -> Result<(Option<Owner<'a>>, PathBuf), Error> {
    let parent = entry.parent().expect("Ruby destination parent");
    let parts: Vec<_> = source::utf8(entry)?.split('/').collect();
    let (collection, name, standard) = match parts.as_slice() {
        [c @ ("hosts" | "features" | "modules"), file] => {
            (*c, file.strip_suffix(".rb").unwrap(), true)
        }
        [c @ ("hosts" | "features" | "modules"), name, tail @ ..] => (
            *c,
            *name,
            matches!(
                (*c, tail),
                ("hosts", ["host.rb"]) | ("features", ["feature.rb"]) | ("modules", ["module.rb"])
            ),
        ),
        _ => return Ok((None, parent.to_owned())),
    };
    let (owner, found) = match collection {
        "hosts" => (Owner::Host(name), build::find_host_entry(workspace, name)),
        "features" => (
            Owner::Feature(name),
            build::find_feature_entry(workspace, name),
        ),
        "modules" => (
            Owner::Module(name),
            build::find_module_entry(workspace, name),
        ),
        _ => unreachable!(),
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
    if matches!(owner, Owner::Host(_)) && entry.starts_with(owner.resource_dir().join("secrets")) {
        return Err(Error::conflict(
            "the host secrets directory is reserved for encrypted items",
        ));
    }
    let resources = if standard {
        owner.resource_dir()
    } else {
        parent.to_owned()
    };
    Ok((Some(owner), resources))
}

/// Data must not occupy a path the workspace interprets as configuration or
/// encrypted material, regardless of which declaration file requested it.
pub(super) fn reserved_companion(path: &Path) -> bool {
    let parts: Vec<_> = path.iter().filter_map(|p| p.to_str()).collect();
    parts.contains(&".git")
        || match parts.as_slice() {
            ["hosts.rb", ..] | ["hosts", _, "secrets", ..] => true,
            ["hosts" | "features" | "modules", name, ..] if name.ends_with(".rb") => true,
            ["hosts", _, "host.rb", ..]
            | ["features", _, "feature.rb", ..]
            | ["modules", _, "module.rb", ..] => true,
            _ => false,
        }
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
