use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use super::{Manager, UnitDeclarations};
use crate::target::environment::withdrawal::Artifact;
use crate::target::environment::{self, Layer, PathRule, ResolvedLayer};
use crate::target::resolve::{Candidate, ResolvedResource};
use crate::target::{
    DesiredKind, DesiredResource, Issue, Plan, Source, TargetUser, descriptor_path, open_parent,
    open_regular,
};

pub(super) const SYSTEM_ENVIRONMENT: &str = "/etc/environment.d/60-dotm-system.conf";
const USER_ENVIRONMENT: &str = "environment.d/70-dotm-user.conf";
pub(in crate::target) const DROP_IN: &str = "60-dotm-environment.conf";
pub(in crate::target) const UNIT_VALUES: &str = "60-dotm-environment.env";

pub(in crate::target) fn resources(
    layers: &[ResolvedLayer],
    units: &UnitDeclarations<'_>,
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    report: &mut Plan,
) {
    let system = layers.iter().find(|layer| layer.user.is_none());
    let mut environment_accounts = BTreeSet::new();
    for resolved in layers {
        let ResolvedLayer {
            user,
            layer,
            sources,
        } = resolved;
        let path = if let Some(user) = user {
            environment_accounts.insert(user.uid);
            let manager = Manager::user_for_mode(user.clone(), report.installing);
            if !usable_config_home(&manager, sources, report) {
                continue;
            }
            manager.config_home().join(USER_ENVIRONMENT)
        } else {
            PathBuf::from(SYSTEM_ENVIRONMENT)
        };
        let Some(content) = encode(layer, sources, &path, true, report) else {
            continue;
        };
        let system_path = Path::new(SYSTEM_ENVIRONMENT);
        let overrides = if user.is_some() {
            known_overrides(
                system.map(|layer| (system_path, &layer.sources)),
                Some((&path, sources)),
                path.parent(),
            )
        } else {
            known_overrides(Some((&path, sources)), None, None)
        };
        environment::record_systemd(report, &path, user.as_ref(), layer, sources, overrides);
        publish(
            desired,
            report,
            path,
            content,
            user.as_ref(),
            sources,
            Artifact::Assignments,
        );
    }

    for ((_, name), (manager, declarations)) in units {
        if let Some(system) = system
            && let Some(user) = &manager.user
            && environment_accounts.insert(user.uid)
        {
            let path = Path::new(SYSTEM_ENVIRONMENT);
            let directory = manager.config_home().join("environment.d");
            let overrides = known_overrides(Some((path, &system.sources)), None, Some(&directory));
            if !overrides.is_empty() {
                environment::record_systemd(
                    report,
                    path,
                    Some(user),
                    &Layer::default(),
                    &system.sources,
                    overrides,
                );
            }
        }
        let mut candidates = BTreeMap::<String, Vec<Candidate<'_, _>>>::new();
        for declaration in declarations {
            let Some(values) = declaration
                .attributes
                .get("environment")
                .and_then(|value| value.as_object())
            else {
                continue;
            };
            for (key, raw) in values {
                let (rank, value) =
                    environment::literal(key, raw).expect("validated service environment");
                candidates.entry(key.clone()).or_default().push(Candidate {
                    declaration,
                    rank,
                    value,
                    origin: None,
                });
            }
        }
        if candidates.is_empty() {
            continue;
        }
        let directory = manager.unit_values_dir(name);
        let drop_in = directory.join(DROP_IN);
        let Some((layer, sources)) = environment::resolve_layer(&drop_in, candidates, report)
        else {
            continue;
        };
        if !usable_config_home(manager, &sources, report) {
            continue;
        }
        let values = directory.join(UNIT_VALUES);
        let Some(content) = encode(&layer, &sources, &values, false, report) else {
            continue;
        };
        let Some(reference) = environment_file(&values) else {
            error(
                report,
                &drop_in,
                "EnvironmentFile cannot represent this path",
                all_sources(&sources),
            );
            continue;
        };
        let user = manager.user.as_ref();
        environment::record_systemd(report, &drop_in, user, &layer, &sources, Vec::new());
        publish(
            desired,
            report,
            values,
            content,
            user,
            &sources,
            Artifact::UnitValues,
        );
        publish(
            desired,
            report,
            drop_in,
            format!("[Service]\nEnvironmentFile={reference}\n"),
            user,
            &sources,
            Artifact::UnitDropIn,
        );
    }
}

fn usable_config_home(
    manager: &Manager,
    sources: &BTreeMap<String, Vec<Source>>,
    report: &mut Plan,
) -> bool {
    let Err(cause) = manager.validate_config_home() else {
        return true;
    };
    if cause.kind() == std::io::ErrorKind::PermissionDenied {
        let mut issue = Issue::at(manager.config_home(), "environment", cause.to_string());
        issue.sources = all_sources(sources);
        report.incomplete(issue, true);
    } else {
        error(
            report,
            manager.config_home(),
            cause.to_string(),
            all_sources(sources),
        );
    }
    false
}

