pub(crate) mod withdrawal;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fmt::Write;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use nix::unistd::{User, getegid, geteuid, getgid, getuid};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};

use crate::build::Declaration;
use crate::bundle::{BlobContent, VerifiedBundle};
use crate::config::SYSTEM_ENVIRONMENT_SNAPSHOT as SYSTEM_FILE;

use super::resolve::{self, Candidate, Rank, ResolvedResource};
use super::{DesiredKind, DesiredResource, Issue, Plan, Source, TargetUser};

const USER_FILE: &str = ".local/state/dotm/environment.json";

type EnvDeclaration = Declaration<BlobContent>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum PathRule {
    Replace {
        replace: Vec<String>,
    },
    Modify {
        #[serde(default)]
        prepend: Vec<String>,
        #[serde(default)]
        append: Vec<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    version: u32,
    pub vars: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathRule>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            version: 1,
            vars: BTreeMap::new(),
            path: None,
        }
    }
}

impl Layer {
    fn values(&self) -> BTreeMap<String, Value> {
        let mut values = self
            .vars
            .iter()
            .map(|(name, value)| (name.clone(), json!(value)))
            .collect::<BTreeMap<_, _>>();
        if let Some(path) = &self.path {
            values.insert("PATH".into(), json!(path));
        }
        values
    }

