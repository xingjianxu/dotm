use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bundle::VerifiedBundle;
use crate::state::WithdrawalRecords;

use super::environment::{PathRule, ResolvedLayer};
use super::resolve::ResolvedResource;
use super::systemd::Manager;
use super::{DesiredKind, DesiredResource, Issue, Plan, ResourceKind, Source, resolve};

const SERVICES: [&str; 5] = ["login", "sshd", "lightdm", "sddm", "gdm-password"];
const DISPLAY_MANAGER: &str = "display-manager.service";
const DESKTOP_SERVICES: [(&str, &str); 3] = [
    ("gdm.service", "gdm-password"),
    ("lightdm.service", "lightdm"),
    ("sddm.service", "sddm"),
];
const LOCAL: &str = "/etc/pam.d";
const VENDOR: &str = "/usr/lib/pam.d";
pub(super) use crate::config::SYSTEM_PAM_ENVIRONMENT as DATA;
const SESSION: &str = "/etc/pam.d/dotm-env-session";
pub(crate) const STAGE_DESCRIPTION: &str = "PAM login environment is available to new sessions; login.defs and shell startup may override PATH";
const BEGIN: &str = "# BEGIN dotm login environment";
const END: &str = "# END dotm login environment";
const INCLUDE: &str = "session substack dotm-env-session";
const BLOCK: &str = "# BEGIN dotm login environment\nsession substack dotm-env-session\n# END dotm login environment\n";

#[derive(Debug)]
pub(crate) struct Edit {
    pub service: String,
    pub expected: Option<String>,
    vendor: Option<(PathBuf, String)>,
    references: BTreeSet<PathBuf>,
    desktop: bool,
    pub block: String,
    pub remove: bool,
}

