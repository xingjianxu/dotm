use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use nix::unistd::{Group, User};
use serde_json::Value;

use super::package_config;
use super::sensitive::TargetKey;
use crate::build::{ContentOrigin, Declaration, Priority};
use crate::bundle::{BlobContent, BlobData, VerifiedBundle};
use crate::config::{SYSTEM_CURRENT, SYSTEM_WORKSPACE};

use super::{
    DeferredResource, DesiredKind, DesiredResource, Issue, Plan, ResourceKind, Source, TargetUser,
};

type FileDeclaration = Declaration<BlobContent>;

const SECRET_ATTRIBUTE: &str = "secret";

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Rank {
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

#[derive(Clone)]
struct Located<'a> {
    order: usize,
    declaration: &'a FileDeclaration,
    kind: ResourceKind,
    rank: Rank,
    user: Option<TargetUser>,
}

pub(super) struct Candidate<'a, T> {
    pub(super) declaration: &'a FileDeclaration,
    pub(super) rank: Rank,
    pub(super) value: T,
    pub(super) origin: Option<&'a ContentOrigin>,
}

impl<T> Candidate<'_, T> {
    fn source(&self) -> Source {
        source(self.declaration, self.origin)
    }

    fn is_host(&self) -> bool {
        self.declaration.module_origin.is_none() && self.declaration.feature_calls.is_empty()
    }

    fn compare_modules(&self) -> bool {
        match self.rank {
            Rank::Normal => !self.is_host(),
            Rank::Default => self.declaration.module_origin.is_some(),
            Rank::Force => false,
        }
    }

    fn precedence(&self, other: &Self) -> Ordering {
        self.rank.cmp(&other.rank).then_with(|| {
            let by_module = self
                .declaration
                .module_origin
                .is_none()
                .cmp(&other.declaration.module_origin.is_none());
            if by_module != Ordering::Equal {
                return by_module;
            }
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

pub(super) struct Selection<T> {
    pub(super) value: T,
    index: usize,
    pub(super) sources: Vec<Source>,
}

pub(super) fn choose<'a, T: Eq>(
    candidates: &'a [Candidate<'_, T>],
    path: &Path,
    attribute: &'static str,
) -> Result<Option<Selection<&'a T>>, Issue> {
    choose_with_module_equivalence(candidates, path, attribute, T::eq)
}

pub(super) fn choose_with_module_equivalence<'a, T: Eq>(
    candidates: &'a [Candidate<'_, T>],
    path: &Path,
    attribute: &'static str,
    equivalent: impl Fn(&T, &T) -> bool,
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
    } else if winner.compare_modules() {
        let per_module = modules_at_rank(candidates, winner.rank);
        if let Some(first) = per_module.values().next()
            && per_module.len() > 1
        {
            let module_sources = per_module
                .values()
                .map(|candidate| candidate.source())
                .collect();
            if per_module
                .values()
                .any(|candidate| !equivalent(&candidate.value, &first.value))
            {
                let mut issue = Issue::at(
                    path,
                    attribute,
                    "conflicting module values; declare the final value in the host",
                );
                issue.sources = module_sources;
                return Err(issue);
            }
            if winner.declaration.module_origin.is_some() {
                sources = module_sources;
            }
        }
    }
    Ok(Some(Selection {
        value: &winner.value,
        index,
        sources,
    }))
}

// Within a module instance, the last declaration for the attribute wins.
fn modules_at_rank<'a, 'd, T>(
    candidates: &'a [Candidate<'d, T>],
    rank: Rank,
) -> BTreeMap<(&'d str, Option<&'d str>), &'a Candidate<'d, T>> {
    let mut modules = BTreeMap::new();
    for candidate in candidates.iter().filter(|candidate| candidate.rank == rank) {
        if let Some(origin) = &candidate.declaration.module_origin {
            modules.insert((origin.name.as_str(), origin.user.as_deref()), candidate);
        }
    }
    modules
}

pub(super) enum ResolvedResource {
    Complete(DesiredResource),
    TypeOnly(TypePossibilities),
}

#[derive(Clone, Debug)]
pub(super) struct Origin {
    pub(super) declaration: usize,
    pub(super) content: Option<usize>,
    pub(super) ambiguous_content: bool,
    pub(super) tree: Option<usize>,
    pub(super) user: Option<TargetUser>,
}