    fn validate(&self) -> io::Result<()> {
        if self.version != 1 {
            return Err(invalid_snapshot("unsupported environment snapshot version"));
        }
        for (name, value) in &self.vars {
            if !valid_name(name) || name == "PATH" || !valid_literal(value) {
                return Err(invalid_snapshot(format!(
                    "invalid environment variable {name:?}"
                )));
            }
        }
        if let Some(path) = &self.path {
            let (first, last) = match path {
                PathRule::Replace { replace } => (replace.as_slice(), &[][..]),
                PathRule::Modify { prepend, append } => (prepend.as_slice(), append.as_slice()),
            };
            if first
                .iter()
                .chain(last)
                .any(|directory| !valid_directory(directory))
            {
                return Err(invalid_snapshot("invalid directory in PATH rule"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct VariableChange {
    pub name: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub sources: Vec<Source>,
}

#[derive(Debug, Serialize)]
pub struct EnvironmentPlan {
    pub account: Option<String>,
    pub path: PathBuf,
    pub variables: Vec<VariableChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<EnvironmentOverride>,
}

#[derive(Debug, Serialize)]
pub struct EnvironmentOverride {
    pub name: String,
    #[serde(serialize_with = "serialize_override_path")]
    pub path: PathBuf,
    pub sources: Vec<Source>,
}

fn serialize_override_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    if let Some(path) = path.to_str() {
        return serializer.serialize_str(path);
    }
    // External environment.d files can have arbitrary bytes in their names.
    let mut display = String::new();
    for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
        display.push_str(&chunk.valid().replace('\\', "\\\\"));
        for byte in chunk.invalid() {
            write!(display, "\\x{byte:02x}").expect("writing to a String");
        }
    }
    serializer.serialize_str(&display)
}

pub(super) fn record_systemd(
    report: &mut Plan,
    path: &Path,
    user: Option<&TargetUser>,
    layer: &Layer,
    sources: &BTreeMap<String, Vec<Source>>,
    overrides: Vec<EnvironmentOverride>,
) {
    let mut entry = summarize(path, user, layer, sources, false);
    entry.entry = Some("the next systemd service start");
    entry.overrides = overrides;
    report.environment.push(entry);
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Order {
    First,
    Normal,
    Last,
}

#[derive(PartialEq, Eq)]
pub(super) enum Setting {
    Literal(String),
    Replace(Vec<String>),
    Modify {
        prepend: Vec<(Order, String)>,
        append: Vec<(Order, String)>,
    },
}

#[derive(Ord, PartialOrd, Eq, PartialEq)]
enum Scope {
    System,
    User(u32),
    Pending(String),
}

#[derive(Default)]
struct ScopeCandidates<'a> {
    user: Option<TargetUser>,
    values: BTreeMap<String, Vec<Candidate<'a, Setting>>>,
}

pub(super) struct ResolvedLayer {
    pub user: Option<TargetUser>,
    pub layer: Layer,
    pub sources: BTreeMap<String, Vec<Source>>,
}

pub(super) fn resources<'a>(
    bundle: &'a VerifiedBundle,
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    history: Option<&crate::state::WithdrawalRecords>,
    report: &mut Plan,
) -> Vec<ResolvedLayer> {
    let mut layers = Vec::new();
    let mut scopes = BTreeMap::<Scope, ScopeCandidates<'a>>::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind != "env" {
            continue;
        }
        let Some((name, rank, mut value, user_scope)) = parse(declaration) else {
            resolve::invalid(
                report,
                declaration,
                None,
                "environment",
                format!(
                    "invalid environment declaration for {:?}",
                    declaration
                        .arguments
                        .first()
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                ),
            );
            continue;
        };
        let (scope, user) = if user_scope {
            let count = report.deferred_resources.len();
            match resolve::resolve_user(
                declaration,
                Path::new("~").join(USER_FILE).as_path(),
                report,
            ) {
                Some(Some(user)) => match canonical_account(&user) {
                    Ok(user) => (Scope::User(user.uid), Some(user)),
                    Err(error) => {
                        let mut issue = Issue::message(format!(
                            "cannot resolve environment account {}: {error}",
                            user.name
                        ));
                        issue.sources.push(resolve::source(declaration, None));
                        report.incomplete(issue, error.kind() == io::ErrorKind::PermissionDenied);
                        continue;
                    }
                },
                _ if report.deferred_resources.len() != count => (
                    Scope::Pending(declaration.target_user.clone().expect("validated account")),
                    None,
                ),
                _ => continue,
            }
        } else {
            (Scope::System, None)
        };
        if let (Some(user), Setting::Modify { prepend, append }) = (&user, &mut value)
            && !expand_home_fragments(user, prepend.iter_mut().chain(append))
        {
            resolve::invalid(
                report,
                declaration,
                None,
                "environment",
                "invalid PATH after expanding the target user home",
            );
            continue;
        }
        let current = scopes.entry(scope).or_default();
        current.user = user;
        current
            .values
            .entry(name.to_owned())
            .or_default()
            .push(Candidate {
                declaration,
                rank,
                value,
                origin: None,
            });
    }

    for (scope, scope_candidates) in scopes {
        let file = match &scope {
            Scope::System => PathBuf::from(SYSTEM_FILE),
            Scope::User(_) => scope_candidates
                .user
                .as_ref()
                .expect("known account")
                .home
                .join(USER_FILE),
            Scope::Pending(_) => Path::new("~").join(USER_FILE),
        };
        let Some((layer, sources)) = resolve_layer(&file, scope_candidates.values, report) else {
            continue;
        };
        if matches!(scope, Scope::Pending(_)) {
            continue;
        }
        let all_sources = sources.values().flatten().cloned().collect::<Vec<_>>();
        if let Some(existing) = desired.get(&file) {
            let mut issue = Issue::at(
                &file,
                "environment",
                "generated environment snapshot conflicts with a file declaration",
            );
            issue.sources = all_sources;
            if let Some(ResolvedResource::Complete(resource)) = existing {
                issue
                    .sources
                    .extend(resource.sources.values().flatten().cloned());
            }
            report.errors.push(issue);
            continue;
        }
        let user = scope_candidates.user;
        let (uid, gid) = user.as_ref().map_or((0, 0), |user| (user.uid, user.gid));
        report.environment.push(summarize(
            &file,
            user.as_ref(),
            &layer,
            &sources,
            history.is_some_and(|history| !history.sensitive.contains_key(&file)),
        ));
        report
            .environment_files
            .insert(file.clone(), withdrawal::Artifact::Snapshot);
        desired.insert(
            file.clone(),
            Some(ResolvedResource::Complete(DesiredResource {
                path: file,
                kind: DesiredKind::File {
                    content: Some(serde_json::to_vec(&layer).expect("serializable environment")),
                },
                mode: Some(if user.is_some() { 0o600 } else { 0o644 }),
                uid: Some(uid),
                gid: Some(gid),
                user: user.clone(),
                validate: None,
                hidden_backup: false,
                sources: BTreeMap::from([("type", all_sources.clone()), ("content", all_sources)]),
            })),
        );
        layers.push(ResolvedLayer {
            user,
            layer,
            sources,
        });
    }
    layers
}

fn canonical_account(user: &TargetUser) -> io::Result<TargetUser> {
    let canonical = User::from_uid(user.uid.into())?
        .filter(|entry| {
            entry.dir.is_absolute()
                && !entry
                    .dir
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
        })
        .ok_or_else(|| io::Error::other("account has no absolute home in NSS"))?;
    Ok(TargetUser {
        name: canonical.name,
        uid: canonical.uid.as_raw(),
        gid: canonical.gid.as_raw(),
        home: canonical.dir,
    })
}

pub(super) fn resolve_layer(
    path: &Path,
    variables: BTreeMap<String, Vec<Candidate<'_, Setting>>>,
    report: &mut Plan,
) -> Option<(Layer, BTreeMap<String, Vec<Source>>)> {
    let mut layer = Layer::default();
    let mut sources = BTreeMap::new();
    let error_count = report.errors.len();
    for (name, candidates) in variables {
        let selection = match resolve::choose_with_module_equivalence(
            &candidates,
            path,
            "environment",
            |left, right| {
                left == right
                    || matches!(
                        (left, right),
                        (Setting::Modify { .. }, Setting::Modify { .. })
                    )
            },
        ) {
            Ok(Some(selection)) => selection,
            Ok(None) => continue,
            Err(mut error) => {
                error.message = format!("{name}: {}", error.message);
                report.errors.push(error);
                continue;
            }
        };
        let mut locations = selection.sources;
        match selection.value {
            Setting::Literal(value) => {
                layer.vars.insert(name.clone(), value.clone());
            }
            Setting::Replace(replace) => {
                layer.path = Some(PathRule::Replace {
                    replace: replace.clone(),
                });
            }
            Setting::Modify { .. } => {
                let mut before = Vec::new();
                let mut after = Vec::new();
                locations.clear();
                for candidate in &candidates {
                    if let Setting::Modify { prepend, append } = &candidate.value {
                        before.extend(prepend.iter());
                        after.extend(append.iter());
                        locations.push(resolve::source(candidate.declaration, None));
                    }
                }
                before.sort_by_key(|item| item.0);
                after.sort_by_key(|item| item.0);
                let mut seen = BTreeSet::new();
                let mut unique = |paths: Vec<&(Order, String)>| {
                    paths
                        .into_iter()
                        .filter_map(|(_, path)| seen.insert(path.clone()).then_some(path.clone()))
                        .collect()
                };
                layer.path = Some(PathRule::Modify {
                    prepend: unique(before),
                    append: unique(after),
                });
            }
        }
        sources.insert(name, locations);
    }
    (report.errors.len() == error_count).then_some((layer, sources))
}

fn summarize(
    path: &Path,
    user: Option<&TargetUser>,
    layer: &Layer,
    sources: &BTreeMap<String, Vec<Source>>,
    show_current: bool,
) -> EnvironmentPlan {
    let before = show_current
        .then(|| open_snapshot(path).ok().flatten())
        .flatten()
        .and_then(|file| serde_json::from_reader::<_, Layer>(io::BufReader::new(file)).ok())
        .map_or_else(BTreeMap::new, |current| current.values());
    let after = layer.values();
    let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    let variables = keys
        .into_iter()
        .map(|key| VariableChange {
            name: key.clone(),
            before: before.get(key).cloned(),
            after: after.get(key).cloned(),
            sources: sources.get(key).cloned().unwrap_or_default(),
        })
        .collect();
    EnvironmentPlan {
        account: user.map(|user| user.name.clone()),
        path: path.to_owned(),
        variables,
        entry: None,
        overrides: Vec::new(),
    }
}

fn parse(declaration: &EnvDeclaration) -> Option<(&str, Rank, Setting, bool)> {
    let [argument] = declaration.arguments.as_slice() else {
        return None;
    };
    let name = argument.as_str().filter(|name| valid_name(name))?;
    let user = match declaration.attributes.get("scope")?.as_str()? {
        "system" => false,
        "user"
            if declaration
                .target_user
                .as_deref()
                .is_some_and(|account| !account.is_empty() && !account.contains('\0')) =>
        {
            true
        }
        _ => return None,
    };
    if declaration.content.is_some()
        || declaration
            .attributes
            .keys()
            .any(|key| !matches!(key.as_str(), "value" | "scope" | "append" | "prepend"))
    {
        return None;
    }
    let prepend = declaration.attributes.get("prepend");
    let append = declaration.attributes.get("append");
    match declaration.attributes.get("value") {
        Some(raw) if prepend.is_none() && append.is_none() => {
            let (rank, value) = literal(name, raw)?;
            Some((name, rank, value, user))
        }
        None if name == "PATH" && (prepend.is_some() || append.is_some()) => Some((
            name,
            Rank::Normal,
            Setting::Modify {
                prepend: parse_paths(prepend, user)?,
                append: parse_paths(append, user)?,
            },
            user,
        )),
        _ => None,
    }
}

pub(super) fn literal(name: &str, raw: &Value) -> Option<(Rank, Setting)> {
    if !valid_name(name) {
        return None;
    }
    let (value, rank) = resolve::prioritized(raw)?;
    let setting = if name == "PATH" {
        Setting::Replace(
            value
                .as_array()?
                .iter()
                .map(|item| {
                    item.as_str()
                        .filter(|path| valid_directory(path))
                        .map(str::to_owned)
                })
                .collect::<Option<Vec<_>>>()?,
        )
    } else {
        Setting::Literal(
            value
                .as_str()
                .filter(|value| valid_literal(value))?
                .to_owned(),
        )
    };
    Some((rank, setting))
}

fn expand_home_fragments<'a>(
    user: &TargetUser,
    fragments: impl Iterator<Item = &'a mut (Order, String)>,
) -> bool {
    for (_, entry) in fragments {
        if let Some(relative) = entry.strip_prefix("~/") {
            let Ok(expanded) = user.home.join(relative).into_os_string().into_string() else {
                return false;
            };
            if !valid_directory(&expanded) {
                return false;
            }
            *entry = expanded;
        }
    }
    true
}

