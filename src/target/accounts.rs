use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use nix::unistd::{Uid, User};
use serde::Serialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::sensitive::TargetKey;
use crate::build::{Declaration, SecretFormat};
use crate::bundle::{BlobContent, BlobData, BlobFragment, VerifiedBundle};

use super::resolve::{
    AttributeError, Candidate, attributes, choose, invalid, prioritized, select, source,
};
use super::{Issue, LoginShellOperation, Plan, Source, TargetUser, sensitive};

pub(crate) const NOLOGIN: &str = "/usr/bin/nologin";
const ACCOUNT_ATTRIBUTES: &[&str] = &[
    "linger",
    "system",
    "uid",
    "primary_group",
    "home",
    "create_home",
    "move_home",
    "comment",
    "groups",
    "groups_mode",
    "remove_groups",
    "nologin",
    "locked",
];
const ROOT_RESTRICTED: &[&str] = &[
    "uid",
    "primary_group",
    "home",
    "system",
    "create_home",
    "move_home",
];

#[derive(Default, Serialize)]
pub struct AccountPlan {
    pub name: String,
    pub create: bool,
    pub user: Option<TargetUser>,
    pub linger: Option<LingerPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sysuser: Option<super::sysusers::SysuserPlan>,
    pub sources: Vec<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creation_result: Option<AccountResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creation: Option<AccountCreationPlan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<AccountAttributePlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_result: Option<AccountResult>,
    #[serde(skip)]
    pub(crate) desired_uid: Option<u32>,
    #[serde(skip)]
    pub(crate) desired_primary_group: Option<PrimaryGroupTarget>,
    #[serde(skip)]
    pub(crate) desired_home: Option<String>,
    #[serde(skip)]
    pub(crate) move_home: bool,
    #[serde(skip)]
    pub(crate) desired_comment: Option<String>,
    #[serde(skip)]
    pub(crate) desired_nologin: bool,
    #[serde(skip)]
    pub(crate) desired_groups: Option<TargetGroupsPlan>,
    #[serde(skip)]
    pub(crate) desired_locked: Option<bool>,
    #[serde(skip)]
    pub(crate) password_material: Option<Zeroizing<String>>,
    #[serde(skip)]
    password_needs_change: bool,
    #[serde(skip)]
    lock_needs_change: bool,
    #[serde(skip)]
    needs_identity_refresh: bool,
    #[serde(skip)]
    pub(crate) has_managed_attributes: bool,
}

impl std::fmt::Debug for AccountPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountPlan")
            .field("name", &self.name)
            .field("create", &self.create)
            .field("user", &self.user)
            .field("linger", &self.linger)
            .field("sysuser", &self.sysuser)
            .field("sources", &self.sources)
            .field("creation", &self.creation)
            .field("attributes", &self.attributes)
            .field("creation_result", &self.creation_result)
            .field("update_result", &self.update_result)
            .finish()
    }
}

impl AccountPlan {
    pub(super) fn for_sysuser(
        name: &str,
        sources: Vec<Source>,
        identity: super::sysusers::Identity,
        recover_group: bool,
    ) -> Self {
        let mut account = Self {
            name: name.to_owned(),
            sources,
            desired_nologin: true,
            ..Self::default()
        };
        account.set_sysuser_identity(identity, recover_group);
        account
    }

    pub(crate) fn set_sysuser_identity(
        &mut self,
        identity: super::sysusers::Identity,
        recover_group: bool,
    ) {
        self.create = identity.user.is_none();
        self.user = identity.user;
        self.creation = self.create.then_some(AccountCreationPlan {
            system: true,
            create_home: false,
        });
        self.sysuser = Some(super::sysusers::SysuserPlan {
            group_create: !identity.group_exists,
            recover_group,
        });
    }

    pub fn needs_update(&self) -> bool {
        self.needs_usermod() || self.needs_password_update()
    }

    pub fn needs_password_update(&self) -> bool {
        self.password_needs_change
    }

    pub fn needs_usermod(&self) -> bool {
        self.lock_needs_change
            || (!self.create
                && self.attributes.iter().any(|attribute| {
                    attribute.needs_change
                        && matches!(
                            attribute.attribute,
                            "uid" | "primary_group" | "home" | "comment" | "nologin" | "groups"
                        )
                }))
    }

    pub fn changes_identity(&self) -> bool {
        self.needs_identity_refresh
    }

    pub(crate) fn issue(&self, attribute: &'static str, message: impl std::fmt::Display) -> Issue {
        let sources = self
            .attributes
            .iter()
            .find(|row| row.attribute == attribute)
            .map_or_else(|| self.sources.clone(), |row| row.sources.clone());
        account_issue(&self.name, attribute, message, sources)
    }
}

#[derive(Debug, Serialize)]
pub struct AccountCreationPlan {
    pub system: bool,
    pub create_home: bool,
}

#[derive(Debug, Serialize)]
pub struct AccountAttributePlan {
    pub attribute: &'static str,
    pub before: Value,
    pub after: Value,
    pub needs_change: bool,
    pub sources: Vec<Source>,
}

#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum PrimaryGroup {
    Name(String),
    Gid(u32),
}