pub(super) struct TypePossibilities {
    pub(super) kind: Option<ResourceKind>,
    pub(super) directory_possible: bool,
    pub(super) sources: Vec<Source>,
}

struct Alias<'group, 'declaration> {
    account: &'group str,
    candidates: &'group [Located<'declaration>],
}

pub(super) fn resources(
    bundle: &VerifiedBundle,
    key: &TargetKey,
    report: &mut Plan,
) -> BTreeMap<PathBuf, Option<ResolvedResource>> {
    resources_filtered(bundle, key, report, |_, _| true)
}

pub(super) fn resources_filtered(
    bundle: &VerifiedBundle,
    key: &TargetKey,
    report: &mut Plan,
    include: impl Fn(&Path, Option<&TargetUser>) -> bool,
) -> BTreeMap<PathBuf, Option<ResolvedResource>> {
    collect_resources(bundle, Some(key), report, include)
}

pub(crate) fn check_resource_declarations(bundle: &VerifiedBundle) -> Vec<Issue> {
    let mut report = Plan::default();
    let resolved = collect_resources(bundle, None, &mut report, |_, _| true);
    for (path, resource) in &resolved {
        if resource.is_none() {
            continue;
        }
        if let Some(parent) = path
            .ancestors()
            .skip(1)
            .find(|parent| match resolved.get(*parent) {
                Some(Some(ResolvedResource::Complete(parent))) => {
                    parent.kind.kind() != ResourceKind::Directory
                }
                Some(Some(ResolvedResource::TypeOnly(parent))) => !parent.directory_possible,
                _ => false,
            })
        {
            report.errors.push(Issue::at(
                path,
                "type",
                format!("declared parent {} is not a directory", parent.display()),
            ));
        }
    }
    report.errors
}

pub(super) fn reserved_workspace_path(path: &Path) -> Option<&'static str> {
    (path == Path::new(SYSTEM_WORKSPACE) || path.starts_with(SYSTEM_CURRENT))
        .then_some("the installed workspace root and its .current directory are reserved")
}