fn valid_home_fragment(value: &str) -> bool {
    valid_literal(value)
        && !value.contains(':')
        && value.strip_prefix("~/").is_some_and(|suffix| {
            suffix
                .split('/')
                .all(|part| !matches!(part, "" | "." | ".."))
        })
}

fn parse_paths(value: Option<&Value>, user_scope: bool) -> Option<Vec<(Order, String)>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    value
        .as_array()?
        .iter()
        .map(|item| {
            let (order, directory) = match item.get("$dotm") {
                Some(modifier) => {
                    let order = match modifier.as_str()? {
                        "first" => Order::First,
                        "last" => Order::Last,
                        _ => return None,
                    };
                    (order, item.get("value")?)
                }
                None => (Order::Normal, item),
            };
            Some((
                order,
                directory
                    .as_str()
                    .filter(|path| {
                        valid_directory(path) || (user_scope && valid_home_fragment(path))
                    })?
                    .to_owned(),
            ))
        })
        .collect()
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn valid_literal(value: &str) -> bool {
    !value.contains(['\0', '\r', '\n'])
}

fn valid_directory(value: &str) -> bool {
    Path::new(value).is_absolute() && valid_literal(value) && !value.contains(':')
}

fn invalid_snapshot(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn open_snapshot(path: &Path) -> io::Result<Option<std::fs::File>> {
    let Some(parent) = super::open_parent(path)? else {
        return Ok(None);
    };
    match super::open_regular(
        &super::descriptor_path(&parent).join(path.file_name().expect("snapshot file name")),
    ) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_snapshot(path: &Path, uid: u32, forbidden_mode: u32) -> io::Result<Option<Layer>> {
    let load = || {
        let Some(file) = open_snapshot(path)? else {
            return Ok(None);
        };
        let metadata = file.metadata()?;
        if metadata.uid() != uid || metadata.mode() & forbidden_mode != 0 {
            return Err(invalid_snapshot(
                "unexpected owner or permissions for environment snapshot",
            ));
        }
        let layer: Layer = serde_json::from_reader(io::BufReader::new(file))
            .map_err(|error| invalid_snapshot(error.to_string()))?;
        layer.validate()?;
        Ok(Some(layer))
    };
    load().map_err(|error: io::Error| {
        io::Error::new(error.kind(), format!("{}: {error}", path.display()))
    })
}

pub struct CurrentEnvironment {
    pub system: Option<Layer>,
    pub user: Option<Layer>,
    pub effective: EffectiveEnvironment,
}

#[derive(Default)]
pub struct EffectiveEnvironment {
    pub vars: BTreeMap<String, String>,
    pub path: Option<Vec<OsString>>,
}

pub fn inspect_current() -> io::Result<CurrentEnvironment> {
    load_current(false).map(|(_, environment)| environment)
}

fn load_current(action: bool) -> io::Result<(User, CurrentEnvironment)> {
    let uid = getuid();
    if uid != geteuid() || getgid() != getegid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "environment execution requires the calling account's privileges",
        ));
    }
    let account = User::from_uid(uid)?
        .filter(|account| {
            account.dir.is_absolute()
                && !account
                    .dir
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
        })
        .ok_or_else(|| {
            io::Error::other(format!(
                "no account with an absolute NSS home for UID {uid}"
            ))
        })?;
    let system = read_snapshot(Path::new(SYSTEM_FILE), 0, 0o022)?;
    let user = if action && uid.is_root() {
        None
    } else {
        read_snapshot(&account.dir.join(USER_FILE), uid.as_raw(), 0o077)?
    };
    let mut effective = EffectiveEnvironment::default();
    for layer in system.iter().chain(user.iter()) {
        effective.vars.extend(layer.vars.clone());
        if let Some(rule) = &layer.path {
            let inherited = effective.path.take().unwrap_or_else(|| {
                env::var_os("PATH")
                    .as_deref()
                    .into_iter()
                    .flat_map(env::split_paths)
                    .map(PathBuf::into_os_string)
                    .collect()
            });
            effective.path = Some(apply_path_rule(rule, inherited));
        }
    }
    Ok((
        account,
        CurrentEnvironment {
            system,
            user,
            effective,
        },
    ))
}