pub(super) fn resources(
    bundle: &VerifiedBundle,
    layers: &[ResolvedLayer],
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    history: Option<&WithdrawalRecords>,
    report: &mut Plan,
) -> BTreeSet<PathBuf> {
    let mut reserved = BTreeSet::new();
    let mut services = BTreeMap::<&str, Vec<Source>>::new();
    let mut desktop_sources = Vec::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind == "login_scenarios" {
            let source = resolve::source(declaration, None);
            // Bundle verification fixes the handler and validates the shape.
            for scenario in &declaration.arguments {
                let service = match scenario.as_str() {
                    Some("console") => "login",
                    Some("ssh") => "sshd",
                    Some("desktop") => {
                        desktop_sources.push(source.clone());
                        continue;
                    }
                    _ => {
                        report.errors.push(issue(
                            Path::new(LOCAL),
                            "unsupported login scenario",
                            std::slice::from_ref(&source),
                        ));
                        continue;
                    }
                };
                services.entry(service).or_default().push(source.clone());
            }
            continue;
        }
        if declaration.kind != "login_env" {
            continue;
        }
        let source = resolve::source(declaration, None);
        if declaration.target_user.is_some() || declaration.arguments.is_empty() {
            report.errors.push(issue(
                Path::new(LOCAL),
                "login_env requires host scope and named services",
                &[source],
            ));
            continue;
        }
        for argument in &declaration.arguments {
            if let Some(service) = argument.as_str().filter(|name| SERVICES.contains(name)) {
                services.entry(service).or_default().push(source.clone());
            } else {
                let label = argument.as_str().unwrap_or_default();
                let path = if valid_service_name(label) {
                    Path::new(LOCAL).join(label)
                } else {
                    PathBuf::from(LOCAL)
                };
                report.errors.push(issue(
                    &path,
                    &format!("unsupported PAM service {label:?}"),
                    std::slice::from_ref(&source),
                ));
            }
        }
    }
    if let Some(history) = history {
        for path in history.pam_blocks.keys() {
            reserved.insert(path.clone());
            if desired.contains_key(path) {
                report.errors.push(issue(
                    path,
                    "a file declaration conflicts with a managed PAM service",
                    &[],
                ));
            }
        }
    }
    if !reserved.is_empty() {
        // Preserve live references until login environment withdrawal removes them.
        reserved.insert(PathBuf::from(SESSION));
        reserved.extend(
            history
                .into_iter()
                .flat_map(|history| history.previous.keys())
                .filter(|path| path.starts_with(DATA))
                .cloned(),
        );
    }
    let mut protected = reserved.clone();
    if !desired.is_empty()
        && let Some(history) = history
    {
        for path in history.pam_blocks.keys() {
            retained_references(path, &mut protected);
        }
    }
    let has_retained_blocks = history.is_some_and(|history| !history.pam_blocks.is_empty());
    if services.is_empty() && desktop_sources.is_empty() && !has_retained_blocks {
        return reserved;
    }
    let arch_check = if bundle.manifest.target_platform.is_some() {
        bundle.check_target_platform()
    } else if fs::read_to_string("/etc/os-release").is_ok_and(|data| {
        data.lines()
            .any(|line| matches!(line, "ID=arch" | "ID=\"arch\""))
    }) {
        Ok(())
    } else {
        Err(io::Error::other(
            "PAM automatic integration requires an Arch Linux target",
        ))
    };
    if let Err(error) = arch_check {
        let sources: Vec<_> = services
            .values()
            .flatten()
            .chain(&desktop_sources)
            .cloned()
            .collect();
        let problem = issue(Path::new("/etc/os-release"), &error.to_string(), &sources);
        if error.kind() == io::ErrorKind::PermissionDenied {
            report.incomplete(problem, true);
        } else {
            report.errors.push(problem);
        }
        return reserved;
    }
    let desktop = if desktop_sources.is_empty() {
        None
    } else {
        match desktop_service(report.installing) {
            Ok(service) => {
                services.entry(service).or_default().extend(desktop_sources);
                Some(service)
            }
            Err(error) => {
                let path = Path::new("/etc/systemd/system").join(DISPLAY_MANAGER);
                let problem = issue(&path, &error.to_string(), &desktop_sources);
                if error.kind() == io::ErrorKind::PermissionDenied {
                    report.incomplete(problem, true);
                } else {
                    report.errors.push(problem);
                }
                return reserved;
            }
        }
    };
    if let Some(history) = history {
        for (path, record) in &history.pam_blocks {
            let service = path.file_name().and_then(|name| name.to_str());
            if service.is_some_and(|service| services.contains_key(service)) {
                continue;
            }
            match prepare_removal(path, record) {
                Ok(Some((bytes, edit))) => {
                    add_generated(path, bytes, &[], desired, report);
                    report.pam_edits.insert(path.clone(), edit);
                }
                Ok(None) => {
                    report.pam_retired.insert(path.clone());
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    report.incomplete(issue(path, &error.to_string(), &[]), true);
                }
                Err(error) => report.errors.push(issue(path, &error.to_string(), &[])),
            }
        }
    }
    if services.is_empty() {
        check_planned_paths(&protected, desired, report);
        return reserved;
    }
    let sources: Vec<_> = services.values().flatten().cloned().collect();
    let ssh_config = Path::new("/etc/ssh/sshd_config");
    let ssh_config_deferred = report
        .deferred_resources
        .iter()
        .any(|resource| resource.path == ssh_config);
    for (service, sources) in services {
        match prepare_service(
            service,
            history,
            desired.get(ssh_config),
            ssh_config_deferred,
        ) {
            Ok((path, bytes, mut edit)) => {
                edit.desktop = desktop == Some(service);
                add_generated(&path, bytes, &sources, desired, report);
                protected.insert(path.clone());
                protected.extend(edit.references.iter().cloned());
                report.pam_edits.insert(path, edit);
            }
            Err((path, error)) if error.kind() == io::ErrorKind::PermissionDenied => {
                report.incomplete(issue(&path, &error.to_string(), &sources), true);
            }
            Err((path, error)) => report
                .errors
                .push(issue(&path, &error.to_string(), &sources)),
        }
    }
    let mut session = String::from("# dotm managed PAM login environment\n");
    // A PAM substack with no environment values still needs a harmless session rule.
    session.push_str("session optional pam_env.so conffile=/dev/null readenv=0 user_readenv=0\n");
    let system_path = layers
        .iter()
        .find(|layer| layer.user.is_none())
        .and_then(|layer| layer.layer.path.as_ref());
    for layer in layers {
        protected.extend(add_layer(layer, system_path, &mut session, desired, report));
    }
    add_generated(
        Path::new(SESSION),
        session.into_bytes(),
        &sources,
        desired,
        report,
    );
    protected.insert(PathBuf::from(SESSION));
    check_planned_paths(&protected, desired, report);
    reserved
}

fn desktop_service(installing: bool) -> io::Result<&'static str> {
    let manager = Manager::system_for_mode(installing);
    let mut candidates = BTreeSet::new();
    if let Some((unit, _)) = display_manager_unit(&manager, DISPLAY_MANAGER)? {
        let service = desktop_pam_service(&unit).ok_or_else(|| {
            io::Error::other(format!("unsupported desktop login manager {unit:?}"))
        })?;
        candidates.insert(service);
    }
    for (unit, _) in DESKTOP_SERVICES {
        if let Some((id, true)) = display_manager_unit(&manager, unit)? {
            let service = desktop_pam_service(&id).ok_or_else(|| {
                io::Error::other(format!("unsupported desktop login manager {id:?}"))
            })?;
            candidates.insert(service);
        }
    }
    match candidates.len() {
        0 => Err(io::Error::other(
            "no supported desktop login manager is active or selected",
        )),
        1 => Ok(*candidates.first().unwrap()),
        _ => Err(io::Error::other(format!(
            "ambiguous desktop login managers: {candidates:?}"
        ))),
    }
}

fn desktop_pam_service(unit: &str) -> Option<&'static str> {
    DESKTOP_SERVICES
        .iter()
        .find_map(|(id, service)| (*id == unit).then_some(*service))
}

