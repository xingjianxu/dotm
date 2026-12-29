//! Shared offline host selection, evaluation and reporting for ports and networks.
use std::io::{self, Write};
use std::path::PathBuf;

use dotm::build::{Evaluation, EvaluationBatch};
use dotm::bundle::lock_workspace_reader;
use dotm::config;
use dotm::state::StatePaths;
use serde::Serialize;

use crate::cli::HostSelectorArgs;
use crate::output::{self, Output};
use crate::runtime::RuntimeContext;

struct Workspace {
    root: PathBuf,
    machine: config::MachineSettings,
    _reader: std::fs::File,
    batch: EvaluationBatch,
}

impl Workspace {
    fn open(ctx: &RuntimeContext) -> Result<Self, config::Error> {
        let settings = ctx.settings()?;
        let root = ctx
            .workspace(&settings.user)?
            .ok_or(config::Error::NoWorkspace)?
            .root;
        let reader = lock_workspace_reader(&root).map_err(config::Error::Io)?;
        Ok(Self {
            root,
            machine: settings.machine,
            _reader: reader,
            batch: EvaluationBatch::default(),
        })
    }

    fn local_host(&self) -> Result<String, config::Error> {
        let selection =
            config::select_local_host(&self.root, &self.machine, &StatePaths::default())?;
        Ok(selection.host.name)
    }

    // A host failure belongs in the report. A failed write aborts the batch.
    fn evaluate(
        &self,
        host: &str,
        logs: &mut impl Write,
    ) -> io::Result<Result<Evaluation, Failure>> {
        let result = self.batch.evaluate(&self.root, host);
        let bytes = match &result {
            Ok(evaluation) => &evaluation.logs,
            Err(error) => &error.logs,
        };
        logs.write_all(bytes)?;
        Ok(result.map_err(|error| Failure(error.exit_code(), error.to_string())))
    }
}

struct Failure(u8, String);

impl From<config::Error> for Failure {
    fn from(error: config::Error) -> Self {
        Self(error.exit_code(), error.to_string())
    }
}

#[derive(Serialize)]
struct Report<T> {
    schema_version: u32,
    command: &'static str,
    exit_code: u8,
    hosts: Vec<HostReport<T>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<String>,
}

#[derive(Serialize)]
struct HostReport<T> {
    host: String,
    status: &'static str,
    exit_code: u8,
    #[serde(flatten)]
    data: T,
    errors: Vec<String>,
}

pub(super) fn list<T: Serialize + Default>(
    ctx: &RuntimeContext,
    command: &'static str,
    target: HostSelectorArgs,
    json: bool,
    extract: impl Fn(Evaluation) -> T,
    render: impl Fn(&mut io::StdoutLock<'_>, &str, &T, Output) -> io::Result<()>,
) -> io::Result<u8> {
    let setup = || {
        let workspace = Workspace::open(ctx)?;
        let mut hosts = target.selected(&workspace.root)?;
        if hosts.is_empty() {
            hosts.push(workspace.local_host()?);
        }
        Ok::<_, config::Error>((workspace, hosts))
    };
    let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut report = Report {
        schema_version: 1,
        command,
        exit_code: 0,
        hosts: Vec::new(),
        errors: Vec::new(),
    };
    let (workspace, hosts) = match setup() {
        Ok(selected) => selected,
        Err(error) => {
            report.exit_code = error.exit_code();
            if json {
                report.errors.push(error.to_string());
                crate::write_json(&mut stdout, &report)?;
            } else {
                output::write_error(&mut stderr, ctx.color, error)?;
            }
            return Ok(report.exit_code);
        }
    };
    let mut printed_host = false;
    for host in hosts {
        let outcome = match workspace.evaluate(&host, &mut stderr)? {
            Ok(evaluation) => HostReport {
                host,
                status: "ok",
                exit_code: 0,
                data: extract(evaluation),
                errors: Vec::new(),
            },
            Err(Failure(code, message)) => HostReport {
                host,
                status: "error",
                exit_code: code,
                data: T::default(),
                errors: vec![message],
            },
        };
        report.exit_code = report.exit_code.max(outcome.exit_code);
        if json {
            report.hosts.push(outcome);
        } else if let Some(error) = outcome.errors.first() {
            output::write_error(&mut stderr, ctx.color, error)?;
        } else {
            if printed_host {
                writeln!(stdout)?;
            }
            render(&mut stdout, &outcome.host, &outcome.data, ui)?;
            printed_host = true;
        }
    }
    if json {
        crate::write_json(&mut stdout, &report)?;
    }
    Ok(report.exit_code)
}

#[derive(Serialize)]
struct GetReport<T> {
    schema_version: u32,
    command: &'static str,
    #[serde(flatten)]
    result: HostReport<T>,
}

pub(super) trait Lookup: Serialize {
    const COMMAND: &'static str;
    fn validate(&self) -> Result<(), config::Error>;
    fn lookup(&mut self, evaluation: Evaluation) -> Result<(), String>;
    fn write_value(&self, out: &mut impl Write) -> io::Result<()>;
}

pub(super) fn get<Q: Lookup>(
    ctx: &RuntimeContext,
    mut host: Option<String>,
    json: bool,
    mut query: Q,
) -> io::Result<u8> {
    let mut stderr = io::stderr().lock();
    let result = (|| {
        query.validate()?;
        let workspace = Workspace::open(ctx)?;
        let selected = match &host {
            Some(name) => name,
            None => host.insert(workspace.local_host()?),
        };
        let evaluation = workspace
            .evaluate(selected, &mut stderr)
            .map_err(config::Error::Io)?;
        query
            .lookup(evaluation?)
            .map_err(|message| Failure(1, message))
    })();
    let (exit_code, errors) = match result {
        Ok(()) => (0, Vec::new()),
        Err(Failure(code, message)) => (code, vec![message]),
    };
    if json {
        let report = GetReport {
            schema_version: 1,
            command: Q::COMMAND,
            result: HostReport {
                host: host.unwrap_or_else(|| "local".to_owned()),
                status: if errors.is_empty() { "ok" } else { "error" },
                exit_code,
                data: query,
                errors,
            },
        };
        crate::write_json(&mut io::stdout().lock(), &report)?;
    } else if let Some(error) = errors.first() {
        output::write_error(&mut stderr, ctx.color, error)?;
    } else {
        query.write_value(&mut io::stdout().lock())?;
    }
    Ok(exit_code)
}