pub(crate) struct PrimaryGroupTarget {
    pub(crate) requested: PrimaryGroup,
    pub(crate) gid: Option<u32>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum GroupsMode {
    #[default]
    Append,
    Exact,
}

pub(crate) struct TargetGroupsPlan {
    pub(crate) mode: GroupsMode,
    pub(crate) add: BTreeSet<String>,
    pub(crate) remove: BTreeSet<String>,
    pub(crate) final_groups: Option<Vec<String>>,
}

impl TargetGroupsPlan {
    pub(crate) fn desired(
        &self,
        live: &BTreeSet<String>,
        db: &GroupDatabase,
        primary_gid: Option<u32>,
    ) -> BTreeSet<String> {
        let mut result = match self.mode {
            GroupsMode::Append => live.union(&self.add).cloned().collect(),
            GroupsMode::Exact => self.add.clone(),
        };
        result.retain(|group| {
            !self.remove.contains(group)
                && !primary_gid.is_some_and(|gid| db.gid(group) == Some(gid))
        });
        result
    }
}

#[derive(Debug, Serialize)]
pub struct LingerPlan {
    pub before: Option<bool>,
    pub after: bool,
    pub sources: Vec<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<AccountResult>,
}

impl LingerPlan {
    pub(crate) fn needs_change(&self) -> bool {
        match self.before {
            Some(before) => before != self.after,
            None => self.after,
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountResult {
    Completed,
    Failed,
}

#[derive(Debug, Serialize)]
pub struct DeferredResource {
    pub account: String,
    pub path: PathBuf,
    pub attribute: &'static str,
    pub sources: Vec<Source>,
}

impl TargetUser {
    pub(crate) fn lookup(name: &str) -> io::Result<Option<Self>> {
        User::from_name(name)
            .map(|entry| {
                entry.map(|user| Self {
                    name: user.name,
                    home: user.dir,
                    uid: user.uid.as_raw(),
                    gid: user.gid.as_raw(),
                })
            })
            .map_err(Into::into)
    }
}

// Use the same escaped name and persistent marker as logind. A user without
// a session may have no login1 user object, including right after disabling linger.
pub(crate) fn linger_enabled(user: &TargetUser) -> io::Result<bool> {
    linger_marker(user)?.try_exists()
}

pub(crate) fn linger_marker(user: &TargetUser) -> io::Result<PathBuf> {
    // login1's SetUserLinger takes a UID and looks up its canonical passwd name.
    let canonical = User::from_uid(Uid::from_raw(user.uid))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "account UID disappeared"))?;
    let name = &canonical.name;
    if !matches!(
        Path::new(name).components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    ) || name.contains('/')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid canonical account name",
        ));
    }
    let mut escaped = String::new();
    for byte in name.bytes() {
        escaped.push_str(match byte {
            7 => "\\a",
            8 => "\\b",
            b'\t' => "\\t",
            b'\n' => "\\n",
            11 => "\\v",
            12 => "\\f",
            b'\r' => "\\r",
            b'\\' => "\\\\",
            b'"' => "\\\"",
            b'\'' => "\\'",
            32..=126 => {
                escaped.push(char::from(byte));
                continue;
            }
            _ => {
                use std::fmt::Write;
                write!(escaped, "\\x{byte:02x}").expect("formatting into a string");
                continue;
            }
        });
    }
    Ok(Path::new("/var/lib/systemd/linger").join(escaped))
}

