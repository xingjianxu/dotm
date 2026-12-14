use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use nix::unistd::{Group, Uid, User};

use crate::bundle::{VerifiedBundle, sysuser_name};
use crate::state::ManagedResources;

use super::accounts::{AccountPlan, NOLOGIN, account_issue, read_local_account, read_passwd};
use super::resolve::{ResolvedResource, invalid, source};
use super::{DesiredKind, DesiredResource, Issue, Plan, TargetUser};

pub(crate) const PROGRAM: &str = "/usr/bin/systemd-sysusers";

#[derive(Debug, serde::Serialize)]
pub struct SysuserPlan {
    pub group_create: bool,
    #[serde(skip)]
    pub(crate) recover_group: bool,
}

pub(crate) struct Identity {
    pub user: Option<TargetUser>,
    pub group_exists: bool,
}

pub(crate) fn path(name: &str) -> PathBuf {
    Path::new("/etc/sysusers.d").join(format!("dotm-{name}.conf"))
}

pub(crate) fn line(name: &str) -> String {
    format!("u! {name} - - / {NOLOGIN}")
}

pub(super) fn plan(bundle: &VerifiedBundle, managed: Option<&ManagedResources>, report: &mut Plan) {
    let mut by_name = BTreeMap::<_, Vec<_>>::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind != "systemd_sysuser" {
            continue;
        }
        if let Some(name) = sysuser_name(declaration) {
            by_name
                .entry(name)
                .or_default()
                .push(source(declaration, None));
        } else {
            invalid(
                report,
                declaration,
                None,
                "systemd_sysuser",
                "invalid service account declaration",
            );
        }
    }
    for (name, mut sources) in by_name {
        let recover_group = managed.is_some_and(|entries| {
            entries.get(&path(name)) == Some(&super::ResourceKind::File) && config_matches(name)
        });
        let identity = match inspect(name, recover_group) {
            Ok(identity) => identity,
            Err(error) => {
                let issue = account_issue(name, "systemd_sysuser", &error, sources);
                if error.kind() == io::ErrorKind::InvalidInput {
                    report.errors.push(issue);
                } else {
                    report.incomplete(issue, error.kind() == io::ErrorKind::PermissionDenied);
                }
                continue;
            }
        };
        if let Some(account) = report.accounts.iter().find(|account| {
            account.name == name
                || identity
                    .user
                    .as_ref()
                    .zip(account.user.as_ref())
                    .is_some_and(|(left, right)| left.uid == right.uid)
        }) {
            sources.extend(account.sources.clone());
            report.errors.push(account_issue(
                name,
                "systemd_sysuser",
                "conflicts with an account declaration",
                sources,
            ));
            continue;
        }
        report.accounts.push(AccountPlan::for_sysuser(
            name,
            sources,
            identity,
            recover_group,
        ));
    }
}

pub(super) fn resources(
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    report: &mut Plan,
) {
    for account in report
        .accounts
        .iter()
        .filter(|account| account.sysuser.is_some())
    {
        let path = path(&account.name);
        let sources = account.sources.clone();
        let deferred = report
            .deferred_resources
            .iter()
            .find(|item| item.path == path);
        if desired.contains_key(&path) || deferred.is_some() {
            let mut issue = Issue::at(
                &path,
                "systemd_sysuser",
                "path reserved for a sysuser declaration",
            );
            issue.sources.clone_from(&sources);
            if let Some(dependency) = deferred {
                issue.sources.extend(dependency.sources.clone());
            }
            match desired.get(&path).and_then(Option::as_ref) {
                Some(ResolvedResource::Complete(resource)) => {
                    issue.sources.extend(resource.sources["type"].clone());
                }
                Some(ResolvedResource::TypeOnly(shape)) => {
                    issue.sources.extend(shape.sources.clone())
                }
                None => {}
            }
            report.errors.push(issue);
            continue;
        }
        report.sysuser_files.insert(path.clone());
        let contents = format!("{}\n", line(&account.name)).into_bytes();
        desired.insert(
            path.clone(),
            Some(ResolvedResource::Complete(DesiredResource {
                path,
                kind: DesiredKind::File {
                    content: Some(contents),
                },
                user: None,
                mode: Some(0o644),
                uid: Some(0),
                gid: Some(0),
                validate: None,
                hidden_backup: false,
                sources: BTreeMap::from_iter(
                    ["type", "content", "mode", "owner", "group"]
                        .map(|attribute| (attribute, sources.clone())),
                ),
            })),
        );
    }
}

