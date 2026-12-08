use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use nix::unistd::{Group, User};
use serde_json::Value;

use crate::build::{ContentOrigin, Declaration, Priority};
use crate::bundle::{BlobContent, VerifiedBundle};

use super::{
    DeferredResource, DesiredKind, DesiredResource, Issue, Plan, ResourceKind, Source, TargetUser,
};

type FileDeclaration = Declaration<BlobContent>;

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
enum Rank {
    Default,
    Normal,
    Force,
}

impl From<&Priority> for Rank {
    fn from(priority: &Priority) -> Self {
        match priority {
            Priority::Default => Self::Default,
            Priority::Normal => Self::Normal,
            Priority::Force => Self::Force,
        }
    }
}

struct Located<'a> {
    declaration: &'a FileDeclaration,
    kind: ResourceKind,
    rank: Rank,
    user: Option<TargetUser>,
}

pub(super) struct Candidate<'a, T> {
    declaration: &'a FileDeclaration,
    rank: Rank,
    value: T,
    origin: Option<&'a ContentOrigin>,
}

impl<T> Candidate<'_, T> {
    fn source(&self) -> Source {
        source(self.declaration, self.origin)
    }

    fn precedence(&self, other: &Self) -> Ordering {
        self.rank.cmp(&other.rank).then_with(|| {
            let left = &self.declaration.feature_calls;
            let right = &other.declaration.feature_calls;
            for (left, right) in left.iter().zip(right) {
                let order = left.order.cmp(&right.order);
                if order != Ordering::Equal {
                    return order;
                }
            }
            // A direct declaration takes precedence over descendants of the same call.
            right.len().cmp(&left.len())
        })
    }
}

struct Selection<T> {
    value: T,
    index: usize,
    sources: Vec<Source>,
}

fn choose<'a, T: Eq>(
    candidates: &'a [Candidate<'_, T>],
    path: &Path,
    attribute: &'static str,
) -> Result<Option<Selection<&'a T>>, Issue> {
    let Some((index, winner)) = candidates
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.precedence(b))
    else {
        return Ok(None);
    };
    let mut sources = vec![winner.source()];
    if winner.rank == Rank::Force {
        let forced = candidates
            .iter()
            .filter(|candidate| candidate.rank == Rank::Force);
        let conflict = forced.clone().any(|other| other.value != winner.value);
        sources = forced.map(Candidate::source).collect();
        if conflict {
            let mut issue = Issue::at(path, attribute, "conflicting forced values");
            issue.sources = sources;
            return Err(issue);
        }
    }
    Ok(Some(Selection {
        value: &winner.value,
        index,
        sources,
    }))
}