fn display_manager_unit(manager: &Manager, name: &str) -> io::Result<Option<(String, bool)>> {
    let output = manager
        .command(false)?
        .args([
            "show",
            "--property=Id,LoadState,ActiveState,NeedDaemonReload",
            "--",
            name,
        ])
        .output()?;
    let properties: BTreeMap<_, _> = std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    // systemctl reports an absent unit using LoadState even when it exits with
    // a nonzero status. A connection failure does not supply these properties.
    let state = properties.get("ActiveState").copied();
    let load = properties.get("LoadState").copied();
    if load == Some("not-found") && state == Some("inactive") {
        return Ok(None);
    }
    if !output.status.success() || properties.get("NeedDaemonReload") != Some(&"no") {
        return Err(io::Error::other(format!(
            "cannot confirm desktop login manager unit {name:?}"
        )));
    }
    // Masked candidates with no live service are unavailable. A masked
    // display-manager.service alias is a deliberate configuration, so fail.
    if name != DISPLAY_MANAGER && load == Some("masked") && state == Some("inactive") {
        return Ok(None);
    }
    if load == Some("loaded")
        && let Some(id) = properties.get("Id").filter(|id| !id.is_empty())
    {
        match state {
            Some("active" | "reloading" | "refreshing") => return Ok(Some(((*id).into(), true))),
            Some("inactive" | "failed") => return Ok(Some(((*id).into(), false))),
            _ => (),
        }
    }
    Err(io::Error::other(format!(
        "desktop login manager unit {name:?} is unavailable or changing state"
    )))
}

fn add_layer(
    layer: &ResolvedLayer,
    system_path: Option<&PathRule>,
    session: &mut String,
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    report: &mut Plan,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let stem = layer.user.as_ref().map_or_else(
        || "system".to_owned(),
        |account| format!("users/{}", account.uid),
    );
    let mut plain = String::new();
    let mut sources = Vec::new();
    let env_path = Path::new(DATA).join(format!("{stem}.env"));
    for (name, value) in &layer.layer.vars {
        sources.extend_from_slice(&layer.sources[name]);
        if !write_literal(&mut plain, name, value) {
            report.errors.push(issue(
                &env_path,
                &format!("{name} cannot be represented losslessly by pam_env"),
                &layer.sources[name],
            ));
        }
    }
    let mut dynamic = String::new();
    if let Some(rule) = &layer.layer.path {
        sources.extend_from_slice(&layer.sources["PATH"]);
        let flat = match (layer.user.is_some(), system_path, rule) {
            (true, Some(PathRule::Replace { replace }), PathRule::Modify { prepend, append }) => {
                let mut seen = BTreeSet::new();
                Some(
                    prepend
                        .iter()
                        .chain(replace)
                        .chain(append)
                        .filter(|value| seen.insert(*value))
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(":"),
                )
            }
            (_, _, PathRule::Replace { replace }) => Some(replace.join(":")),
            _ => None,
        };
        let encoded = if let Some(flat) = flat {
            write_literal(&mut plain, "PATH", &flat)
        } else if let PathRule::Modify { prepend, append } = rule {
            write_dynamic(&mut dynamic, prepend, append)
        } else {
            unreachable!()
        };
        if !encoded {
            report.errors.push(issue(
                &env_path,
                "PATH cannot be represented losslessly by pam_env",
                &layer.sources["PATH"],
            ));
        }
    }
    let mut rules = Vec::new();
    if !plain.is_empty() {
        rules.push(format!(
            "session optional pam_env.so conffile=/dev/null readenv=1 user_readenv=0 envfile={}\n",
            env_path.display()
        ));
        add_generated(&env_path, plain.into_bytes(), &sources, desired, report);
        paths.push(env_path);
    }
    if !dynamic.is_empty() {
        let path = Path::new(DATA).join(format!("{stem}.conf"));
        rules.push(format!(
            "session optional pam_env.so conffile={} readenv=0 user_readenv=0\n",
            path.display()
        ));
        add_generated(&path, dynamic.into_bytes(), &sources, desired, report);
        paths.push(path);
    }
    if let Some(account) = &layer.user
        && !rules.is_empty()
    {
        writeln!(
            session,
            "session [success=ignore default={}] pam_succeed_if.so quiet uid = {}",
            rules.len(),
            account.uid
        )
        .unwrap();
    }
    for rule in rules {
        session.push_str(&rule);
    }
    paths
}

fn write_literal(out: &mut String, name: &str, value: &str) -> bool {
    // Linux-PAM strips inline comments even inside quotes. Quoting the entire
    // value otherwise preserves whitespace and literal quotes, backslashes and dollars.
    if value.contains('#') {
        return false;
    }
    writeln!(out, "{name}=\"{value}\"").unwrap();
    true
}

