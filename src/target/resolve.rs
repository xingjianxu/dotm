use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use nix::unistd::{Group, User};
use serde_json::Value;

use crate::build::{ContentOrigin, Declaration, Priority};
use crate::bundle::{BlobContent, VerifiedBundle};

use super::{DesiredKind, DesiredResource, Issue, Plan, ResourceKind, Source, TargetUser};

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

struct Candidate<'a, T> {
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
            match resolve_user(declaration, Path::new(path)) {
                Ok(user) => user,
                Err(issue) => {
                    report.incomplete_reasons.push(issue);
                    continue;
                }
            }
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
    by_path
        .into_iter()
        .map(|(path, candidates)| {
            let resource = merge(bundle, &path, &candidates, report);
            (path, resource)
        })
        .collect()
}

fn merge(
    bundle: &VerifiedBundle,
    path: &Path,
    all: &[Located<'_>],
    report: &mut Plan,
) -> Option<DesiredResource> {
    let types: Vec<_> = all
        .iter()
        .map(|candidate| Candidate {
            declaration: candidate.declaration,
            rank: candidate.rank,
            value: candidate.kind,
            origin: None,
        })
        .collect();
    let selected = choose(&types, path, "type")
        .map_err(|issue| report.errors.push(issue))
        .ok()??;
    let winner = selected.index;
    let mut sources = BTreeMap::from([("type", selected.sources)]);
    let selected = *selected.value;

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
        None => resolve_user(all[winner].declaration, path)
            .map_err(|issue| report.incomplete_reasons.push(issue))
            .ok()?,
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

fn attributes<'a, T>(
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
                Err(AttributeError::Unavailable(reason)) => {
                    let mut issue = Issue::at(path, attribute, reason);
                    issue.sources.push(candidate.source());
                    report.incomplete_reasons.push(issue);
                    None
                }
            }
        })
        .collect()
}

#[derive(Debug)]
enum AttributeError {
    Invalid(String),
    Unavailable(String),
}

impl From<&str> for AttributeError {
    fn from(message: &str) -> Self {
        Self::Invalid(message.to_owned())
    }
}

fn select<'a, T: Eq>(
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

fn source(declaration: &FileDeclaration, origin: Option<&ContentOrigin>) -> Source {
    Source {
        path: declaration.source.path.clone(),
        line: declaration.source.line,
        feature_calls: declaration.feature_calls.clone(),
        content_origin: origin.cloned(),
    }
}

fn invalid(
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

fn resolve_user(declaration: &FileDeclaration, path: &Path) -> Result<Option<TargetUser>, Issue> {
    declaration
        .target_user
        .as_deref()
        .map(load_user)
        .transpose()
        .map_err(|reason| {
            let mut issue = Issue::at(path, "target_user", reason);
            issue.sources.push(source(declaration, None));
            issue
        })
}

fn load_user(name: &str) -> Result<TargetUser, String> {
    let user = User::from_name(name)
        .map_err(|error| format!("cannot read account {name:?}: {error}"))?
        .ok_or_else(|| format!("account {name:?} does not exist"))?;
    Ok(TargetUser {
        name: user.name,
        home: user.dir,
        uid: user.uid.as_raw(),
        gid: user.gid.as_raw(),
    })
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
            AttributeError::Unavailable(format!("cannot read {attribute} {name:?}: {error}"))
        })?
        .ok_or_else(|| AttributeError::Unavailable(format!("{attribute} {name:?} does not exist")))
}