pub(super) fn resources(
    bundle: &VerifiedBundle,
    report: &mut Plan,
) -> BTreeMap<PathBuf, Option<DesiredResource>> {
    let mut by_path = BTreeMap::<_, Vec<_>>::new();
    let mut by_pending_user = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
    for declaration in &bundle.manifest.declarations {
        let kind = match declaration.kind.as_str() {
            "file" => ResourceKind::File,
            "directory" => ResourceKind::Directory,
            "symlink" => ResourceKind::Symlink,
            _ => continue,
        };
        let args = declaration.arguments.as_slice();
        let Some((path, rank)) = (match args {
            [value] => prioritized(value).and_then(|(value, rank)| Some((value.as_str()?, rank))),
            _ => None,
        }) else {
            invalid(
                report,
                declaration,
                None,
                "path",
                "expected one target path",
            );
            continue;
        };
        let user = if path == "~" || path.starts_with("~/") {
            if path.contains('\0')
                || Path::new(path)
                    .components()
                    .any(|part| part == Component::ParentDir)
            {
                invalid(
                    report,
                    declaration,
                    Some(Path::new(path)),
                    "path",
                    "invalid home-relative path",
                );
                continue;
            }
            let deferred_before = report.deferred_resources.len();
            let Some(user) = resolve_user(declaration, Path::new(path), report) else {
                if let Some(dependency) = report.deferred_resources.get(deferred_before) {
                    let path: PathBuf = Path::new(path).components().collect();
                    by_pending_user
                        .entry(dependency.account.clone())
                        .or_default()
                        .entry(path)
                        .or_default()
                        .push(Located {
                            declaration,
                            kind,
                            rank,
                            user: None,
                        });
                }
                continue;
            };
            user
        } else {
            None
        };
        let Some(path) = absolute_path(path, user.as_ref()) else {
            invalid(
                report,
                declaration,
                Some(Path::new(path)),
                "path",
                "expected an absolute or home-relative path without '..'",
            );
            continue;
        };
        by_path.entry(path).or_default().push(Located {
            declaration,
            kind,
            rank,
            user,
        });
    }
    let deferred_paths = check_pending_paths(bundle, &by_pending_user, &by_path, report);
    by_path
        .into_iter()
        .filter_map(|(path, candidates)| {
            let non_directory = path
                .ancestors()
                .skip(1)
                .find(|parent| matches!(deferred_paths.get(*parent), Some((_, false))));
            if let Some(parent) = non_directory {
                let mut issue = Issue::at(
                    &path,
                    "type",
                    format!("declared parent {} is not a directory", parent.display()),
                );
                issue.sources = candidates
                    .iter()
                    .map(|item| source(item.declaration, None))
                    .collect();
                report.errors.push(issue);
                return None;
            }
            let pending = path
                .ancestors()
                .find_map(|path| deferred_paths.get_key_value(path));
            if let Some((ancestor, &(account, _))) = pending {
                // Forced type conflicts within this group survive any additional declarations.
                if let Err(issue) = select_type(&path, &candidates) {
                    report.errors.push(issue);
                }
                report.deferred_resources.push(DeferredResource {
                    account: account.to_owned(),
                    attribute: if ancestor == &path { "path" } else { "parent" },
                    path,
                    sources: candidates
                        .iter()
                        .map(|item| source(item.declaration, None))
                        .collect(),
                });
                return None;
            }
            let resource = merge(bundle, &path, &candidates, true, report);
            Some((path, resource))
        })
        .collect()
}

// Until a home is known, an absolute path ending in the relative components may
// merge with those declarations. Compare properties only once that type can be
// determined, and defer its absolute path and descendants as well.
fn check_pending_paths<'a>(
    bundle: &VerifiedBundle,
    by_user: &'a BTreeMap<String, BTreeMap<PathBuf, Vec<Located<'_>>>>,
    absolute: &BTreeMap<PathBuf, Vec<Located<'_>>>,
    report: &mut Plan,
) -> BTreeMap<PathBuf, (&'a str, bool)> {
    let mut deferred = BTreeMap::new();
    for (user, resources) in by_user {
        let mut non_directories = BTreeMap::<PathBuf, Vec<Source>>::new();
        for (path, candidates) in resources {
            if let Some((parent, sources)) = path
                .ancestors()
                .skip(1)
                .find_map(|parent| non_directories.get_key_value(parent))
            {
                let mut issue = Issue::at(
                    path,
                    "type",
                    format!("declared parent {} is not a directory", parent.display()),
                );
                issue.sources.clone_from(sources);
                issue
                    .sources
                    .extend(candidates.iter().map(|item| source(item.declaration, None)));
                report.errors.push(issue);
            }

            let relative = path
                .strip_prefix("~")
                .expect("pending path is home-relative");
            let mut may_alias = false;
            let mut may_be_directory = false;
            let relative_directory = candidates
                .iter()
                .any(|item| item.kind == ResourceKind::Directory);
            for (absolute_path, items) in
                absolute.iter().filter(|(path, _)| path.ends_with(relative))
            {
                let absolute_directory = items
                    .iter()
                    .any(|item| item.kind == ResourceKind::Directory);
                let directory_possible = relative_directory || absolute_directory;
                deferred
                    .entry(absolute_path.clone())
                    .and_modify(|(_, possible)| *possible |= directory_possible)
                    .or_insert((user.as_str(), directory_possible));
                may_alias = true;
                may_be_directory |= absolute_directory;
            }

            if may_alias {
                match select_type(path, candidates) {
                    Ok(Some(selected))
                        if selected.value != ResourceKind::Directory && !may_be_directory =>
                    {
                        non_directories.insert(path.to_owned(), selected.sources);
                    }
                    Err(issue) => report.errors.push(issue),
                    _ => {}
                }
            } else if let Some(mut resource) = merge(bundle, path, candidates, false, report)
                && resource.kind.kind() != ResourceKind::Directory
            {
                non_directories.insert(
                    path.to_owned(),
                    resource
                        .sources
                        .remove("type")
                        .expect("selected resource type has sources"),
                );
            }
        }
    }
    deferred
}