fn publish(
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    report: &mut Plan,
    path: PathBuf,
    content: String,
    user: Option<&TargetUser>,
    sources: &BTreeMap<String, Vec<Source>>,
    artifact: Artifact,
) {
    let mut sources = all_sources(sources);
    if let Some(existing) = desired.get(&path) {
        match existing {
            Some(ResolvedResource::Complete(resource)) => {
                sources.extend(resource.sources["type"].iter().cloned())
            }
            Some(ResolvedResource::TypeOnly(resource)) => {
                sources.extend(resource.sources.iter().cloned())
            }
            None => (),
        }
        error(
            report,
            &path,
            "generated systemd environment file conflicts with a declaration",
            sources,
        );
        return;
    }
    let (uid, gid, mode) = user.map_or((0, 0, 0o644), |user| (user.uid, user.gid, 0o600));
    report.environment_files.insert(path.clone(), artifact);
    desired.insert(
        path.clone(),
        Some(ResolvedResource::Complete(DesiredResource {
            path,
            kind: DesiredKind::File {
                content: Some(content.into_bytes()),
            },
            mode: Some(mode),
            uid: Some(uid),
            gid: Some(gid),
            user: user.cloned(),
            validate: None,
            hidden_backup: false,
            sources: BTreeMap::from([("type", sources.clone()), ("content", sources)]),
        })),
    );
}

fn all_sources(sources: &BTreeMap<String, Vec<Source>>) -> Vec<Source> {
    sources.values().flatten().cloned().collect()
}

fn error(report: &mut Plan, path: &Path, message: impl Into<String>, sources: Vec<Source>) {
    let mut issue = Issue::at(path, "environment", message);
    issue.sources = sources;
    report.errors.push(issue);
}

fn encode(
    layer: &Layer,
    sources: &BTreeMap<String, Vec<Source>>,
    path: &Path,
    generator: bool,
    report: &mut Plan,
) -> Option<String> {
    let mut values = layer.vars.clone();
    if let Some(rule) = &layer.path {
        let mut seen = BTreeSet::new();
        let mut join = |paths: &[String]| {
            paths
                .iter()
                .filter(|path| seen.insert((*path).clone()))
                .cloned()
                .collect::<Vec<_>>()
                .join(":")
        };
        let value = match rule {
            PathRule::Replace { replace } => escape(&join(replace), generator),
            PathRule::Modify { prepend, append } if generator => {
                let before = escape(&join(prepend), true);
                let after = escape(&join(append), true);
                match (before.is_empty(), after.is_empty()) {
                    (false, false) => format!("{before}${{PATH:+:${{PATH}}}}:{after}"),
                    (false, true) => format!("{before}${{PATH:+:${{PATH}}}}"),
                    (true, false) => format!("${{PATH:+${{PATH}}:}}{after}"),
                    (true, true) => "${PATH}".to_owned(),
                }
            }
            PathRule::Modify { .. } => {
                error(
                    report,
                    path,
                    "service PATH requires a complete replacement",
                    sources["PATH"].clone(),
                );
                return None;
            }
        };
        values.insert("PATH".to_owned(), value);
    }

    let mut output = String::new();
    for (name, value) in values {
        if value.chars().any(|c| {
            c == '\u{feff}' || matches!(c as u32, 0xfdd0..=0xfdef) || (c as u32 & 0xffff) >= 0xfffe
        }) {
            error(
                report,
                path,
                format!("{name}: value cannot be represented by the systemd environment parser"),
                sources[&name].clone(),
            );
            return None;
        }
        let rendered = if generator && value.is_empty() {
            // The generator drops assignments with an empty parsed right-hand
            // side. A nonempty expression can expand to an empty value.
            "${PATH:+}".to_owned()
        } else if name == "PATH" {
            value
        } else {
            escape(&value, generator)
        };
        writeln!(output, "{name}=\"{rendered}\"").expect("writing into a String");
    }
    Some(output)
}

fn escape(value: &str, generator: bool) -> String {
    let mut output = String::new();
    for g in value.chars() {
        match g {
            '\\' | '"' => output.push('\\'),
            '$' if generator => output.push('$'),
            _ => (),
        }
        output.push(g);
    }
    output
}

fn environment_file(path: &Path) -> Option<String> {
    let path = path.to_str()?.strip_prefix('/')?;
    if path.contains(['\r', '\n']) {
        return None;
    }
    let mut literal = "/".to_owned();
    for c in path.chars() {
        match c {
            '%' => literal.push('%'),
            '\\' | '*' | '?' | '[' | ']' | '{' | '}' => literal.push('\\'),
            _ => (),
        }
        literal.push(c);
    }
    Some(literal)
}

type PublishedLayer<'a> = (&'a Path, &'a BTreeMap<String, Vec<Source>>);