pub fn exec(program: &std::ffi::OsStr, args: &[OsString], action: bool) -> io::Error {
    let run = || -> io::Result<()> {
        let (account, environment) = load_current(action)?;
        let mut command = Command::new(program);
        command.args(args).envs(environment.effective.vars);
        if let Some(paths) = environment.effective.path {
            command.env("PATH", env::join_paths(paths).map_err(io::Error::other)?);
        }
        if action {
            if env::var_os("DOTM_INSTALL_MODE").as_deref() == Some("1".as_ref()) {
                crate::apply::installation::command_environment(&mut command);
            } else {
                command
                    .env_remove("DOTM_INSTALL_MODE")
                    .env_remove("DOTM_INSTALL_RUST_DIST_DIR");
            }
            command
                .env("HOME", &account.dir)
                .env("USER", &account.name)
                .env("LOGNAME", &account.name);
        }
        Err(command.exec())
    };
    run().expect_err("exec only returns on failure")
}

// Keep zero directories distinct from a genuine empty inherited segment until
// every layer has been applied. Both serialize as an empty string when alone.
fn apply_path_rule(rule: &PathRule, inherited: Vec<OsString>) -> Vec<OsString> {
    let mut paths = match rule {
        PathRule::Replace { replace } => replace.iter().map(OsString::from).collect(),
        PathRule::Modify { prepend, append } => prepend
            .iter()
            .map(OsString::from)
            .chain(inherited)
            .chain(append.iter().map(OsString::from))
            .collect::<Vec<_>>(),
    };
    let mut seen = BTreeSet::new();
    paths.retain(|part| part.is_empty() || seen.insert(part.clone()));
    paths
}

#[cfg(test)]
#[test]
fn override_path_serializes_non_utf8_bytes_as_escapes() {
    use std::os::unix::ffi::OsStringExt;

    let mut entry = EnvironmentOverride {
        name: "DOTM_TEST".into(),
        path: r"/etc/environment.d/配置\override.conf".into(),
        sources: Vec::new(),
    };
    let report = serde_json::to_value(&entry).unwrap();
    assert_eq!(report["path"], r"/etc/environment.d/配置\override.conf");

    let mut bytes = "/etc/environment.d/配置".as_bytes().to_vec();
    bytes.extend_from_slice(b"\\override\xff\xfe.conf");
    entry.path = OsString::from_vec(bytes).into();
    let report = serde_json::to_value(&entry).unwrap();
    assert_eq!(
        report["path"],
        r"/etc/environment.d/配置\\override\xff\xfe.conf"
    );
}