fn select_type(path: &Path, all: &[Located<'_>]) -> Result<Option<Selection<ResourceKind>>, Issue> {
    let types: Vec<_> = all
        .iter()
        .map(|candidate| Candidate {
            declaration: candidate.declaration,
            rank: candidate.rank,
            value: candidate.kind,
            origin: None,
        })
        .collect();
    choose(&types, path, "type").map(|selected| {
        selected.map(|selected| Selection {
            value: *selected.value,
            index: selected.index,
            sources: selected.sources,
        })
    })
}

fn merge(
    bundle: &VerifiedBundle,
    path: &Path,
    all: &[Located<'_>],
    locate_user: bool,
    report: &mut Plan,
) -> Option<DesiredResource> {
    let selected = select_type(path, all)
        .map_err(|issue| report.errors.push(issue))
        .ok()??;
    let winner = selected.index;
    let mut sources = BTreeMap::from([("type", selected.sources)]);
    let selected = selected.value;

    let errors_before = report.errors.len();
    let incomplete_before = report.incomplete_reasons.len();
    let same_type: Vec<_> = all
        .iter()
        .filter(|c| c.kind == selected)
        .map(|c| c.declaration)
        .collect();
    let valid_attributes: &[_] = if selected == ResourceKind::Symlink {
        &["to"]
    } else {
        &["mode", "owner", "group"]
    };
    for declaration in &same_type {
        for attribute in declaration.attributes.keys() {
            if !valid_attributes.contains(&attribute.as_str()) {
                invalid(
                    report,
                    declaration,
                    Some(path),
                    "attribute",
                    format!("unsupported {selected:?} attribute {attribute:?}"),
                );
            }
        }
    }
    let kind = match selected {
        ResourceKind::File => {
            let contents = same_type
                .iter()
                .filter_map(|&declaration| {
                    let content = declaration.content.as_ref()?;
                    let Some(bytes) = bundle.blobs.get(&content.blob) else {
                        invalid(
                            report,
                            declaration,
                            Some(path),
                            "content",
                            "missing verified content",
                        );
                        return None;
                    };
                    Some(Candidate {
                        declaration,
                        rank: (&content.priority).into(),
                        value: bytes.as_slice(),
                        origin: Some(&content.origin),
                    })
                })
                .collect::<Vec<_>>();
            let content = select(&contents, path, "content", &mut sources, report)
                .map(|bytes| bytes.to_vec());
            DesiredKind::File { content }
        }
        ResourceKind::Directory => DesiredKind::Directory,
        ResourceKind::Symlink => {
            let targets = attributes(
                &same_type,
                path,
                "to",
                |value| {
                    value
                        .as_str()
                        .filter(|target| !target.is_empty() && !target.contains('\0'))
                        .map(str::to_owned)
                        .ok_or("expected a nonempty link target".into())
                },
                report,
            );
            let to = select(&targets, path, "to", &mut sources, report).cloned();
            let Some(to) = to else {
                if report.errors.len() == errors_before {
                    invalid(
                        report,
                        all[winner].declaration,
                        Some(path),
                        "to",
                        "missing link target",
                    );
                }
                return None;
            };
            DesiredKind::Symlink {
                to: PathBuf::from(to),
            }
        }
        ResourceKind::Other => unreachable!(),
    };
    let (mode, uid, gid) = if selected == ResourceKind::Symlink {
        (None, None, None)
    } else {
        let modes = attributes(
            &same_type,
            path,
            "mode",
            |value| {
                value
                    .as_u64()
                    .filter(|mode| *mode <= 0o7777)
                    .map(|mode| mode as u32)
                    .ok_or("expected a permission mode between 0 and 07777".into())
            },
            report,
        );
        let owners = attributes(&same_type, path, "owner", owner, report);
        let groups = attributes(&same_type, path, "group", group, report);
        let mode = select(&modes, path, "mode", &mut sources, report).copied();
        let uid = select(&owners, path, "owner", &mut sources, report).copied();
        let gid = select(&groups, path, "group", &mut sources, report).copied();
        (mode, uid, gid)
    };
    if report.errors.len() != errors_before || report.incomplete_reasons.len() != incomplete_before
    {
        return None;
    }
    // An absolute target is already located. Only the winning type needs an account.
    let user = match &all[winner].user {
        Some(user) => Some(user.clone()),
        None if !locate_user => None,
        None => {
            let deferred_before = report.deferred_resources.len();
            match resolve_user(all[winner].declaration, path, report) {
                Some(user) => user,
                // The path and type are known even without the future ownership.
                None if report.deferred_resources.len() != deferred_before => None,
                None => return None,
            }
        }
    };
    let uid = uid.or_else(|| user.as_ref().map(|user| user.uid));
    Some(DesiredResource {
        path: path.to_owned(),
        kind,
        user,
        mode,
        uid,
        gid,
        sources,
    })
}

pub(super) fn attributes<'a, T>(
    declarations: &[&'a FileDeclaration],
    path: &Path,
    attribute: &'static str,
    convert: impl Fn(&Value) -> Result<T, AttributeError>,
    report: &mut Plan,
) -> Vec<Candidate<'a, T>> {
    let candidates: Vec<_> = declarations
        .iter()
        .filter_map(|&declaration| {
            let value = declaration.attributes.get(attribute)?;
            let Some((value, rank)) = prioritized(value) else {
                invalid(
                    report,
                    declaration,
                    Some(path),
                    attribute,
                    "invalid priority modifier",
                );
                return None;
            };
            Some(Candidate {
                declaration,
                rank,
                value,
                origin: None,
            })
        })
        .collect();
    let Some(winner) = candidates
        .iter()
        .max_by(|left, right| left.precedence(right))
    else {
        return Vec::new();
    };
    // Account names only need to exist for effective values. Resolve all forced candidates
    // so aliases of the same UID or GID can still be recognized as equal.
    candidates
        .iter()
        .filter(|candidate| {
            if winner.rank == Rank::Force {
                candidate.rank == Rank::Force
            } else {
                std::ptr::eq(*candidate, winner)
            }
        })
        .filter_map(|candidate| {
            let declaration = candidate.declaration;
            match convert(candidate.value) {
                Ok(value) => Some(Candidate {
                    declaration,
                    rank: candidate.rank,
                    value,
                    origin: None,
                }),
                Err(AttributeError::Invalid(reason)) => {
                    invalid(report, declaration, Some(path), attribute, reason);
                    None
                }
                Err(AttributeError::Missing(name)) => {
                    missing_account(report, path, attribute, &name, candidate.source());
                    None
                }
                Err(AttributeError::Unavailable(reason, error)) => {
                    let mut issue = Issue::at(path, attribute, format!("{reason}: {error}"));
                    issue.sources.push(candidate.source());
                    report.incomplete(
                        issue,
                        error == nix::errno::Errno::EACCES || error == nix::errno::Errno::EPERM,
                    );
                    None
                }
            }
        })
        .collect()
}

#[derive(Debug)]
pub(super) enum AttributeError {
    Invalid(String),
    Missing(String),
    Unavailable(String, nix::errno::Errno),
}

impl From<&str> for AttributeError {
    fn from(message: &str) -> Self {
        Self::Invalid(message.to_owned())
    }
}

pub(super) fn select<'a, T: Eq>(
    candidates: &'a [Candidate<'_, T>],
    path: &Path,
    attribute: &'static str,
    sources: &mut BTreeMap<&'static str, Vec<Source>>,
    report: &mut Plan,
) -> Option<&'a T> {
    let choice = choose(candidates, path, attribute)
        .map_err(|issue| report.errors.push(issue))
        .ok()??;
    sources.insert(attribute, choice.sources);
    Some(choice.value)
}