pub(super) fn plan(bundle: &VerifiedBundle, key: &TargetKey, report: &mut Plan) {
    let mut by_account = BTreeMap::<_, (Option<TargetUser>, Vec<&Declaration<BlobContent>>)>::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind != "ensure_user" {
            continue;
        }
        let [argument] = declaration.arguments.as_slice() else {
            invalid(
                report,
                declaration,
                None,
                "ensure_user",
                "expected one account name",
            );
            continue;
        };
        let Some(name) = argument
            .as_str()
            .filter(|name| !name.is_empty() && !name.contains('\0'))
        else {
            invalid(
                report,
                declaration,
                None,
                "ensure_user",
                "expected a valid account name",
            );
            continue;
        };
        for attribute in declaration
            .attributes
            .keys()
            .filter(|attribute| !ACCOUNT_ATTRIBUTES.contains(&attribute.as_str()))
        {
            invalid(
                report,
                declaration,
                None,
                "ensure_user",
                format!("unsupported account {name:?} attribute {attribute:?}"),
            );
        }
        match TargetUser::lookup(name) {
            Ok(user) => {
                // An NSS alias with the same UID is the same login1 object.
                let key = user.as_ref().map_or_else(
                    || (None, name.to_owned()),
                    |user| (Some(user.uid), String::new()),
                );
                by_account
                    .entry(key)
                    .or_insert_with(|| (user, Vec::new()))
                    .1
                    .push(declaration);
            }
            Err(error) => report.incomplete(
                account_issue(
                    name,
                    "ensure_user",
                    format!("cannot read account database: {error}"),
                    vec![source(declaration, None)],
                ),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
    let mut planned_uids = BTreeMap::new();
    for ((_, missing_name), (user, declarations)) in by_account {
        let name = user.as_ref().map_or(missing_name, |user| user.name.clone());
        let before_errors = report.errors.len();
        let values = attributes(
            &declarations,
            Path::new(&name),
            "linger",
            |value| {
                value
                    .as_bool()
                    .ok_or("expected a boolean linger value".into())
            },
            report,
        );
        let mut selected_sources = BTreeMap::new();
        let linger = select(
            &values,
            Path::new(&name),
            "linger",
            &mut selected_sources,
            report,
        )
        .copied();
        let sources: Vec<_> = declarations
            .iter()
            .map(|declaration| source(declaration, None))
            .collect();
        if report.errors.len() != before_errors {
            continue;
        }
        if user.is_none() && !valid_new_name(&name) {
            report.errors.push(account_issue(
                &name,
                "ensure_user",
                "invalid local account name",
                sources,
            ));
            continue;
        }
        let linger = if let Some(after) = linger {
            let sources = selected_sources
                .remove("linger")
                .expect("selected attribute has sources");
            let before = match user.as_ref().map(linger_enabled).transpose() {
                Ok(before) => before,
                Err(error) => {
                    report.incomplete(
                        account_issue(
                            &name,
                            "linger",
                            format!("cannot read linger: {error}"),
                            sources,
                        ),
                        error.kind() == io::ErrorKind::PermissionDenied,
                    );
                    continue;
                }
            };
            Some(LingerPlan {
                before,
                after,
                sources,
                result: None,
            })
        } else {
            None
        };
        let create = user.is_none();
        let mut account = AccountPlan {
            name,
            create,
            user,
            linger,
            sources,
            creation: create.then_some(AccountCreationPlan {
                system: false,
                create_home: true,
            }),
            ..AccountPlan::default()
        };
        if declarations.iter().any(|declaration| {
            declaration.content.is_some()
                || declaration.attributes.keys().any(|key| key != "linger")
        }) {
            account.has_managed_attributes = true;
            plan_attributes(&mut account, &declarations, bundle, key, report);
        }
        if let Some(uid) = account.desired_uid
            && let Some(other) = planned_uids.insert(uid, account.name.clone())
        {
            report
                .errors
                .push(account.issue("uid", format!("UID {uid} also requested by {other:?}")));
        }
        report.accounts.push(account);
    }
}

fn field<T: Clone + Eq>(
    declarations: &[&Declaration<BlobContent>],
    path: &Path,
    key: &'static str,
    convert: impl Fn(&Value) -> Result<T, AttributeError>,
    sources: &mut BTreeMap<&'static str, Vec<Source>>,
    report: &mut Plan,
) -> Option<T> {
    let values = attributes(declarations, path, key, convert, report);
    select(&values, path, key, sources, report).cloned()
}

fn boolean(value: &Value) -> Result<bool, AttributeError> {
    value.as_bool().ok_or_else(|| "expected a boolean".into())
}

fn account_id(value: &Value) -> Result<u32, AttributeError> {
    value
        .as_u64()
        .filter(|value| (1..u32::MAX as u64).contains(value))
        .map(|value| value as u32)
        .ok_or_else(|| "expected an integer in 1..4294967294".into())
}

fn primary_group(value: &Value) -> Result<PrimaryGroup, AttributeError> {
    if let Some(name) = value.as_str() {
        if valid_group_name(name) {
            return Ok(PrimaryGroup::Name(name.to_owned()));
        }
        return Err("expected a Unix group name".into());
    }
    account_id(value).map(PrimaryGroup::Gid)
}

fn home_path(value: &Value) -> Result<String, AttributeError> {
    value
        .as_str()
        .filter(|path| {
            *path == "/"
                || path.strip_prefix('/').is_some_and(|rest| {
                    rest.split('/').all(|part| {
                        !matches!(part, "" | "." | "..")
                            && !part
                                .chars()
                                .any(|ch| ch == ':' || ch.is_control() || ch.is_whitespace())
                    })
                })
        })
        .map(str::to_owned)
        .ok_or_else(|| "expected a canonical absolute home path".into())
}

fn comment(value: &Value) -> Result<String, AttributeError> {
    value
        .as_str()
        .filter(|text| !text.chars().any(|ch| ch == ':' || ch.is_control()))
        .map(str::to_owned)
        .ok_or_else(|| "expected a comment without colons or control characters".into())
}

fn groups_mode(value: &Value) -> Result<GroupsMode, AttributeError> {
    match value.as_str() {
        Some("append") => Ok(GroupsMode::Append),
        Some("exact") => Ok(GroupsMode::Exact),
        _ => Err("expected groups_mode append or exact".into()),
    }
}

fn valid_group_name(name: &str) -> bool {
    let name = name.strip_suffix('$').unwrap_or(name);
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn group_set(value: &Value) -> Result<BTreeSet<String>, AttributeError> {
    let value = value
        .as_array()
        .ok_or_else(|| AttributeError::from("expected an array of group names"))?;
    value
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|name| valid_group_name(name))
                .map(str::to_owned)
                .ok_or_else(|| "expected a Unix group name".into())
        })
        .collect()
}

fn union_groups(
    declarations: &[&Declaration<BlobContent>],
    path: &Path,
    key: &'static str,
    sources: &mut BTreeMap<&'static str, Vec<Source>>,
    report: &mut Plan,
) -> Option<BTreeSet<String>> {
    let mut groups = BTreeSet::new();
    let mut sites = Vec::new();
    for declaration in declarations {
        let Some(value) = declaration.attributes.get(key) else {
            continue;
        };
        match prioritized(value).map(|(value, _)| group_set(value)) {
            Some(Ok(set)) if key == "groups" || !set.is_empty() => {
                groups.extend(set);
                sites.push(source(declaration, None));
            }
            Some(Ok(_)) => invalid(
                report,
                declaration,
                Some(path),
                key,
                "remove_groups must not be empty",
            ),
            Some(Err(AttributeError::Invalid(reason))) => {
                invalid(report, declaration, Some(path), key, reason)
            }
            None => invalid(
                report,
                declaration,
                Some(path),
                key,
                "invalid priority modifier",
            ),
            Some(Err(_)) => unreachable!("group_set only returns validation errors"),
        }
    }
    if sites.is_empty() {
        return None;
    }
    sources.insert(key, sites);
    Some(groups)
}