fn collect_resources(
    bundle: &VerifiedBundle,
    key: Option<&TargetKey>,
    report: &mut Plan,
    include: impl Fn(&Path, Option<&TargetUser>) -> bool,
) -> BTreeMap<PathBuf, Option<ResolvedResource>> {
    let mut by_path = BTreeMap::<_, Vec<_>>::new();
    let mut by_pending_user = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
    let tree_roots = bundle
        .manifest
        .directory_trees
        .iter()
        .map(|tree| tree.declaration)
        .collect::<BTreeSet<_>>();
    for (order, declaration) in bundle.manifest.declarations.iter().enumerate() {
        if matches!(
            declaration.kind.as_str(),
            "systemd_service" | "systemd_unit_file" | "systemd_tmpfiles"
        ) {
            // User managers can use a target-specific configuration directory.
            if key.is_none() && declaration.target_user.is_some() {
                continue;
            }
            let located = if declaration.kind == "systemd_tmpfiles" {
                super::systemd::tmpfiles_path(declaration, report)
            } else {
                super::systemd::unit_file_path(declaration, report)
            };
            if let Some((path, user)) = located {
                by_path.entry(path).or_default().push(Located {
                    order,
                    declaration,
                    kind: ResourceKind::File,
                    rank: Rank::Normal,
                    user,
                });
            }
            continue;
        }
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
            if key.is_none() {
                if let Some(account) = &declaration.target_user {
                    by_pending_user
                        .entry(account.clone())
                        .or_default()
                        .entry(Path::new(path).components().collect())
                        .or_default()
                        .push(Located {
                            order,
                            declaration,
                            kind,
                            rank,
                            user: None,
                        });
                } else {
                    invalid(
                        report,
                        declaration,
                        Some(Path::new(path)),
                        "path",
                        "home-relative path requires a target account",
                    );
                }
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
                            order,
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
        if let Some(reason) = reserved_workspace_path(&path) {
            invalid(report, declaration, Some(&path), "path", reason);
            continue;
        }
        by_path.entry(path).or_default().push(Located {
            order,
            declaration,
            kind,
            rank,
            user,
        });
    }
    let aliases = check_pending_paths(bundle, key, &by_pending_user, &by_path, report);
    let mut uncertain_parents = BTreeMap::<PathBuf, String>::new();
    let mut resolved = BTreeMap::new();
    for (path, candidates) in by_path {
        if !candidates
            .iter()
            .any(|candidate| include(&path, candidate.user.as_ref()))
        {
            resolved.insert(path, None);
            continue;
        }
        let aliases = aliases.get(&path);
        let ancestor = path
            .ancestors()
            .skip(1)
            .find_map(|parent| uncertain_parents.get(parent));
        if let Some(account) = aliases
            .map(|aliases| aliases[0].account)
            .or(ancestor.map(String::as_str))
        {
            let shape = if let Some(aliases) = aliases {
                check_possible_types(
                    bundle,
                    key,
                    &path,
                    &candidates,
                    aliases.iter().map(|alias| alias.candidates),
                    report,
                )
            } else {
                merge(bundle, key, &path, &candidates, false, report);
                None
            };
            let account = account.to_owned();
            report.deferred_resources.push(DeferredResource {
                account: account.clone(),
                attribute: if ancestor.is_some() { "parent" } else { "path" },
                path: path.clone(),
                sources: candidates
                    .iter()
                    .map(|item| source(item.declaration, None))
                    .collect(),
            });
            if ancestor.is_none() {
                if shape
                    .as_ref()
                    .is_some_and(|shape| shape.kind.is_none() && shape.directory_possible)
                {
                    uncertain_parents.insert(path.clone(), account);
                }
                resolved.insert(path, shape.map(ResolvedResource::TypeOnly));
            }
        } else {
            let resource = merge(bundle, key, &path, &candidates, true, report);
            if resource
                .as_ref()
                .is_some_and(|resource| matches!(resource.kind, DesiredKind::Directory))
            {
                let mut roots = candidates
                    .iter()
                    .map(|candidate| candidate.order)
                    .filter(|order| tree_roots.contains(order));
                if let Some(root) = roots.next()
                    && roots.next().is_none()
                    && let Some(origin) = report.sync_declarations.get_mut(&path)
                {
                    origin.tree = Some(root);
                }
            }
            resolved.insert(path, resource.map(ResolvedResource::Complete));
        }
    }
    resolved
}

// An absolute path could alias a pending target if it ends in the relative
// components. A particular home can match only one such absolute path.
fn check_pending_paths<'group, 'declaration>(
    bundle: &VerifiedBundle,
    key: Option<&TargetKey>,
    by_user: &'group BTreeMap<String, BTreeMap<PathBuf, Vec<Located<'declaration>>>>,
    absolute: &BTreeMap<PathBuf, Vec<Located<'declaration>>>,
    report: &mut Plan,
) -> BTreeMap<PathBuf, Vec<Alias<'group, 'declaration>>> {
    let mut aliases = BTreeMap::<_, Vec<_>>::new();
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
            let mut matches = Vec::new();
            for (absolute_path, items) in
                absolute.iter().filter(|(path, _)| path.ends_with(relative))
            {
                aliases
                    .entry(absolute_path.clone())
                    .or_default()
                    .push(Alias {
                        account: user,
                        candidates,
                    });
                matches.push(items.as_slice());
            }
            if matches.is_empty() {
                if let Some(mut resource) = merge(bundle, key, path, candidates, false, report)
                    && resource.kind.kind() != ResourceKind::Directory
                {
                    non_directories.insert(
                        path.clone(),
                        resource
                            .sources
                            .remove("type")
                            .expect("selected type has sources"),
                    );
                }
            } else if let Some(shape) =
                check_possible_types(bundle, key, path, candidates, matches, report)
                && !shape.directory_possible
            {
                non_directories.insert(path.clone(), shape.sources);
            }
        }
    }
    aliases
}

