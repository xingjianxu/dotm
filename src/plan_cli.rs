use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;

use dotm::bundle::{self, BundleSelector, Cache, LocatedBundle};
use dotm::config::{self, ConfigPaths};
use dotm::state::StatePaths;
use dotm::target::{self, Change, Difference, Issue, Plan, ResourceKind, ResourcePlan, Source};

pub const USAGE: &str = "dotm plan [--json] [--bundle <sha256-or-path>]";

#[derive(Default)]
struct Outcome {
    host: Option<String>,
    entry: Option<String>,
    will_bind: bool,
    bundle_sha256: Option<String>,
    workspace_fingerprint: Option<String>,
    plan: Plan,
    exit_code: u8,
}

impl Outcome {
    fn failure(&mut self, code: u8, error: impl std::fmt::Display) {
        self.exit_code = self.exit_code.max(code);
        let issue = Issue::message(error.to_string());
        if code == 3 {
            self.plan.incomplete_reasons.push(issue);
        } else {
            self.plan.errors.push(issue);
        }
    }

    fn apply_selection(&mut self, selection: config::HostSelection, will_bind: bool) {
        self.host = Some(selection.host.name);
        self.entry = Some(selection.entry);
        self.will_bind = will_bind;
    }

    fn status(&self) -> &'static str {
        match self.exit_code {
            0 => "complete",
            3 => "incomplete",
            4 => "conflict",
            _ => "failed",
        }
    }
}

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    command: &'static str,
    hosts: Vec<HostReport<'a>>,
    #[serde(skip_serializing_if = "<[Issue]>::is_empty")]
    incomplete_reasons: &'a [Issue],
    #[serde(skip_serializing_if = "<[Issue]>::is_empty")]
    errors: &'a [Issue],
}

#[derive(Serialize)]
struct HostReport<'a> {
    host: &'a str,
    status: &'static str,
    exit_code: u8,
    bundle_sha256: Option<&'a str>,
    workspace_fingerprint: Option<&'a str>,
    entry: Option<&'a str>,
    will_bind: bool,
    changes: Vec<ResourceReport<'a>>,
    delete_candidates: [(); 0],
    actions: [(); 0],
    incomplete_reasons: &'a [Issue],
    errors: &'a [Issue],
}

#[derive(Serialize)]
struct ResourceReport<'a> {
    path: &'a Path,
    kind: ResourceKind,
    change: Change,
    diff: &'a [Difference],
    sources: &'a BTreeMap<&'static str, Vec<Source>>,
    backup_path: Option<&'a Path>,
}

impl<'a> From<&'a ResourcePlan> for ResourceReport<'a> {
    fn from(resource: &'a ResourcePlan) -> Self {
        Self {
            path: &resource.desired.path,
            kind: resource.desired.kind.kind(),
            change: resource.change,
            diff: &resource.diff,
            sources: &resource.desired.sources,
            backup_path: resource.backup_path.as_deref(),
        }
    }
}

pub fn run(arguments: &[OsString]) -> io::Result<u8> {
    let json = arguments.iter().any(|arg| arg == "--json");
    let mut outcome = Outcome::default();
    let mut stderr = io::stderr().lock();
    match parse_options(arguments) {
        Ok(selector) => preview(&mut outcome, selector, &mut stderr)?,
        Err(()) => outcome.failure(2, format!("Usage: {USAGE}")),
    }
    for reason in &outcome.plan.incomplete_reasons {
        writeln!(stderr, "dotm: preview incomplete: {reason}")?;
    }
    for error in &outcome.plan.errors {
        writeln!(stderr, "dotm: {error}")?;
    }
    let mut stdout = io::stdout().lock();
    if json {
        write_json(&mut stdout, &outcome)?;
    } else {
        write_text(&mut stdout, &outcome)?;
    }
    Ok(outcome.exit_code)
}

fn parse_options(arguments: &[OsString]) -> Result<Option<BundleSelector<'_>>, ()> {
    let mut json = false;
    let mut selector = None;
    let mut arguments = arguments.iter();
    while let Some(flag) = arguments.next() {
        if flag == "--json" && !json {
            json = true;
        } else if flag == "--bundle" && selector.is_none() {
            let value = arguments
                .next()
                .filter(|value| !value.is_empty() && !value.as_encoded_bytes().starts_with(b"-"))
                .ok_or(())?;
            selector = Some(match value.to_str() {
                Some(value)
                    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
                {
                    BundleSelector::Digest(value)
                }
                _ => BundleSelector::Path(Path::new(value)),
            });
        } else {
            return Err(());
        }
    }
    Ok(selector)
}