fn plan_attributes(
    account: &mut AccountPlan,
    declarations: &[&Declaration<BlobContent>],
    bundle: &VerifiedBundle,
    key: &TargetKey,
    report: &mut Plan,
) {
    let name = account.name.clone();
    let path = Path::new(&name);
    let mut sources = BTreeMap::new();
    for declaration in declarations {
        if declaration.arguments[0].as_str() != Some(&name) || !valid_new_name(&name) {
            invalid(
                report,
                declaration,
                Some(path),
                "ensure_user",
                "expected an unambiguous local account name",
            );
            return;
        }
        if name == "root" || account.user.as_ref().is_some_and(|user| user.uid == 0) {
            for key in declaration.attributes.keys() {
                if ROOT_RESTRICTED.contains(&key.as_str())
                    || (key == "groups_mode"
                        && prioritized(&declaration.attributes[key])
                            .is_some_and(|(value, _)| value == "exact"))
                {
                    invalid(
                        report,
                        declaration,
                        Some(path),
                        "ensure_user",
                        format!("account {key} cannot be set for root"),
                    );
                }
            }
        }
    }

    let system = field(declarations, path, "system", boolean, &mut sources, report);
    let create_home = field(
        declarations,
        path,
        "create_home",
        boolean,
        &mut sources,
        report,
    );
    if let Some(creation) = &mut account.creation {
        creation.system = system.unwrap_or(false);
        creation.create_home = create_home.unwrap_or(!creation.system);
    }
    account.desired_uid = field(declarations, path, "uid", account_id, &mut sources, report);
    account.desired_primary_group = field(
        declarations,
        path,
        "primary_group",
        primary_group,
        &mut sources,
        report,
    )
    .map(|requested| PrimaryGroupTarget {
        requested,
        gid: None,
    });
    account.desired_home = field(declarations, path, "home", home_path, &mut sources, report);
    account.move_home = field(
        declarations,
        path,
        "move_home",
        boolean,
        &mut sources,
        report,
    )
    .unwrap_or(false);
    if account.move_home && account.desired_home.is_none() {
        report.errors.push(account_issue(
            &name,
            "move_home",
            "move_home requires home",
            sources["move_home"].clone(),
        ));
    }
    account.desired_comment = field(declarations, path, "comment", comment, &mut sources, report);
    account.desired_nologin =
        field(declarations, path, "nologin", boolean, &mut sources, report).unwrap_or(false);
    account.desired_locked = field(declarations, path, "locked", boolean, &mut sources, report);
    let mode = field(
        declarations,
        path,
        "groups_mode",
        groups_mode,
        &mut sources,
        report,
    )
    .unwrap_or_default();
    let add = match mode {
        GroupsMode::Append => union_groups(declarations, path, "groups", &mut sources, report),
        GroupsMode::Exact => field(
            declarations,
            path,
            "groups",
            group_set,
            &mut sources,
            report,
        ),
    };
    let remove = union_groups(declarations, path, "remove_groups", &mut sources, report);
    if mode == GroupsMode::Exact
        && declarations
            .iter()
            .any(|item| item.attributes.contains_key("remove_groups"))
    {
        report.errors.push(account_issue(
            &name,
            "groups",
            "remove_groups cannot be used with groups_mode exact",
            sources.get("remove_groups").cloned().unwrap_or_default(),
        ));
    }
    if add.is_some() || remove.is_some() {
        let add = add.unwrap_or_default();
        let remove = remove.unwrap_or_default();
        let group_sources: Vec<_> = ["groups", "groups_mode", "remove_groups"]
            .into_iter()
            .filter_map(|key| sources.remove(key))
            .flatten()
            .collect();
        if !add.is_disjoint(&remove) {
            report.errors.push(account_issue(
                &name,
                "groups",
                "groups and remove_groups overlap",
                group_sources.clone(),
            ));
        }
        sources.insert("groups", group_sources);
        account.desired_groups = Some(TargetGroupsPlan {
            mode,
            add,
            remove,
            final_groups: None,
        });
    }

    let passwd = match read_passwd() {
        Ok(passwd) => passwd,
        Err(error) => {
            report_account_read(
                report,
                account,
                "ensure_user",
                "cannot read /etc/passwd",
                error,
            );
            return;
        }
    };
    let local = match read_local_account(&passwd, &name) {
        Ok(local) if local.is_none() == account.create => local,
        Ok(_) => {
            report
                .errors
                .push(account.issue("ensure_user", "account changed while resolving /etc/passwd"));
            return;
        }
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            report.errors.push(account.issue(
                "ensure_user",
                "account is not a matching unique local /etc/passwd entry",
            ));
            return;
        }
        Err(error) => {
            report_account_read(
                report,
                account,
                "ensure_user",
                "cannot verify /etc/passwd against NSS",
                error,
            );
            return;
        }
    };
    account.user = local.map(LocalAccount::target);
    if let Some(uid) = account.desired_uid
        && let Some(other) = passwd
            .iter()
            .find(|entry| entry.uid == uid && entry.name != name)
    {
        report.errors.push(account_issue(
            &name,
            "uid",
            format!("UID {uid} is already used by {:?}", other.name),
            sources["uid"].clone(),
        ));
    }

    for (attribute, before, after) in [
        (
            "uid",
            json!(local.map(|entry| entry.uid)),
            account.desired_uid.map(|uid| json!(uid)),
        ),
        (
            "home",
            json!(local.map(|entry| &entry.home)),
            account.desired_home.as_ref().map(|home| json!(home)),
        ),
        (
            "comment",
            json!(local.map(|entry| &entry.comment)),
            account
                .desired_comment
                .as_ref()
                .map(|comment| json!(comment)),
        ),
        (
            "nologin",
            json!(local.map(|entry| entry.shell == NOLOGIN)),
            account.desired_nologin.then_some(json!(true)),
        ),
        (
            "system",
            Value::Null,
            system.filter(|_| account.create).map(|value| json!(value)),
        ),
        (
            "create_home",
            Value::Null,
            create_home
                .filter(|_| account.create)
                .map(|value| json!(value)),
        ),
    ] {
        if let Some(after) = after {
            let needs_change = before != after;
            account.attributes.push(AccountAttributePlan {
                attribute,
                before,
                after,
                needs_change,
                sources: sources.remove(attribute).unwrap_or_default(),
            });
        }
    }
    if account.desired_primary_group.is_some() || account.desired_groups.is_some() {
        match GroupDatabase::read() {
            Ok(groups) => account.compare_groups(&groups, &mut sources),
            Err(error) => {
                report_account_read(report, account, "groups", "cannot read /etc/group", error)
            }
        }
    }
    account.needs_identity_refresh = !account.create
        && account.attributes.iter().any(|row| {
            row.needs_change && matches!(row.attribute, "uid" | "primary_group" | "home")
        });
    plan_password(
        account,
        local,
        declarations,
        bundle,
        key,
        sources.remove("locked"),
        report,
    );
}