fn check_possible_types<'group, 'declaration: 'group>(
    bundle: &VerifiedBundle,
    key: Option<&TargetKey>,
    path: &Path,
    candidates: &[Located<'declaration>],
    aliases: impl IntoIterator<Item = &'group [Located<'declaration>]>,
    report: &mut Plan,
) -> Option<TypePossibilities> {
    let mut shape = select_type(path, candidates)
        .ok()
        .flatten()
        .map(|selected| TypePossibilities {
            kind: Some(selected.value),
            directory_possible: selected.value == ResourceKind::Directory,
            sources: selected.sources,
        });
    let mut probe = Plan::default();
    merge(bundle, key, path, candidates, false, &mut probe);
    // Keep declaration errors only when they persist across valid type choices.
    // A sensitive winner in any possible home layout must block writes before
    // the account exists and can give us its actual home.
    let mut sensitive_blocker = take_sensitive_blocker(&mut probe);
    for alias in aliases {
        let mut combined = candidates.to_vec();
        combined.extend_from_slice(alias);
        combined.sort_unstable_by_key(|candidate| candidate.order);
        let Ok(Some(other)) = select_type(path, &combined) else {
            // This alias leaves a type conflict and cannot make a valid target.
            continue;
        };
        let possibilities = shape.get_or_insert(TypePossibilities {
            kind: None,
            directory_possible: false,
            sources: other.sources,
        });
        if possibilities.kind != Some(other.value) {
            possibilities.kind = None;
        }
        possibilities.directory_possible |= other.value == ResourceKind::Directory;
        if sensitive_blocker.is_none() || !probe.errors.is_empty() {
            let mut alternative = Plan::default();
            merge(bundle, key, path, &combined, false, &mut alternative);
            sensitive_blocker =
                sensitive_blocker.or_else(|| take_sensitive_blocker(&mut alternative));
            probe.errors.retain(|error| {
                alternative.errors.iter().any(|other| {
                    other.attribute == error.attribute && other.message == error.message
                })
            });
        }
    }
    report.errors.extend(probe.errors);
    if let Some((issue, permission_denied)) = sensitive_blocker {
        report.incomplete(issue, permission_denied);
    }
    shape
}