fn known_overrides(
    system: Option<PublishedLayer<'_>>,
    user: Option<PublishedLayer<'_>>,
    user_directory: Option<&Path>,
) -> Vec<environment::EnvironmentOverride> {
    let layers = system.into_iter().chain(user);
    // A user declaration supersedes its system default. Keep each key's
    // actual publication path: an inherited key comes from 60-*, even when
    // the same account also publishes unrelated keys in 70-*.
    let origins: BTreeMap<_, _> = layers
        .clone()
        .flat_map(|(path, keys)| {
            keys.iter()
                .map(move |(key, sources)| (key.as_str(), (path, sources)))
        })
        .collect();
    let mut effective = BTreeMap::<OsString, PathBuf>::new();
    for directory in [
        Path::new("/usr/lib/environment.d"),
        Path::new("/usr/local/lib/environment.d"),
        Path::new("/run/environment.d"),
        Path::new("/etc/environment.d"),
    ]
    .into_iter()
    .chain(user_directory)
    {
        if let Ok(Some(dir)) = open_parent(&directory.join("probe.conf"))
            && let Ok(entries) = std::fs::read_dir(descriptor_path(&dir))
        {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                if Path::new(&file_name)
                    .extension()
                    .is_some_and(|ext| ext == "conf")
                {
                    effective.insert(file_name.clone(), directory.join(file_name));
                }
            }
        }
        for (path, _) in layers
            .clone()
            .filter(|(path, _)| path.parent() == Some(directory))
        {
            effective.insert(
                path.file_name().expect("published filename").to_owned(),
                path.to_owned(),
            );
        }
    }

    let mut overrides = BTreeMap::new();
    for (name, file) in &effective {
        if layers.clone().any(|(managed, _)| file == managed) {
            continue;
        }
        let mut keys = BTreeSet::new();
        // The user directory can also shadow the entire system file by
        // supplying the same basename, independently of its assignments.
        keys.extend(origins.iter().filter_map(|(&key, (managed, _))| {
            (managed.file_name() == Some(name)).then_some(key.to_owned())
        }));
        if let Ok(Some(parent)) = open_parent(file)
            && let Ok(opened) = open_regular(&descriptor_path(&parent).join(name))
        {
            for line in BufReader::new(opened).lines().map_while(Result::ok) {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let key = key.trim();
                if let Some((managed, _)) = origins.get(key)
                    && managed
                        .file_name()
                        .is_some_and(|managed| name.as_os_str() > managed)
                    && !matches!(value.trim(), "" | "''" | "\"\"")
                {
                    keys.insert(key.to_owned());
                }
            }
        }
        for key in keys {
            let (_, sources) = origins[key.as_str()];
            overrides.insert(
                key.clone(),
                environment::EnvironmentOverride {
                    name: key,
                    path: file.clone(),
                    sources: sources.clone(),
                },
            );
        }
    }
    overrides.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{Declaration, SourceLocation};
    use serde_json::json;

    #[test]
    fn publishes_unit_values_and_drop_in_in_the_user_managers_unit_directory() {
        let home = tempfile::tempdir().unwrap();
        let user = TargetUser {
            name: "dotm-test".to_owned(),
            home: home.path().to_owned(),
            uid: 1000,
            gid: 1000,
        };
        let manager = Manager::user_for_mode(user, true);
        let unit = "demo.service";
        let declaration = |line, values| Declaration {
            kind: "systemd_unit".to_owned(),
            arguments: vec![json!(unit)],
            attributes: BTreeMap::from([("environment".to_owned(), values)]),
            target_user: Some("dotm-test".to_owned()),
            source: SourceLocation {
                path: "hosts/lab.rb".to_owned(),
                line,
                builtin: false,
            },
            feature_calls: Vec::new(),
            module_origin: None,
            content: None,
        };
        let defaults = declaration(
            1,
            json!({"SHARED": {"$dotm": "default", "value": "fallback"}}),
        );
        let service = declaration(
            2,
            json!({"PATH": ["/bin", "/opt/custom"], "SHARED": "$HOME # 中文"}),
        );
        let units = BTreeMap::from([(
            (Some(1000), unit.to_owned()),
            (manager, vec![&defaults, &service]),
        )]);
        let mut desired = BTreeMap::new();
        let mut plan = Plan::default();
        resources(&[], &units, &mut desired, &mut plan);
        assert!(plan.errors.is_empty(), "{:?}", plan.errors);
        assert_eq!(desired.len(), 2);

        let unit_directory = home.path().join(".config/systemd/user/demo.service.d");
        let values = unit_directory.join(UNIT_VALUES);
        let file = |path: &Path| {
            let Some(ResolvedResource::Complete(resource)) = &desired[path] else {
                panic!("missing generated file {}", path.display());
            };
            let DesiredKind::File {
                content: Some(bytes),
            } = &resource.kind
            else {
                panic!("missing content for {}", path.display());
            };
            std::str::from_utf8(bytes).unwrap()
        };
        assert_eq!(
            file(&values),
            "PATH=\"/bin:/opt/custom\"\nSHARED=\"$HOME # 中文\"\n"
        );
        assert_eq!(
            file(&unit_directory.join(DROP_IN)),
            format!("[Service]\nEnvironmentFile={}\n", values.display())
        );
    }
}