impl AccountPlan {
    fn compare_groups(
        &mut self,
        db: &GroupDatabase,
        sources: &mut BTreeMap<&'static str, Vec<Source>>,
    ) {
        let primary_before = self.user.as_ref().map(|user| user.gid);
        if let Some(primary) = &mut self.desired_primary_group {
            primary.gid = db.resolve(&primary.requested);
            let needs_change = primary.gid.is_none() || primary.gid != primary_before;
            if let Some(row) = self
                .attributes
                .iter_mut()
                .find(|row| row.attribute == "primary_group")
            {
                row.needs_change = needs_change;
            } else {
                self.attributes.push(AccountAttributePlan {
                    attribute: "primary_group",
                    before: json!(primary_before),
                    after: json!(primary.requested),
                    needs_change,
                    sources: sources.remove("primary_group").unwrap_or_default(),
                });
            }
        }
        if let Some(groups) = &mut self.desired_groups {
            let before = self.user.as_ref().map_or_else(BTreeSet::new, |user| {
                db.supplementary(&self.name, Some(user.gid))
            });
            let gid = self
                .desired_primary_group
                .as_ref()
                .and_then(|target| target.gid)
                .or(primary_before);
            let after = groups.desired(&before, db, gid);
            let needs_change = before != after || db.supplementary(&self.name, gid) != after;
            let after_json = json!(after);
            groups.final_groups = Some(after.into_iter().collect());
            if let Some(row) = self
                .attributes
                .iter_mut()
                .find(|row| row.attribute == "groups")
            {
                row.before = json!(before);
                row.after = after_json;
                row.needs_change = needs_change;
            } else {
                self.attributes.push(AccountAttributePlan {
                    attribute: "groups",
                    before: json!(before),
                    after: after_json,
                    needs_change,
                    sources: sources.remove("groups").unwrap_or_default(),
                });
            }
        }
        self.needs_identity_refresh = !self.create
            && self.attributes.iter().any(|row| {
                row.needs_change && matches!(row.attribute, "uid" | "primary_group" | "home")
            });
    }
}

pub(crate) fn validate_groups(plan: &mut Plan) {
    if !plan
        .accounts
        .iter()
        .any(|account| account.desired_primary_group.is_some() || account.desired_groups.is_some())
    {
        return;
    }
    let db = match GroupDatabase::read() {
        Ok(db) => db,
        Err(error) => {
            plan.incomplete(
                Issue::message(format!("cannot read /etc/group: {error}")),
                error.kind() == io::ErrorKind::PermissionDenied,
            );
            return;
        }
    };
    let pending_sysuser_groups: BTreeSet<_> = plan
        .accounts
        .iter()
        .filter(|account| account.user.is_none() && account.sysuser.is_some())
        .map(|account| account.name.clone())
        .collect();
    for account in &mut plan.accounts {
        account.compare_groups(&db, &mut BTreeMap::new());
        if let Some(primary) = &account.desired_primary_group
            && primary.gid.is_none()
            && !matches!(&primary.requested, PrimaryGroup::Name(name) if pending_sysuser_groups.contains(name))
        {
            let group = json!(primary.requested);
            plan.errors.push(account.issue(
                "primary_group",
                format!("missing primary group {group} in /etc/group"),
            ));
        }
        if let Some(groups) = &account.desired_groups {
            let missing: Vec<_> = groups
                .add
                .iter()
                .filter(|name| db.gid(name).is_none() && !pending_sysuser_groups.contains(*name))
                .collect();
            if !missing.is_empty() {
                plan.errors.push(account.issue(
                    "groups",
                    format!("missing supplementary groups in /etc/group: {missing:?}"),
                ));
            }
        }
    }
}

pub(super) fn check_login_shell_conflicts(plan: &mut Plan) {
    for account in plan
        .accounts
        .iter()
        .filter(|account| account.desired_nologin)
    {
        if let Some(shell) = plan.login_shells.iter().find(|shell| {
            shell.name == account.name
                && shell.operation != LoginShellOperation::Release
                && if account.sysuser.is_some() {
                    shell
                        .after
                        .as_deref()
                        .is_some_and(|path| !super::sysusers::is_nologin(path))
                } else {
                    shell.after.is_some() && !shell.sources.is_empty()
                }
        }) {
            let mut issue =
                account.issue("nologin", "nologin conflicts with a declared login_shell");
            issue.sources.extend(shell.sources.clone());
            plan.errors.push(issue);
        }
    }
}

fn report_account_read(
    report: &mut Plan,
    account: &AccountPlan,
    attribute: &'static str,
    action: &str,
    error: io::Error,
) {
    report.incomplete(
        account.issue(attribute, format!("{action}: {error}")),
        error.kind() == io::ErrorKind::PermissionDenied,
    );
}