fn take_sensitive_blocker(probe: &mut Plan) -> Option<(Issue, bool)> {
    if !probe.errors.is_empty() {
        return None;
    }
    let index = probe
        .incomplete_reasons
        .iter()
        .position(|issue| issue.attribute == Some(SECRET_ATTRIBUTE))?;
    let permission_denied = probe.needs_privilege();
    Some((
        probe.incomplete_reasons.swap_remove(index),
        permission_denied,
    ))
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
    key: Option<&TargetKey>,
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
    let mut origin = Origin {
        declaration: all[winner].order,
        content: None,
        ambiguous_content: false,
        tree: None,
        user: all[winner].user.clone(),
    };

    let errors_before = report.errors.len();
    let incomplete_before = report.incomplete_reasons.len();
    let same_type: Vec<_> = all
        .iter()
        .filter(|c| c.kind == selected)
        .map(|c| c.declaration)
        .collect();
    let valid_attributes: &[_] = match selected {
        ResourceKind::File => &[
            "mode",
            "owner",
            "group",
            "validate",
            "backup",
            package_config::ATTRIBUTE,
        ],
        ResourceKind::Directory => &["mode", "owner", "group"],
        ResourceKind::Symlink => &["to", "owner", "group", "validate"],
        ResourceKind::Other => unreachable!(),
    };
    for declaration in &same_type {
        if matches!(
            declaration.kind.as_str(),
            "systemd_service" | "systemd_unit_file" | "systemd_tmpfiles"
        ) {
            // Its only attribute, scope, was validated when locating the generated file.
            continue;
        }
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
                    Some(Candidate {
                        declaration,
                        rank: (&content.priority).into(),
                        value: &content.data,
                        origin: Some(&content.origin),
                    })
                })
                .collect::<Vec<_>>();
            let content = choose(&contents, path, "content")
                .map_err(|issue| report.errors.push(issue))
                .ok()
                .flatten()
                .map(|choice| {
                    let declaration = contents[choice.index].declaration;
                    origin.content = all
                        .iter()
                        .find(|candidate| std::ptr::eq(candidate.declaration, declaration))
                        .map(|candidate| candidate.order);
                    origin.ambiguous_content = choice.sources.len() > 1;
                    sources.insert("content", choice.sources);
                    choice.value
                });
            if locate_user {
                report
                    .sync_declarations
                    .insert(path.to_owned(), origin.clone());
            }
            match content.copied() {
                Some(BlobData::Plain { blob }) => {
                    let Some(bytes) = bundle.blobs.get(blob) else {
                        let mut issue = Issue::at(path, "content", "missing verified content");
                        issue.sources = sources["content"].clone();
                        report.errors.push(issue);
                        return None;
                    };
                    DesiredKind::File {
                        content: key.map(|_| bytes.clone()),
                    }
                }
                Some(BlobData::Sensitive { secret_parts }) if key.is_some() => {
                    match super::sensitive::materialize(bundle, secret_parts, key.unwrap()) {
                        Ok(contents) => DesiredKind::Sensitive(contents),
                        Err((message, permission_denied)) => {
                            let mut issue = Issue::at(path, SECRET_ATTRIBUTE, message);
                            issue.sources = sources["content"].clone();
                            report.incomplete(issue, permission_denied);
                            return None;
                        }
                    }
                }
                Some(BlobData::Sensitive { .. }) | None => DesiredKind::File { content: None },
            }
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
    let mode = if selected == ResourceKind::Symlink {
        None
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
        select(&modes, path, "mode", &mut sources, report).copied()
    };
    let package_config = if selected == ResourceKind::File {
        let candidates = attributes(
            &same_type,
            path,
            package_config::ATTRIBUTE,
            package_config::Declaration::parse,
            report,
        );
        if let Some(config) = select(
            &candidates,
            path,
            package_config::ATTRIBUTE,
            &mut sources,
            report,
        ) {
            if all[winner].declaration.target_user.is_some() || !path.is_absolute() {
                let mut issue = Issue::at(
                    path,
                    package_config::ATTRIBUTE,
                    "package configuration requires a system file path",
                );
                issue.sources = sources[package_config::ATTRIBUTE].clone();
                report.errors.push(issue);
            }
            Some(config.clone())
        } else {
            None
        }
    } else {
        None
    };
    let mut missing_accounts = Vec::new();
    let mut package_accounts = package_config
        .as_ref()
        .is_some_and(|config| config.package.is_some())
        .then_some(&mut missing_accounts);
    let (uid, gid) = if key.is_some() {
        let owners = attributes_with_missing(
            &same_type,
            path,
            "owner",
            owner,
            report,
            &mut package_accounts,
        );
        let groups = attributes_with_missing(
            &same_type,
            path,
            "group",
            group,
            report,
            &mut package_accounts,
        );
        (
            select(&owners, path, "owner", &mut sources, report).copied(),
            select(&groups, path, "group", &mut sources, report).copied(),
        )
    } else {
        for attribute in ["owner", "group"] {
            let mut ids = attributes(
                &same_type,
                path,
                attribute,
                |value| {
                    if value
                        .as_str()
                        .is_some_and(|name| !name.is_empty() && !name.contains('\0'))
                    {
                        return Ok(None);
                    }
                    account_id(value, attribute, |_| Ok(None)).map(Some)
                },
                report,
            );
            // An unresolved name can alias any ID. It cannot make two
            // distinct known IDs equivalent.
            ids.retain(|candidate| candidate.value.is_some());
            select(&ids, path, attribute, &mut sources, report);
        }
        (None, None)
    };
    let validate = if matches!(selected, ResourceKind::File | ResourceKind::Symlink) {
        let validators = attributes(&same_type, path, "validate", validate_command, report);
        select(&validators, path, "validate", &mut sources, report)
            .cloned()
            .flatten()
    } else {
        None
    };
    let hidden_backup = if selected == ResourceKind::File {
        let backups = attributes(
            &same_type,
            path,
            "backup",
            |value| match value {
                Value::Null => Ok(false),
                Value::String(style) if style == "hidden" => Ok(true),
                _ => Err("expected nil or :hidden".into()),
            },
            report,
        );
        select(&backups, path, "backup", &mut sources, report)
            .copied()
            .unwrap_or_default()
    } else {
        false
    };
    if report.errors.len() != errors_before || report.incomplete_reasons.len() != incomplete_before
    {
        return None;
    }
    // A generated user path belongs to its systemd manager even if an
    // ordinary absolute declaration supplies the winning file attributes.
    let located_user = all
        .iter()
        .filter(|item| {
            matches!(
                item.declaration.kind.as_str(),
                "systemd_service" | "systemd_unit_file" | "systemd_tmpfiles"
            )
        })
        .find_map(|item| item.user.as_ref())
        .or(all[winner].user.as_ref());
    let user = match located_user {
        Some(user) => Some(user.clone()),
        None if !locate_user || key.is_none() => None,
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
    if locate_user {
        origin.user.clone_from(&user);
        report.sync_declarations.insert(path.to_owned(), origin);
    }
    if let Some(config) = package_config
        && key.is_some()
        && locate_user
    {
        report.package_configs.insert(
            path.to_owned(),
            package_config::Plan::new(config, missing_accounts),
        );
    }
    Some(DesiredResource {
        path: path.to_owned(),
        kind,
        user,
        mode,
        uid,
        gid,
        validate,
        hidden_backup,
        sources,
    })
}