fn write_dynamic(out: &mut String, prepend: &[String], append: &[String]) -> bool {
    if prepend
        .iter()
        .chain(append)
        .any(|part| part.contains(['#', '"', '\\', '$', '@']))
    {
        return false;
    }
    if prepend.is_empty() && append.is_empty() {
        return true;
    }
    // The PAM handle can lack PATH on entry, including with stock Arch sshd.
    // Avoid generating an empty search element in that case.
    out.push_str("PATH DEFAULT=\"/usr/local/sbin:/usr/local/bin:/usr/bin\" OVERRIDE=\"${PATH}\"\n");
    writeln!(
        out,
        "PATH OVERRIDE=\"{}\"",
        prepend
            .iter()
            .map(String::as_str)
            .chain(["${PATH}"])
            .chain(append.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(":")
    )
    .unwrap();
    true
}

fn add_generated(
    path: &Path,
    bytes: Vec<u8>,
    sources: &[Source],
    desired: &mut BTreeMap<PathBuf, Option<ResolvedResource>>,
    report: &mut Plan,
) {
    if let Some(existing) = desired.get(path) {
        let mut conflict = issue(
            path,
            "generated PAM resource conflicts with a file declaration",
            sources,
        );
        if let Some(ResolvedResource::Complete(resource)) = existing {
            conflict
                .sources
                .extend(resource.sources.values().flatten().cloned());
        }
        report.errors.push(conflict);
        return;
    }
    let exists = match read_trusted(path) {
        Ok(contents) => contents.is_some(),
        Err(error) => {
            let issue = issue(path, &error.to_string(), sources);
            if error.kind() == io::ErrorKind::PermissionDenied {
                report.incomplete(issue, true);
            } else {
                report.errors.push(issue);
            }
            return;
        }
    };
    use crate::target::environment::withdrawal::Artifact;
    let shared = exists && path.parent() == Some(Path::new(LOCAL)) && path != Path::new(SESSION);
    if path == Path::new(SESSION) {
        report
            .environment_files
            .insert(path.to_owned(), Artifact::PamSession);
    } else if path.starts_with(DATA) {
        report
            .environment_files
            .insert(path.to_owned(), Artifact::PamValues);
    }
    desired.insert(
        path.to_owned(),
        Some(ResolvedResource::Complete(DesiredResource {
            path: path.to_owned(),
            kind: DesiredKind::File {
                content: Some(bytes),
            },
            mode: (!shared).then_some(0o644),
            uid: Some(0),
            gid: Some(0),
            user: None,
            validate: None,
            hidden_backup: false,
            sources: BTreeMap::from([("type", sources.to_vec()), ("content", sources.to_vec())]),
        })),
    );
}

fn retained_references(path: &Path, protected: &mut BTreeSet<PathBuf>) {
    let Ok(Some(bytes)) = read_trusted(path) else {
        return;
    };
    let Ok(mut text) = String::from_utf8(bytes) else {
        return;
    };
    if let Ok(Some((start, end))) = marker_range(&text) {
        text.replace_range(start..end, "");
    }
    // Retain dependencies of existing session stacks even when the current
    // bundle no longer mentions login_env. A later withdrawal removes them.
    let Some(service) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let _ = locate(
        &text,
        false,
        &mut BTreeSet::from([service.to_owned()]),
        protected,
    );
}

fn check_planned_paths(
    protected: &BTreeSet<PathBuf>,
    desired: &BTreeMap<PathBuf, Option<ResolvedResource>>,
    report: &mut Plan,
) {
    let mut required = BTreeMap::new();
    for file in protected {
        required.insert(file.as_path(), ResourceKind::File);
        for parent in file.ancestors().skip(1) {
            required.entry(parent).or_insert(ResourceKind::Directory);
        }
    }
    for (path, kind) in required {
        let Some(resource) = desired.get(path) else {
            continue;
        };
        let (result, sources) = match resource {
            Some(ResolvedResource::Complete(resource)) => (
                trusted_final_attributes(resource, kind),
                resource.sources.values().flatten().cloned().collect(),
            ),
            Some(ResolvedResource::TypeOnly(shape)) => (Ok(false), shape.sources.clone()),
            None => continue, // An unresolved declaration already has a diagnostic.
        };
        match result {
            Ok(true) => (),
            Ok(false) => {
                let detail = if kind == ResourceKind::Directory {
                    "PAM path requires a root-owned directory without group or other write access"
                } else {
                    "PAM path requires a root-owned regular file without group or other write access"
                };
                report.errors.push(issue(path, detail, &sources));
            }
            Err(error) => report.incomplete(
                issue(path, &error.to_string(), &sources),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
}

fn trusted_final_attributes(
    resource: &DesiredResource,
    expected: ResourceKind,
) -> io::Result<bool> {
    if resource.kind.kind() != expected {
        return Ok(false);
    }
    // Omitted properties preserve an existing entry of the same type. A new
    // managed directory uses the usual root/0755 defaults in the PAM apply.
    let current = super::observe_path(&resource.path, false)?
        .metadata
        .filter(|metadata| ResourceKind::from_metadata(metadata) == expected);
    let uid = resource
        .uid
        .or_else(|| current.as_ref().map(MetadataExt::uid))
        .unwrap_or(0);
    let mode = resource
        .mode
        .or_else(|| current.as_ref().map(MetadataExt::mode))
        .unwrap_or(0o755);
    let gid = resource
        .gid
        .or_else(|| current.as_ref().map(MetadataExt::gid));
    Ok(uid == 0 && mode & 0o022 == 0 && (expected == ResourceKind::Directory || gid == Some(0)))
}

fn issue(path: &Path, message: &str, sources: &[Source]) -> Issue {
    let mut issue = Issue::at(
        path,
        "pam",
        format!("{message}; manual integration: {INCLUDE}"),
    );
    issue.sources = sources.to_vec();
    issue
}

fn valid_service_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn prepare_service(
    service: &str,
    history: Option<&WithdrawalRecords>,
    ssh_config: Option<&Option<ResolvedResource>>,
    ssh_config_deferred: bool,
) -> Result<(PathBuf, Vec<u8>, Edit), (PathBuf, io::Error)> {
    let path = Path::new(LOCAL).join(service);
    let (source, before) = read_stack(service)?;
    let before =
        std::str::from_utf8(&before).map_err(|error| (source.clone(), io::Error::other(error)))?;
    let digest = crate::bundle::sha256(BLOCK.as_bytes());
    let source_digest = crate::bundle::sha256(before.as_bytes());
    let expected = (source == path).then(|| source_digest.clone());
    let vendor = (source != path).then(|| (source.clone(), source_digest));
    let record = history.and_then(|entries| entries.pam_blocks.get(&path));
    let block = marker_range(before).map_err(|error| (source.clone(), error))?;
    if block.is_some_and(|(start, end)| {
        source != path
            || record.is_none_or(|entry| {
                entry.digest != crate::bundle::sha256(&before.as_bytes()[start..end])
            })
    }) || block.is_none() && record.is_some_and(|entry| entry.installed)
    {
        return Err((
            source,
            io::Error::other("PAM managed marker is modified, missing or unowned"),
        ));
    }
    if service == "sshd" {
        planned_ssh_config(ssh_config, ssh_config_deferred)
            .and_then(|config| check_ssh_with(Path::new("/usr/bin/sshd"), config))
            .map_err(|error| (source.clone(), error))?;
    }
    let mut text = before.to_owned();
    if let Some((start, end)) = block {
        text.replace_range(start..end, "");
    }
    let mut references = BTreeSet::from([source.clone()]);
    let anchors = locate(
        &text,
        true,
        &mut BTreeSet::from([service.to_owned()]),
        &mut references,
    )
    .map_err(|error| (source.clone(), error))?;
    references.extend(retained_environment_references(&text));
    let offset = anchors.systemd.or(anchors.environment).ok_or_else(|| {
        (
            source,
            io::Error::other("PAM session anchor could not be confirmed"),
        )
    })?;
    if offset != 0 && text.as_bytes().get(offset - 1) != Some(&b'\n') {
        text.insert(offset, '\n');
        text.insert_str(offset + 1, BLOCK);
    } else {
        text.insert_str(offset, BLOCK);
    }
    Ok((
        path,
        text.into_bytes(),
        Edit {
            service: service.to_owned(),
            expected,
            vendor,
            references,
            desktop: false,
            block: digest,
            remove: false,
        },
    ))
}

fn prepare_removal(
    path: &Path,
    record: &crate::state::PamBlock,
) -> io::Result<Option<(Vec<u8>, Edit)>> {
    let service = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| SERVICES.contains(name) && path.parent() == Some(Path::new(LOCAL)))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid managed PAM service path",
            )
        })?;
    let error = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "PAM managed marker is modified, missing or unowned",
        )
    };
    let Some(bytes) = read_trusted(path)? else {
        return if record.installed {
            Err(error())
        } else {
            Ok(None)
        };
    };
    let mut text = String::from_utf8(bytes).map_err(io::Error::other)?;
    let expected = crate::bundle::sha256(text.as_bytes());
    match marker_range(&text)? {
        Some((start, end))
            if record.digest == crate::bundle::sha256(&text.as_bytes()[start..end]) =>
        {
            text.replace_range(start..end, "");
        }
        None if !record.installed => (),
        _ => return Err(error()),
    }
    let references = retained_environment_references(&text);
    Ok(Some((
        text.into_bytes(),
        Edit {
            service: service.to_owned(),
            expected: Some(expected),
            vendor: None,
            references,
            desktop: false,
            block: record.digest.clone(),
            remove: true,
        },
    )))
}