fn password_candidate<'a>(
    account: &AccountPlan,
    declarations: &[&'a Declaration<BlobContent>],
    report: &mut Plan,
) -> Option<(&'a [BlobFragment], Vec<Source>)> {
    let mut candidates = Vec::new();
    for &declaration in declarations {
        let Some(content) = &declaration.content else {
            continue;
        };
        if let BlobData::Sensitive { secret_parts } = &content.data
            && matches!(
                secret_parts.as_slice(),
                [BlobFragment::Secret {
                    format: SecretFormat::Raw,
                    ..
                }]
            )
        {
            candidates.push(Candidate {
                declaration,
                rank: (&content.priority).into(),
                value: secret_parts.as_slice(),
                origin: Some(&content.origin),
            });
        } else {
            invalid(
                report,
                declaration,
                None,
                "password",
                "expected one system-level raw age secret",
            );
        }
    }
    let rank = candidates.iter().map(|candidate| candidate.rank).max()?;
    let top: Vec<_> = candidates
        .iter()
        .filter(|candidate| candidate.rank == rank)
        .collect();
    if top.iter().any(|candidate| candidate.value != top[0].value) {
        let sources = top
            .iter()
            .map(|candidate| source(candidate.declaration, candidate.origin))
            .collect();
        report.errors.push(account_issue(
            &account.name,
            "password",
            "conflicting password secret declarations at the same priority",
            sources,
        ));
        return None;
    }
    let selected = choose(&candidates, Path::new(&account.name), "password")
        .map_err(|issue| report.errors.push(issue))
        .ok()??;
    Some((*selected.value, selected.sources))
}

fn plan_password(
    account: &mut AccountPlan,
    local: Option<&LocalAccount>,
    declarations: &[&Declaration<BlobContent>],
    bundle: &VerifiedBundle,
    key: &TargetKey,
    locked_sources: Option<Vec<Source>>,
    report: &mut Plan,
) {
    let error_count = report.errors.len();
    let selected = password_candidate(account, declarations, report);
    if report.errors.len() != error_count
        || (selected.is_none() && account.desired_locked.is_none())
    {
        return;
    }
    if let Some(local) = local
        && !local.uses_shadow
    {
        let attribute = if selected.is_some() {
            "password"
        } else {
            "locked"
        };
        report.errors.push(account.issue(
            attribute,
            "account must use shadow passwords (/etc/passwd password field must be \"x\")",
        ));
        return;
    }
    let has_password = selected.is_some();
    if let Some((parts, sources)) = selected {
        account.attributes.push(AccountAttributePlan {
            attribute: "password",
            before: json!("<redacted>"),
            after: json!("<redacted>"),
            needs_change: false,
            sources,
        });
        account.password_material = match sensitive::materialize(bundle, parts, key) {
            Ok(content) => match validate_hash(content.bytes()) {
                Ok(hash) => Some(Zeroizing::new(hash.to_owned())),
                Err(message) => {
                    report.errors.push(account.issue("password", message));
                    None
                }
            },
            Err((message, permission_denied)) => {
                report.incomplete(account.issue("password", message), permission_denied);
                return;
            }
        };
    }
    if report.errors.len() != error_count {
        return;
    }
    let raw = if account.create {
        Zeroizing::new("!".to_owned())
    } else {
        match read_shadow(&account.name) {
            Ok(raw) => raw,
            Err(error) => {
                let attribute = if has_password { "password" } else { "locked" };
                report_account_read(report, account, attribute, "cannot read /etc/shadow", error);
                return;
            }
        }
    };
    match password_change(
        &raw,
        account.password_material.as_deref().map(String::as_str),
        account.desired_locked,
    ) {
        Ok(change) => {
            account.password_needs_change = change.write;
            account.lock_needs_change = change.lock.is_some();
            if let Some(row) = account
                .attributes
                .iter_mut()
                .find(|row| row.attribute == "password")
            {
                row.needs_change = change.write;
            }
            if let Some(after) = account.desired_locked {
                account.attributes.push(AccountAttributePlan {
                    attribute: "locked",
                    before: json!(change.was_locked),
                    after: json!(after),
                    needs_change: change.lock.is_some()
                        || (change.write && change.write_locked != change.was_locked),
                    sources: locked_sources.unwrap_or_default(),
                });
            }
        }
        Err(message) => report.errors.push(account_issue(
            &account.name,
            "locked",
            message,
            locked_sources.unwrap_or_default(),
        )),
    }
}

fn validate_hash(bytes: &[u8]) -> Result<&str, &'static str> {
    let hash = std::str::from_utf8(bytes).map_err(|_| "password hash is not valid UTF-8")?;
    let hash = hash.trim_end_matches(['\r', '\n']);
    if hash.len() < 13
        || !hash.starts_with('$')
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b':')
    {
        return Err("invalid crypt(3) password hash");
    }
    Ok(hash)
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct PasswordChange {
    pub(crate) write: bool,
    pub(crate) write_locked: bool,
    pub(crate) lock: Option<bool>,
    was_locked: bool,
}

pub(crate) fn password_change(
    raw: &str,
    hash: Option<&str>,
    locked: Option<bool>,
) -> Result<PasswordChange, &'static str> {
    let was_locked = raw.starts_with('!') || raw == "*";
    let base_hash = raw.trim_start_matches('!');
    let (write, write_locked, lock) = match (hash, locked) {
        (Some(hash), Some(true)) => {
            if base_hash != hash {
                (true, true, None)
            } else {
                (false, false, (!was_locked).then_some(true))
            }
        }
        (Some(hash), _) => (raw != hash, false, None),
        (None, Some(false)) if base_hash.is_empty() || base_hash == "*" => {
            return Err("cannot unlock an account without a usable password hash");
        }
        (None, Some(locked)) => (false, false, (was_locked != locked).then_some(locked)),
        (None, None) => (false, false, None),
    };
    Ok(PasswordChange {
        write,
        write_locked,
        lock,
        was_locked,
    })
}