fn prioritized(value: &Value) -> Option<(&Value, Rank)> {
    if let Some(modifier) = value.get("$dotm") {
        let rank = match modifier.as_str()? {
            "default" => Rank::Default,
            "force" => Rank::Force,
            _ => return None,
        };
        let inner = value.get("value")?;
        if inner.get("$dotm").is_some() {
            return None;
        }
        Some((inner, rank))
    } else {
        Some((value, Rank::Normal))
    }
}

pub(super) fn source(declaration: &FileDeclaration, origin: Option<&ContentOrigin>) -> Source {
    Source {
        path: declaration.source.path.clone(),
        line: declaration.source.line,
        feature_calls: declaration.feature_calls.clone(),
        content_origin: origin.cloned(),
    }
}

pub(super) fn invalid(
    report: &mut Plan,
    declaration: &FileDeclaration,
    path: Option<&Path>,
    attribute: &'static str,
    message: impl Into<String>,
) {
    report.errors.push(Issue {
        path: path.map(Path::to_owned),
        attribute: Some(attribute),
        message: message.into(),
        sources: vec![source(declaration, None)],
    });
}

fn absolute_path(raw: &str, user: Option<&TargetUser>) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let path = if raw == "~" {
        user?.home.clone()
    } else if let Some(relative) = raw.strip_prefix("~/") {
        user?.home.join(relative.trim_start_matches('/'))
    } else {
        PathBuf::from(raw)
    };
    if !path.is_absolute()
        || path.to_str().is_none()
        || path
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return None;
    }
    Some(path.components().collect())
}