pub(crate) fn config_matches(name: &str) -> bool {
    let path = path(name);
    let Some(parent) = super::open_parent(&path).ok().flatten() else {
        return false;
    };
    let entry = super::descriptor_path(&parent).join(path.file_name().expect("sysusers filename"));
    let expected = format!("{}\n", line(name));
    super::open_regular(&entry).is_ok_and(|file| {
        let trusted = file.metadata().is_ok_and(|metadata| {
            metadata.uid() == 0 && metadata.gid() == 0 && metadata.mode() & 0o022 == 0
        });
        let mut contents = Vec::new();
        trusted
            && file
                .take(expected.len() as u64 + 1)
                .read_to_end(&mut contents)
                .is_ok()
            && contents == expected.as_bytes()
    })
}

pub(crate) fn inspect(name: &str, recover_group: bool) -> io::Result<Identity> {
    let passwd = read_passwd()?;
    let local = read_local_account(&passwd, name)?;
    let groups = fs::read_to_string("/etc/group")?;
    let group = Group::from_name(name)?;
    let gid = group.as_ref().map(|group| group.gid.as_raw());
    let mut matching = None;
    for line in groups.lines() {
        let mut fields = line.split(':');
        let (Some(group_name), Some(_), Some(id), Some(members)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let id = id.parse::<u32>().ok();
        if group_name != name && !gid.is_some_and(|gid| id == Some(gid)) {
            continue;
        }
        if group_name != name
            || gid.is_none()
            || id != gid
            || matching.replace(members).is_some()
            || fields.next().is_some()
        {
            return Err(conflict(
                "same-named group must match a unique local system group",
            ));
        }
    }
    if let Some(group) = &group
        && (!system_id(group.gid.as_raw())
            || group.name != name
            || matching.is_none()
            || Group::from_gid(group.gid)?.is_none_or(|canonical| canonical.name != name))
    {
        return Err(conflict(
            "same-named group must match a unique local system group",
        ));
    }
    if let Some(user) = local {
        if !system_id(user.uid)
            || !is_nologin(&user.shell)
            || passwd.iter().filter(|entry| entry.uid == user.uid).count() != 1
            || User::from_uid(Uid::from_raw(user.uid))?.is_none_or(|entry| entry.name != name)
        {
            return Err(conflict(
                "same-named user must match a unique local system account with nologin",
            ));
        }
        if gid != Some(user.gid) {
            return Err(conflict(
                "the system account's primary group must be the same-named local system group",
            ));
        }
    } else if let Some(group) = &group
        && (!recover_group
            || !group.mem.is_empty()
            || matching.is_some_and(|members| !members.is_empty())
            || passwd.iter().any(|entry| entry.gid == group.gid.as_raw()))
    {
        return Err(conflict(
            "same-named system group exists without the service account",
        ));
    }
    Ok(Identity {
        user: local.map(|user| user.target()),
        group_exists: group.is_some(),
    })
}

pub(super) fn is_nologin(shell: &str) -> bool {
    shell == NOLOGIN
        || (Path::new(shell).is_absolute()
            && fs::canonicalize(shell).is_ok_and(|shell| {
                fs::canonicalize(NOLOGIN).is_ok_and(|expected| shell == expected)
            }))
}

fn system_id(id: u32) -> bool {
    // Arch's static system IDs are below the first regular UID/GID (1000).
    (1..1000).contains(&id)
}

fn conflict(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