pub(crate) struct LocalAccount {
    pub(crate) name: String,
    pub(crate) uses_shadow: bool,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) comment: String,
    pub(crate) home: String,
    pub(crate) shell: String,
}

impl LocalAccount {
    pub(crate) fn target(&self) -> TargetUser {
        TargetUser {
            name: self.name.clone(),
            uid: self.uid,
            gid: self.gid,
            home: PathBuf::from(&self.home),
        }
    }
}

fn parse_passwd(passwd: &str) -> Vec<LocalAccount> {
    passwd
        .lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split(':').collect();
            let [name, password, uid, gid, comment, home, shell] = fields.as_slice() else {
                return None;
            };
            Some(LocalAccount {
                name: (*name).to_owned(),
                uses_shadow: *password == "x",
                uid: uid.parse().ok()?,
                gid: gid.parse().ok()?,
                comment: (*comment).to_owned(),
                home: (*home).to_owned(),
                shell: (*shell).to_owned(),
            })
        })
        .collect()
}

pub(crate) fn read_passwd() -> io::Result<Vec<LocalAccount>> {
    fs::read_to_string("/etc/passwd").map(|passwd| parse_passwd(&passwd))
}

fn matching_local<'a>(
    passwd: &'a [LocalAccount],
    name: &str,
    user: &User,
) -> io::Result<&'a LocalAccount> {
    let mut matching = passwd.iter().filter(|entry| entry.name == name);
    let local = matching.next().filter(|entry| {
        user.name == name
            && entry.uid == user.uid.as_raw()
            && entry.gid == user.gid.as_raw()
            && user.dir.to_str() == Some(entry.home.as_str())
            && user.shell.to_str() == Some(entry.shell.as_str())
            && matching.next().is_none()
    });
    local.ok_or_else(nonlocal_account)
}

fn nonlocal_account() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "account is not a matching unique local /etc/passwd entry",
    )
}

pub(crate) fn read_local_account<'a>(
    passwd: &'a [LocalAccount],
    name: &str,
) -> io::Result<Option<&'a LocalAccount>> {
    match User::from_name(name)? {
        Some(user) => matching_local(passwd, name, &user).map(Some),
        None if passwd.iter().any(|entry| entry.name == name) => Err(nonlocal_account()),
        None => Ok(None),
    }
}

pub(crate) struct GroupDatabase {
    by_name: BTreeMap<String, (u32, BTreeSet<String>)>,
    by_gid: BTreeMap<u32, String>,
}

impl GroupDatabase {
    fn parse(groups: &str) -> Self {
        let mut by_name = BTreeMap::new();
        let mut by_gid = BTreeMap::new();
        for line in groups.lines() {
            let fields: Vec<_> = line.split(':').collect();
            if let [name, _, gid, members] = fields.as_slice()
                && let Ok(gid) = gid.parse()
            {
                by_gid.entry(gid).or_insert_with(|| (*name).to_owned());
                let (_, entries) = by_name
                    .entry((*name).to_owned())
                    .or_insert_with(|| (gid, BTreeSet::new()));
                entries.extend(
                    members
                        .split(',')
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned),
                );
            }
        }
        Self { by_name, by_gid }
    }

    pub(crate) fn read() -> io::Result<Self> {
        fs::read_to_string("/etc/group").map(|groups| Self::parse(&groups))
    }

    pub(crate) fn gid(&self, name: &str) -> Option<u32> {
        self.by_name.get(name).map(|(gid, _)| *gid)
    }

    pub(crate) fn resolve(&self, group: &PrimaryGroup) -> Option<u32> {
        match group {
            PrimaryGroup::Name(name) => self.gid(name),
            PrimaryGroup::Gid(gid) => self.by_gid.contains_key(gid).then_some(*gid),
        }
    }

    pub(crate) fn supplementary(
        &self,
        account: &str,
        primary_gid: Option<u32>,
    ) -> BTreeSet<String> {
        self.by_name
            .iter()
            .filter(|(_, (gid, members))| Some(*gid) != primary_gid && members.contains(account))
            .map(|(name, _)| name.clone())
            .collect()
    }
}

fn shadow_field<'a>(shadow: &'a str, name: &str) -> io::Result<&'a str> {
    let mut matching = shadow.lines().filter_map(|line| {
        let mut fields = line.split(':');
        (fields.next() == Some(name))
            .then(|| fields.next())
            .flatten()
    });
    match (matching.next(), matching.next()) {
        (Some(field), None) => Ok(field),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "account requires a unique /etc/shadow entry",
        )),
    }
}

pub(crate) fn read_shadow(name: &str) -> io::Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new(Vec::new());
    fs::File::open("/etc/shadow")?.read_to_end(&mut bytes)?;
    let shadow = std::str::from_utf8(&bytes).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "/etc/shadow is not valid UTF-8")
    })?;
    shadow_field(shadow, name).map(|field| Zeroizing::new(field.to_owned()))
}

pub(crate) fn account_issue(
    name: &str,
    attribute: &'static str,
    message: impl std::fmt::Display,
    sources: Vec<Source>,
) -> Issue {
    Issue {
        path: None,
        attribute: Some(attribute),
        message: format!("account {name:?}: {message}"),
        sources,
    }
}