fn preview(
    outcome: &mut Outcome,
    selector: Option<BundleSelector<'_>>,
    stderr: &mut impl Write,
) -> io::Result<()> {
    let prepare = || -> Result<_, config::Error> {
        let settings = ConfigPaths::from_environment()?.load()?;
        let cwd = env::current_dir().map_err(config::Error::Io)?;
        let workspace = settings
            .user
            .workspace(&cwd)?
            .ok_or(config::Error::NoWorkspace)?;
        Ok((settings.machine, workspace.root))
    };
    let (machine, root) = match prepare() {
        Ok(value) => value,
        Err(error) => {
            outcome.failure(error.exit_code(), error);
            return Ok(());
        }
    };
    let state = StatePaths::default();
    outcome.host = machine.host.clone();
    let (binding, binding_known) = match state.read_binding() {
        Ok(binding) => (binding, true),
        Err(error) => {
            let error = config::Error::State(error);
            outcome.failure(error.exit_code(), error);
            if machine.host.is_none() {
                return Ok(());
            }
            // The preset still identifies which declarations can be compared.
            (None, false)
        }
    };
    let will_bind = binding_known && binding.is_none();
    let selection = config::effective_host_with_binding(&machine, binding).and_then(|host| {
        outcome.host = Some(host.name.clone());
        config::select_host_entry(&root, host)
    });
    match selection {
        Ok(selection) => outcome.apply_selection(selection, will_bind),
        Err(error) => {
            outcome.failure(error.exit_code(), error);
            return Ok(());
        }
    }

    let host = outcome.host.as_deref().unwrap();
    let built = Cache::from_environment()
        .map_err(bundle::BundleError::Io)
        .and_then(|cache| current_package(&cache, &root, host, selector, stderr));
    let located = match built {
        Ok(located) => located,
        Err(error) => {
            if let bundle::BundleError::Build(error) = &error {
                stderr.write_all(&error.logs)?;
            }
            outcome.failure(error.exit_code(), error);
            return Ok(());
        }
    };
    let manifest = &located.verified.manifest;
    if let Err(error) = config::check_target_host(&manifest.host, Some(host), None) {
        outcome.failure(error.exit_code(), error);
        return Ok(());
    }
    outcome.bundle_sha256 = Some(located.info.sha256);
    outcome.workspace_fingerprint = Some(manifest.workspace_fingerprint.clone());
    let managed = state.read_managed_resources();
    let plan = target::plan(&located.verified, managed.as_ref().ok());
    outcome.plan.resources = plan.resources;
    outcome.plan.errors.extend(plan.errors);
    outcome
        .plan
        .incomplete_reasons
        .extend(plan.incomplete_reasons);
    if let Err(error) = managed
        && binding_known
    {
        outcome.failure(3, format!("cannot read managed resources: {error}"));
    }
    if !outcome.plan.incomplete_reasons.is_empty() {
        outcome.exit_code = 3;
    }
    if !outcome.plan.errors.is_empty() {
        outcome.exit_code = 4;
    }
    Ok(())
}

fn current_package(
    cache: &Cache,
    root: &Path,
    host: &str,
    selector: Option<BundleSelector<'_>>,
    stderr: &mut impl Write,
) -> Result<LocatedBundle, bundle::BundleError> {
    if let Some(selector) = selector
        && let Some(located) = cache.find_current(root, host, selector)?
    {
        return Ok(located);
    }
    let output = cache.build(root, host)?;
    stderr.write_all(&output.logs)?;
    let bytes = fs::read(&output.info.path)?;
    let verified = bundle::read_verified(&bytes, &output.info.sha256)?;
    Ok(LocatedBundle {
        info: output.info,
        bytes,
        verified,
    })
}

fn write_json(stdout: &mut impl Write, outcome: &Outcome) -> io::Result<()> {
    let mut report = Report {
        schema_version: 1,
        command: "plan",
        hosts: Vec::new(),
        incomplete_reasons: &[],
        errors: &[],
    };
    if let Some(host) = outcome.host.as_deref() {
        report.hosts.push(HostReport {
            host,
            status: outcome.status(),
            exit_code: outcome.exit_code,
            bundle_sha256: outcome.bundle_sha256.as_deref(),
            workspace_fingerprint: outcome.workspace_fingerprint.as_deref(),
            entry: outcome.entry.as_deref(),
            will_bind: outcome.will_bind,
            changes: outcome
                .plan
                .resources
                .iter()
                .map(ResourceReport::from)
                .collect(),
            delete_candidates: [],
            actions: [],
            incomplete_reasons: &outcome.plan.incomplete_reasons,
            errors: &outcome.plan.errors,
        });
    } else {
        report.incomplete_reasons = &outcome.plan.incomplete_reasons;
        report.errors = &outcome.plan.errors;
    }
    serde_json::to_writer(&mut *stdout, &report)?;
    writeln!(stdout)
}

fn write_text(stdout: &mut impl Write, outcome: &Outcome) -> io::Result<()> {
    if let Some(host) = &outcome.host
        && let Some(entry) = &outcome.entry
    {
        writeln!(stdout, "Host {host}: {entry}")?;
        if outcome.will_bind {
            writeln!(stdout, "First apply will bind this machine to {host}.")?;
        }
    }
    for resource in &outcome.plan.resources {
        let change = match resource.change {
            Change::Add => "add",
            Change::Update => "update",
            Change::TakeOver => "take over without modifying",
            Change::Unchanged => "unchanged",
            Change::ManagementUnknown => "management state unknown",
        };
        let path = &resource.desired.path;
        writeln!(stdout, "{}: {change}", path.display())?;
        if let Some(backup) = &resource.backup_path {
            writeln!(
                stdout,
                "  back up in place before replacing: {}",
                backup.display()
            )?;
        }
        for difference in &resource.diff {
            writeln!(
                stdout,
                "  {}: {} -> {}",
                difference.attribute, difference.before, difference.after
            )?;
        }
        for (attribute, sources) in &resource.desired.sources {
            for source in sources {
                writeln!(stdout, "  {attribute} from {}:{}", source.path, source.line)?;
            }
        }
    }
    Ok(())
}