fn resolve_user(
    declaration: &FileDeclaration,
    path: &Path,
    report: &mut Plan,
) -> Option<Option<TargetUser>> {
    let Some(name) = declaration.target_user.as_deref() else {
        return Some(None);
    };
    if name.is_empty() || name.contains('\0') {
        invalid(
            report,
            declaration,
            Some(path),
            "target_user",
            "invalid target account name",
        );
        return None;
    }
    match TargetUser::lookup(name) {
        Ok(Some(user)) => Some(Some(user)),
        Ok(None) => {
            missing_account(report, path, "target_user", name, source(declaration, None));
            None
        }
        Err(error) => {
            let mut issue = Issue::at(
                path,
                "target_user",
                format!("cannot read account {name:?}: {error}"),
            );
            issue.sources.push(source(declaration, None));
            report.incomplete(issue, error.kind() == std::io::ErrorKind::PermissionDenied);
            None
        }
    }
}

fn missing_account(
    report: &mut Plan,
    path: &Path,
    attribute: &'static str,
    name: &str,
    source: Source,
) {
    if report
        .accounts
        .iter()
        .any(|account| account.create && account.name == name)
    {
        report.deferred_resources.push(DeferredResource {
            account: name.to_owned(),
            path: path.to_owned(),
            attribute,
            sources: vec![source],
        });
    } else {
        let kind = if attribute == "group" {
            "group"
        } else {
            "account"
        };
        let mut issue = Issue::at(path, attribute, format!("{kind} {name:?} does not exist"));
        issue.sources.push(source);
        report.incomplete(issue, false);
    }
}

fn owner(value: &Value) -> Result<u32, AttributeError> {
    account_id(value, "owner", |name| {
        User::from_name(name).map(|entry| entry.map(|user| user.uid.as_raw()))
    })
}

fn group(value: &Value) -> Result<u32, AttributeError> {
    account_id(value, "group", |name| {
        Group::from_name(name).map(|entry| entry.map(|group| group.gid.as_raw()))
    })
}

fn account_id(
    value: &Value,
    attribute: &str,
    lookup: impl FnOnce(&str) -> nix::Result<Option<u32>>,
) -> Result<u32, AttributeError> {
    if let Some(id) = value
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .filter(|id| *id != u32::MAX)
    {
        return Ok(id);
    }
    let name = value
        .as_str()
        .filter(|name| !name.is_empty() && !name.contains('\0'))
        .ok_or_else(|| {
            AttributeError::Invalid(format!("expected a valid {attribute} name or numeric ID"))
        })?;
    lookup(name)
        .map_err(|error| {
            AttributeError::Unavailable(format!("cannot read {attribute} {name:?}"), error)
        })?
        .ok_or_else(|| AttributeError::Missing(name.to_owned()))
}