// A manually maintained stack may use controls outside the supported insertion
// templates. Look for its references without requiring those templates.
fn retained_environment_references(text: &str) -> BTreeSet<PathBuf> {
    let mut references = BTreeSet::new();
    for line in text.lines() {
        let mut tokens = line
            .split('#')
            .next()
            .unwrap_or_default()
            .split_ascii_whitespace();
        if !tokens
            .next()
            .is_some_and(|kind| kind.trim_start_matches('-') == "session")
        {
            continue;
        }
        let control = tokens.next();
        if matches!(control, Some("include" | "substack")) {
            if tokens.next() == Some("dotm-env-session") {
                references.insert(PathBuf::from(SESSION));
            }
        } else {
            references.extend(
                tokens
                    .filter_map(|token| {
                        token
                            .strip_prefix("envfile=")
                            .or_else(|| token.strip_prefix("conffile="))
                    })
                    .map(Path::new)
                    .filter(|path| path.starts_with(DATA))
                    .map(Path::to_owned),
            );
        }
    }
    references
}

pub(super) fn check_retirement_references(
    desired: &BTreeMap<PathBuf, Option<ResolvedResource>>,
    history: Option<&WithdrawalRecords>,
    report: &mut Plan,
) {
    // Pending accounts postpone publication planning. Check PAM consumers
    // against known generated paths before apply can create those accounts.
    let deferred_retirements = history
        .filter(|_| !report.deferred_resources.is_empty())
        .into_iter()
        .flat_map(|history| history.environment_files.keys())
        .filter(|path| !desired.contains_key(*path));
    let retiring: BTreeSet<_> = report
        .neutral_environment_files
        .keys()
        .chain(report.inert_environment_files.iter())
        .chain(deferred_retirements)
        .filter(|path| *path == Path::new(SESSION) || path.starts_with(DATA))
        .cloned()
        .collect();
    if retiring.is_empty() {
        return;
    }
    let deferred: BTreeSet<_> = report
        .deferred_resources
        .iter()
        .map(|resource| resource.path.clone())
        .collect();
    let mut services = BTreeMap::new();
    for root in [VENDOR, LOCAL] {
        match fs::read_dir(root) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => {
                            let name = entry.file_name();
                            if name.to_str().is_some_and(valid_service_name) {
                                services.insert(name, entry.path());
                            }
                        }
                        Err(error) => report.incomplete(
                            issue(Path::new(root), &error.to_string(), &[]),
                            error.kind() == io::ErrorKind::PermissionDenied,
                        ),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => report.incomplete(
                issue(Path::new(root), &error.to_string(), &[]),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
        for path in desired.keys().chain(&deferred) {
            if path.parent() == Some(Path::new(root))
                && let Some(name) = path
                    .file_name()
                    .filter(|name| name.to_str().is_some_and(valid_service_name))
            {
                services.insert(name.to_owned(), path.clone());
            }
        }
    }
    for path in services.into_values() {
        if path == Path::new(SESSION) {
            // The planned session fragment itself drops its old references before
            // retirement. It is not an independent consumer of the old data.
            continue;
        }
        let read = || -> io::Result<Option<String>> {
            let unknown =
                || io::Error::other("cannot verify final PAM stack during environment withdrawal");
            let content = match (desired.get(&path), deferred.contains(&path)) {
                (None, false) => read_trusted(&path)?,
                (Some(Some(ResolvedResource::Complete(resource))), false) => {
                    let bytes = match &resource.kind {
                        DesiredKind::File { content: None } => {
                            read_trusted(&path)?.ok_or_else(unknown)?
                        }
                        kind => kind.file_contents().ok_or_else(unknown)?.to_vec(),
                    };
                    Some(bytes)
                }
                _ => return Err(unknown()),
            };
            content
                .map(|bytes| String::from_utf8(bytes).map_err(io::Error::other))
                .transpose()
        };
        match read() {
            Ok(Some(text)) => {
                let references = retained_environment_references(&text);
                for target in references.intersection(&retiring) {
                    report.errors.push(issue(
                        &path,
                        &format!(
                            "a PAM rule outside the managed marker still references {}",
                            target.display()
                        ),
                        &[],
                    ));
                }
            }
            Ok(None) => (),
            Err(error) => report.incomplete(
                issue(&path, &error.to_string(), &[]),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
}

fn read_stack(service: &str) -> Result<(PathBuf, Vec<u8>), (PathBuf, io::Error)> {
    for root in [LOCAL, VENDOR] {
        let path = Path::new(root).join(service);
        if let Some(bytes) = read_trusted(&path).map_err(|error| (path.clone(), error))? {
            return Ok((path, bytes));
        }
    }
    Err((
        Path::new(LOCAL).join(service),
        io::Error::other(format!("no PAM stack found in {LOCAL} or {VENDOR}")),
    ))
}

fn read_trusted(path: &Path) -> io::Result<Option<Vec<u8>>> {
    for ancestor in path.parent().into_iter().flat_map(Path::ancestors) {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata)
                if metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0 => {}
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{} is not a trusted root-owned directory",
                    ancestor.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    let Some(parent) = super::open_parent(path)? else {
        return Ok(None);
    };
    let mut file =
        match super::open_regular(&super::descriptor_path(&parent).join(path.file_name().unwrap()))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
    let metadata = file.metadata()?;
    if metadata.uid() != 0 || metadata.gid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::other(
            "PAM file must be root-owned and protected against non-root writes",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

fn planned_ssh_config(
    resource: Option<&Option<ResolvedResource>>,
    deferred: bool,
) -> io::Result<Option<&[u8]>> {
    let unverified = || io::Error::other("cannot verify planned sshd configuration for UsePAM");
    if deferred {
        return Err(unverified());
    }
    match resource {
        None => Ok(None),
        Some(Some(ResolvedResource::Complete(resource))) => match &resource.kind {
            DesiredKind::File { content: None } => Ok(None),
            kind => kind.file_contents().map(Some).ok_or_else(unverified),
        },
        _ => Err(unverified()),
    }
}

fn check_ssh_with(sshd_bin: &Path, planned_config: Option<&[u8]>) -> io::Result<()> {
    let mut command = Command::new(sshd_bin);
    command.arg("-T").env("LC_ALL", "C");
    let mut temp;
    if let Some(bytes) = planned_config {
        temp = tempfile::NamedTempFile::new()?;
        temp.write_all(bytes)?;
        temp.flush()?;
        command.arg("-f").arg(temp.path());
    }
    let output = command.output()?;
    if !output.status.success() {
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        if !nix::unistd::geteuid().is_root() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read effective sshd UsePAM with target privileges",
            ));
        }
        return Err(io::Error::other(format!(
            "could not read effective sshd configuration: {}",
            diagnostic.trim()
        )));
    }
    if !String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("UsePAM yes"))
    {
        return Err(io::Error::other("effective sshd UsePAM is not enabled"));
    }
    Ok(())
}

fn marker_range(text: &str) -> io::Result<Option<(usize, usize)>> {
    let mut offset = 0;
    let mut begin = None;
    let mut end = None;
    for line in text.split_inclusive('\n') {
        let line_end = offset + line.len();
        let trim = line.trim();
        if trim.contains(BEGIN) {
            if trim != BEGIN || begin.replace(offset).is_some() || end.is_some() {
                return Err(io::Error::other(
                    "duplicate or malformed PAM managed markers",
                ));
            }
        } else if trim.contains(END)
            && (trim != END || begin.is_none() || end.replace(line_end).is_some())
        {
            return Err(io::Error::other(
                "duplicate or malformed PAM managed markers",
            ));
        }
        offset = line_end;
    }
    match (begin, end) {
        (Some(begin), Some(end)) => Ok(Some((begin, end))),
        (None, None) => Ok(None),
        _ => Err(io::Error::other("missing closing PAM managed marker")),
    }
}

#[derive(Default)]
struct Anchors {
    systemd: Option<usize>,
    environment: Option<usize>,
}

fn locate(
    text: &str,
    top: bool,
    visited: &mut BTreeSet<String>,
    references: &mut BTreeSet<PathBuf>,
) -> io::Result<Anchors> {
    let mut anchors = Anchors::default();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let mut tokens = line.split_ascii_whitespace();
        let kind = tokens.next().unwrap().trim_start_matches('-');
        if !top && kind != "session" {
            continue;
        }
        if line.ends_with('\\') {
            return Err(io::Error::other(
                "continued PAM rules require manual integration",
            ));
        }
        let control = tokens.next().unwrap_or_default();
        let module = tokens.next().unwrap_or_default();
        if !matches!(kind, "auth" | "account" | "password" | "session")
            || !matches!(
                control,
                "optional" | "required" | "requisite" | "include" | "substack"
            )
            || module.is_empty()
        {
            return Err(io::Error::other(
                "complex or malformed PAM controls require manual integration",
            ));
        }
        if kind != "session" {
            continue;
        }
        match control {
            "include" | "substack" => {
                if !valid_service_name(module)
                    || module == "dotm-env-session"
                    || !visited.insert(module.to_owned())
                    || visited.len() > 8
                {
                    return Err(io::Error::other(
                        "unrecognized or recursive PAM session inclusion",
                    ));
                }
                let (path, bytes) = read_stack(module).map_err(|(path, error)| {
                    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
                })?;
                references.insert(path.clone());
                references.insert(Path::new(LOCAL).join(module));
                let nested = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
                let nested = locate(nested, false, visited, references).map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
                })?;
                visited.remove(module);
                if nested.systemd.is_some() {
                    anchors.systemd.get_or_insert(start);
                }
                if nested.environment.is_some() {
                    anchors.environment = Some(offset);
                }
            }
            _ => match Path::new(module).file_name().and_then(|name| name.to_str()) {
                Some("pam_systemd.so") => {
                    anchors.systemd.get_or_insert(start);
                }
                Some("pam_env.so") => anchors.environment = Some(offset),
                _ => (),
            },
        }
    }
    Ok(anchors)
}