fn validate_command(value: &Value) -> Result<Option<Vec<String>>, AttributeError> {
    if value.is_null() {
        return Ok(None);
    }
    let invalid = || {
        AttributeError::from(
            "expected nil or a nonempty command array starting with an absolute path and containing \"%s\"",
        )
    };
    let command = value
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|item| !item.contains('\0'))
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(invalid)?;
    if !command
        .first()
        .is_some_and(|program| program.starts_with('/') && !program.chars().any(char::is_control))
        || !command.iter().any(|argument| argument == "%s")
    {
        return Err(invalid());
    }
    Ok(Some(command))
}

pub(super) fn attributes<'a, T>(
    declarations: &[&'a FileDeclaration],
    path: &Path,
    attribute: &'static str,
    convert: impl Fn(&Value) -> Result<T, AttributeError>,
    report: &mut Plan,
) -> Vec<Candidate<'a, T>> {
    attributes_with_missing(declarations, path, attribute, convert, report, &mut None)
}

fn attributes_with_missing<'a, T>(
    declarations: &[&'a FileDeclaration],
    path: &Path,
    attribute: &'static str,
    convert: impl Fn(&Value) -> Result<T, AttributeError>,
    report: &mut Plan,
    package_accounts: &mut Option<&mut Vec<Issue>>,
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
    let modules = modules_at_rank(&candidates, winner.rank);
    let compare_modules = winner.compare_modules() && modules.len() > 1;
    // Account names only need to exist for effective values. Resolve all forced candidates
    // so aliases of the same UID or GID can still be recognized as equal.
    candidates
        .iter()
        .filter(|candidate| {
            if winner.rank == Rank::Force {
                candidate.rank == Rank::Force
            } else {
                std::ptr::eq(*candidate, winner)
                    || compare_modules
                        && modules
                            .values()
                            .any(|value| std::ptr::eq(*candidate, *value))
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
                    if let Some(issues) = package_accounts.as_deref_mut()
                        && !report
                            .accounts
                            .iter()
                            .any(|account| account.create && account.name == name)
                    {
                        issues.push(missing_account_issue(
                            path,
                            attribute,
                            &name,
                            candidate.source(),
                        ));
                    } else {
                        missing_account(report, path, attribute, &name, candidate.source());
                    }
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

pub(super) fn prioritized(value: &Value) -> Option<(&Value, Rank)> {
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
        module_origin: declaration.module_origin.clone(),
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

pub(super) fn absolute_path(raw: &str, user: Option<&TargetUser>) -> Option<PathBuf> {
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

pub(super) fn resolve_user(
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

pub(super) fn missing_account(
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
        report.incomplete(missing_account_issue(path, attribute, name, source), false);
    }
}

fn missing_account_issue(
    path: &Path,
    attribute: &'static str,
    name: &str,
    source: Source,
) -> Issue {
    let kind = if attribute == "group" {
        "group"
    } else {
        "account"
    };
    let mut issue = Issue::at(path, attribute, format!("{kind} {name:?} does not exist"));
    issue.sources.push(source);
    issue
}

pub(super) fn owner(value: &Value) -> Result<u32, AttributeError> {
    account_id(value, "owner", |name| {
        User::from_name(name).map(|entry| entry.map(|user| user.uid.as_raw()))
    })
}

pub(super) fn group(value: &Value) -> Result<u32, AttributeError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{Cache, read_verified};
    use std::fs;

    #[test]
    fn plan_locates_generated_systemd_service_and_merges_file_attributes() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("hosts")).unwrap();
        fs::create_dir(root.path().join("features")).unwrap();
        let name = "dotm-dsl66-plan-test.service";
        let path = format!("/etc/systemd/system/{name}");
        fs::write(
            root.path().join("features/mode.rb"),
            format!("file {path:?}, mode: 0o640\n"),
        )
        .unwrap();
        fs::write(
            root.path().join("hosts/preview.rb"),
            format!(
                "default_user 'dotm-dsl66-missing-user'\nuse_feature 'mode'\n\
                 systemd.service {name:?}, scope: :system do\nexec_start ['/usr/bin/sleep', 'infinity']\nend\n"
            ),
        )
        .unwrap();

        let cache = Cache::at(root.path().join("cache"));
        let output = cache.build(root.path(), "preview").unwrap();
        let bundle =
            read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
        let mut report = Plan::default();
        let files = resources(&bundle, &TargetKey::default(), &mut report);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.incomplete_reasons.is_empty(), "{report:?}");
        let Some(ResolvedResource::Complete(resource)) = &files[Path::new(&path)] else {
            panic!("expected a complete service file");
        };
        assert_eq!(resource.path, Path::new(&path));
        assert!(resource.user.is_none());
        assert_eq!(resource.mode, Some(0o640));
        assert_eq!(resource.sources["content"][0].path, "hosts/preview.rb");
    }

    #[test]
    fn plan_locates_generated_systemd_timer_and_generic_dropin() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("hosts")).unwrap();
        let timer = "dotm-dsl69-plan-test.timer";
        let timer_path = format!("/etc/systemd/system/{timer}");
        let dropin_path = "/etc/systemd/system/dotm-dsl69-plan-test.socket.d/50-mode.conf";
        fs::write(
            root.path().join("hosts/preview.rb"),
            format!(
                "systemd.timer {timer:?}, scope: :system do\n\
                   on_calendar 'daily'\n\
                   wanted_by 'timers.target'\n\
                 end\n\
                 systemd.dropin 'dotm-dsl69-plan-test.socket', '50-mode.conf', scope: :system do\n\
                   socket 'SocketMode' => '0600'\n\
                 end\n"
            ),
        )
        .unwrap();

        let cache = Cache::at(root.path().join("cache"));
        let output = cache.build(root.path(), "preview").unwrap();
        let bundle =
            read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
        let mut report = Plan::default();
        let files = resources(&bundle, &TargetKey::default(), &mut report);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.incomplete_reasons.is_empty(), "{report:?}");
        assert!(matches!(
            files.get(Path::new(&timer_path)),
            Some(Some(ResolvedResource::Complete(_)))
        ));
        assert!(matches!(
            files.get(Path::new(dropin_path)),
            Some(Some(ResolvedResource::Complete(_)))
        ));
    }

    #[test]
    fn plan_locates_systemd_mount_and_tmpfiles_and_queues_tmpfiles_action() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("hosts")).unwrap();
        fs::write(
            root.path().join("hosts/preview.rb"),
            "systemd.mount '/mnt/dotm-unit-test' do\n\
               what '/var/tmp/src'\n\
               type 'none'\n\
               options 'bind'\n\
             end\n\
             systemd.tmpfiles 'dotm-unit-test.conf', scope: :system do\n\
               entry 'd', '/run/dotm-unit-test', mode: 0o755\n\
             end\n",
        )
        .unwrap();

        let cache = Cache::at(root.path().join("cache"));
        let output = cache.build(root.path(), "preview").unwrap();
        let bundle =
            read_verified(&fs::read(output.info.path).unwrap(), &output.info.sha256).unwrap();
        let mut report = Plan::default();
        let mut files = resources(&bundle, &TargetKey::default(), &mut report);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.incomplete_reasons.is_empty(), "{report:?}");
        let mount_path = Path::new("/etc/systemd/system/mnt-dotm\\x2dunit\\x2dtest.mount");
        let tmpfiles_path = Path::new("/etc/tmpfiles.d/dotm-unit-test.conf");
        assert!(matches!(
            files.get(mount_path),
            Some(Some(ResolvedResource::Complete(_)))
        ));
        let Some(Some(ResolvedResource::Complete(tmpfiles_resource))) = files.remove(tmpfiles_path)
        else {
            panic!("expected complete tmpfiles resource");
        };
        report.resources.push(crate::target::ResourcePlan {
            desired: tmpfiles_resource,
            existing: None,
            managed: None,
            change: crate::target::Change::Add,
            diff: vec![crate::target::Difference {
                attribute: "content",
                before: Value::Null,
                after: Value::String("managed".to_owned()),
            }],
            preserve_original: false,
            backup_path: None,
            backup_recipient: None,
            overwrites_local_changes: false,
            preflight_object: None,
            boot_mount: None,
        });
        super::super::systemd::plan(BTreeMap::new(), None, &[], &mut report);
        assert!(report.actions.iter().any(|action| {
            action.name == "systemd-tmpfiles-create"
                && action.account.is_none()
                && action.watch.contains(tmpfiles_path)
                && action.status == Some(crate::target::actions::ActionStatus::Pending)
        }));
    }
}