fn valid_new_name(name: &str) -> bool {
    let base = name.strip_suffix('$').unwrap_or(name);
    !base.is_empty()
        && !matches!(base, "." | "..")
        && !name.starts_with('-')
        && !name.bytes().all(|byte| byte.is_ascii_digit())
        && name.len() < 256
        && base
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "$6$salt$fixture-hash";
    const OTHER: &str = "$6$salt$other-fixture";

    #[test]
    fn parses_passwd_with_exact_local_fields() {
        let mut passwd = parse_passwd(
            "root:x:0:0:Super User:/root:/bin/sh\nalice:x:1200:30::/srv/alice:/bin/bash\ninvalid:x:bad:30::/:/bin/sh\n",
        );
        assert_eq!(passwd.len(), 2);
        let alice = User {
            name: "alice".into(),
            passwd: c"x".to_owned(),
            uid: Uid::from_raw(1200),
            gid: nix::unistd::Gid::from_raw(30),
            gecos: std::ffi::CString::default(),
            dir: "/srv/alice".into(),
            shell: "/bin/bash".into(),
        };
        let entry = matching_local(&passwd, "alice", &alice).unwrap();
        assert_eq!((entry.uid, entry.gid), (1200, 30));
        assert_eq!(
            (&entry.comment[..], &entry.home[..], &entry.shell[..]),
            ("", "/srv/alice", "/bin/bash")
        );
        let mut other = alice.clone();
        other.shell = "/bin/sh".into();
        assert!(matching_local(&passwd, "alice", &other).is_err());
        other = alice.clone();
        other.dir = "/home/alice".into();
        assert!(matching_local(&passwd, "alice", &other).is_err());
        passwd.extend(parse_passwd("alice:x:1200:30::/srv/alice:/bin/bash\n"));
        assert!(matching_local(&passwd, "alice", &alice).is_err());
    }

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn groups_preserve_unmanaged_membership_only_in_append_mode() {
        let groups = GroupDatabase::parse(
            "staff:x:30:alice\nstaff-alias:x:30:alice\naudio:x:40:alice\nwheel:x:50:alice,bob\nvideo:x:60:\n",
        );
        assert_eq!(groups.gid("staff"), Some(30));
        assert_eq!(groups.resolve(&PrimaryGroup::Gid(30)), Some(30));
        assert_eq!(groups.resolve(&PrimaryGroup::Gid(99)), None);
        let before = groups.supplementary("alice", Some(30));
        assert_eq!(before, names(&["audio", "wheel"]));
        let mut plan = TargetGroupsPlan {
            mode: GroupsMode::Append,
            add: names(&["staff", "video"]),
            remove: names(&["audio"]),
            final_groups: None,
        };
        assert_eq!(
            plan.desired(&before, &groups, Some(30)),
            names(&["video", "wheel"])
        );
        assert_eq!(
            plan.desired(&before, &groups, Some(50)),
            names(&["staff", "video"])
        );
        plan.mode = GroupsMode::Exact;
        plan.remove.clear();
        assert_eq!(plan.desired(&before, &groups, Some(30)), names(&["video"]));
        plan.add.clear();
        assert!(plan.desired(&before, &groups, Some(30)).is_empty());
    }

    #[test]
    fn parses_shadow_fields_and_validates_crypt_hashes() {
        let shadow = format!(
            "root:!:19000:0:99999:7:::\nalice:!{HASH}:19000:0:99999:7:::\nguest::19000::::::\n"
        );
        assert_eq!(shadow_field(&shadow, "root").unwrap(), "!");
        assert_eq!(shadow_field(&shadow, "guest").unwrap(), "");
        assert_eq!(
            shadow_field(&shadow, "alice")
                .unwrap()
                .trim_start_matches('!'),
            HASH
        );
        assert!(shadow_field(&shadow, "missing").is_err());
        assert!(shadow_field("alice:!:\nalice:*:\n", "alice").is_err());
        assert_eq!(
            validate_hash(format!("{HASH}\r\n").as_bytes()).unwrap(),
            HASH
        );
        assert_eq!(validate_hash(b"$123456789012").unwrap(), "$123456789012");
        for invalid in [
            b"".as_slice(),
            b"$12345678901",
            b"$6$bad\xfffixture",
            b"*$6$salt$long",
            b"!$6$salt$long",
            b"$6$salt$not valid",
            b"$6$salt$not:valid",
            b"$6$salt$not\nvalid",
            b"$6$salt$not\x7fvalid",
        ] {
            assert!(validate_hash(invalid).is_err());
        }
    }

    #[test]
    fn password_and_lock_changes_converge_without_unlocking_empty_accounts() {
        let locked_hash = format!("!{HASH}");
        for (raw, desired, locked, write, write_locked, lock) in [
            ("!", None, None, false, false, None),
            ("!", None, Some(true), false, false, None),
            ("*", None, Some(true), false, false, None),
            (HASH, None, Some(true), false, false, Some(true)),
            (&locked_hash, None, Some(false), false, false, Some(false)),
            (HASH, None, Some(false), false, false, None),
            ("!", Some(HASH), Some(true), true, true, None),
            (OTHER, Some(HASH), Some(true), true, true, None),
            (HASH, Some(HASH), Some(true), false, false, Some(true)),
            (&locked_hash, Some(HASH), Some(true), false, false, None),
            (&locked_hash, Some(HASH), None, true, false, None),
            (&locked_hash, Some(HASH), Some(false), true, false, None),
            (HASH, Some(HASH), None, false, false, None),
            ("!", Some(HASH), None, true, false, None),
        ] {
            let change = password_change(raw, desired, locked).unwrap();
            assert_eq!(
                (change.write, change.write_locked, change.lock),
                (write, write_locked, lock)
            );
        }
        for raw in ["", "!", "!!", "*", "!*"] {
            assert!(password_change(raw, None, Some(false)).is_err());
        }
    }
}