pub(crate) fn publication_order(path: &Path, edits: &BTreeMap<PathBuf, Edit>) -> u8 {
    if let Some(edit) = edits.get(path) {
        if edit.remove { 0 } else { 5 }
    } else if path == Path::new(SESSION) {
        2
    } else if path.starts_with(DATA) {
        1
    } else {
        0
    }
}

impl Edit {
    pub(crate) fn check_vendor(&self) -> io::Result<()> {
        if self.desktop && desktop_service(false)? != self.service {
            return Err(io::Error::other(
                "desktop login manager changed since preflight",
            ));
        }
        if let Some((path, expected)) = &self.vendor {
            let actual = read_trusted(path)?.map(|bytes| crate::bundle::sha256(&bytes));
            if actual.as_ref() != Some(expected) {
                return Err(io::Error::other(format!(
                    "{}: vendor PAM stack changed since preflight",
                    path.display()
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn checks_effective_sshd_configuration_with_or_without_a_planned_file() {
        let base = tempfile::tempdir().unwrap();
        let stub = base.path().join("sshd");
        fs::write(
            &stub,
            r#"#!/bin/sh
set -eu
[ "$LC_ALL" = C ]
[ "$1" = -T ]
shift
if [ "$#" -eq 0 ]; then
    printf 'usepam yes\n'
else
    [ "$#" -eq 2 ]
    [ "$1" = -f ]
    printf '%s\n' "$2" > "$0.config-path"
    if printf 'Port 2222\nUsePAM yes\n' | cmp -s - "$2"; then
        printf 'usepam yes\n'
    elif printf 'UsePAM no\n' | cmp -s - "$2"; then
        printf 'usepam no\n'
    else
        printf 'cannot parse configuration\n' >&2
        exit 1
    fi
fi
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
        check_ssh_with(&stub, None).unwrap();
        let config_path = stub.with_extension("config-path");
        assert!(!config_path.exists());
        check_ssh_with(&stub, Some(b"Port 2222\nUsePAM yes\n")).unwrap();
        let used_path = fs::read_to_string(config_path).unwrap();
        assert!(!Path::new(used_path.trim_end()).exists());

        let disabled = check_ssh_with(&stub, Some(b"UsePAM no\n")).unwrap_err();
        assert_eq!(disabled.to_string(), "effective sshd UsePAM is not enabled");
        let failed = check_ssh_with(&stub, Some(b"invalid\n")).unwrap_err();
        if nix::unistd::geteuid().is_root() {
            assert!(failed.to_string().contains("cannot parse configuration"));
        } else {
            assert_eq!(failed.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn uses_live_sshd_only_for_missing_or_metadata_only_configurations() {
        let complete = |kind| {
            Some(ResolvedResource::Complete(DesiredResource {
                path: PathBuf::from("/etc/ssh/sshd_config"),
                kind,
                user: None,
                uid: Some(0),
                mode: Some(0o600),
                gid: Some(0),
                validate: None,
                hidden_backup: false,
                sources: BTreeMap::new(),
            }))
        };
        let metadata = complete(DesiredKind::File { content: None });
        let bytes = b"UsePAM yes\n";
        let planned = complete(DesiredKind::File {
            content: Some(bytes.to_vec()),
        });
        assert_eq!(planned_ssh_config(None, false).unwrap(), None);
        assert_eq!(planned_ssh_config(Some(&metadata), false).unwrap(), None);
        assert_eq!(
            planned_ssh_config(Some(&planned), false).unwrap(),
            Some(bytes.as_slice())
        );
        assert!(planned_ssh_config(Some(&planned), true).is_err());
        assert!(planned_ssh_config(None, true).is_err());
        let unresolved = Some(ResolvedResource::TypeOnly(resolve::TypePossibilities {
            kind: Some(ResourceKind::File),
            directory_possible: false,
            sources: Vec::new(),
        }));
        for resource in [
            None,
            unresolved,
            complete(DesiredKind::Directory),
            complete(DesiredKind::Symlink {
                to: "/tmp/other".into(),
            }),
        ] {
            assert!(planned_ssh_config(Some(&resource), false).is_err());
        }
    }

    #[test]
    fn rejects_untrusted_final_ancestors_and_keeps_narrow_root_permissions() {
        let base = tempfile::tempdir().unwrap();
        let ancestor = base.path().join("pam");
        let protected = BTreeSet::from([ancestor.join("users/1000.env")]);
        for (kind, uid, mode, rejected) in [
            (DesiredKind::Directory, Some(1000), Some(0o755), true),
            (DesiredKind::Directory, Some(0), Some(0o775), true),
            (
                DesiredKind::File { content: None },
                Some(0),
                Some(0o600),
                true,
            ),
            (DesiredKind::Directory, Some(0), Some(0o700), false),
        ] {
            let desired = BTreeMap::from([(
                ancestor.clone(),
                Some(ResolvedResource::Complete(DesiredResource {
                    path: ancestor.clone(),
                    kind,
                    user: None,
                    uid,
                    mode,
                    gid: None,
                    validate: None,
                    hidden_backup: false,
                    sources: BTreeMap::new(),
                })),
            )]);
            let mut plan = Plan::default();
            check_planned_paths(&protected, &desired, &mut plan);
            assert_eq!(!plan.errors.is_empty(), rejected);
            if rejected {
                assert_eq!(plan.errors[0].path.as_ref(), Some(&ancestor));
            }
        }
    }

    #[test]
    fn detects_a_manual_reference_after_a_complex_control() {
        let text = "session [success=1 default=ignore] pam_succeed_if.so quiet uid = 1000\nsession substack dotm-env-session\n";
        assert!(retained_environment_references(text).contains(Path::new(SESSION)));
    }

    #[test]
    fn retains_session_boundaries_and_refuses_complex_controls() {
        let direct = "# session note\nauth required pam_unix.so\nsession required pam_env.so\n-session optional pam_systemd.so\n";
        let anchors = locate(direct, true, &mut BTreeSet::new(), &mut BTreeSet::new()).unwrap();
        assert_eq!(anchors.systemd, direct.find("-session"));
        assert_eq!(anchors.environment, anchors.systemd);
        let complex =
            "session [success=1 default=ignore] pam_permit.so\nsession required pam_env.so\n";
        assert!(locate(complex, true, &mut BTreeSet::new(), &mut BTreeSet::new()).is_err());
        let managed = format!("{BLOCK}{direct}");
        assert_eq!(marker_range(&managed).unwrap(), Some((0, BLOCK.len())));
        assert!(marker_range(&format!("{managed}{BLOCK}")).is_err());
    }
}
