use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use clap::Args;
use dotm::build::{self, BuildError, BuildErrorKind, FileData, FileFragment, HostEntryConflict};
use dotm::bundle;
use dotm::config::{self, ConfigPaths};
use serde::Serialize;

use crate::cli::HostReportArgs;
use crate::output::{HeadingIcon, Output, Tone, clean};
use crate::repo_cli::contains_plaintext_age_secret;

mod scan;

#[derive(Args)]
pub(super) struct CheckArgs {
    #[command(flatten)]
    display: HostReportArgs,
    /// 在内存中生成并校验完整配置包
    #[arg(long)]
    build: bool,
    /// 将告警计入失败
    #[arg(long)]
    strict: bool,
}

#[derive(Debug, Serialize)]
struct Finding {
    id: &'static str,
    status: &'static str,
    exit_code: u8,
    message: String,
}

impl Finding {
    fn error(id: &'static str, exit_code: u8, message: impl AsRef<str>) -> Self {
        Self {
            id,
            status: "error",
            exit_code,
            message: text(message.as_ref()),
        }
    }

    fn warning(id: &'static str, message: impl AsRef<str>) -> Self {
        Self {
            id,
            status: "warn",
            exit_code: 0,
            message: text(message.as_ref()),
        }
    }
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    command: &'static str,
    #[serde(serialize_with = "serialize_workspace")]
    workspace: Option<PathBuf>,
    strict: bool,
    exit_code: u8,
    workspace_checks: Vec<Finding>,
    hosts: Vec<HostReport>,
    secrets: SecretReport,
    elapsed_ms: u128,
}

fn serialize_workspace<S: serde::Serializer>(
    workspace: &Option<PathBuf>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    workspace
        .as_deref()
        .map(Path::to_string_lossy)
        .serialize(serializer)
}

#[derive(Serialize)]
struct HostReport {
    host: String,
    status: &'static str,
    exit_code: u8,
    ports_count: usize,
    declarations_count: usize,
    warnings: Vec<String>,
    errors: Vec<String>,
}

impl HostReport {
    fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            status: "ok",
            exit_code: 0,
            ports_count: 0,
            declarations_count: 0,
            warnings: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn fail(&mut self, code: u8, message: impl AsRef<str>) {
        self.status = "error";
        self.exit_code = self.exit_code.max(code);
        self.errors.push(text(message.as_ref()));
    }

    fn collect_warnings(&mut self, logs: &[u8]) {
        self.warnings.extend(
            String::from_utf8_lossy(logs)
                .lines()
                .filter(|line| line.contains("warning:"))
                .map(text),
        );
    }

    fn finish_warnings(&mut self, strict: bool) {
        if !self.warnings.is_empty() && self.exit_code == 0 {
            self.status = "warn";
            self.exit_code = u8::from(strict);
        }
    }
}

struct HostOutcome {
    report: HostReport,
    references: Option<BTreeSet<String>>,
}

#[derive(Default, Serialize)]
struct SecretReport {
    total: usize,
    referenced: usize,
    orphans: Vec<String>,
    errors: Vec<Finding>,
    orphan_check: &'static str,
    recipient_verification: &'static str,
    #[serde(skip)]
    paths: BTreeSet<String>,
}

pub(super) fn run(options: CheckArgs) -> io::Result<u8> {
    let started = Instant::now();
    let mut report = Report {
        schema_version: 1,
        command: "check",
        workspace: None,
        strict: options.strict,
        exit_code: 0,
        workspace_checks: Vec::new(),
        hosts: Vec::new(),
        secrets: SecretReport {
            orphan_check: "skipped",
            recipient_verification: "not_applicable",
            ..SecretReport::default()
        },
        elapsed_ms: 0,
    };
    inspect(&options, &mut report);
    let (_, warnings) = counts(&report);
    report.exit_code = report
        .workspace_checks
        .iter()
        .chain(&report.secrets.errors)
        .map(|check| check.exit_code)
        .chain(report.hosts.iter().map(|host| host.exit_code))
        .max()
        .unwrap_or_default()
        .max(u8::from(report.strict && warnings != 0));
    report.elapsed_ms = started.elapsed().as_millis();

    let mut stdout = io::stdout().lock();
    if options.display.list.json {
        serde_json::to_writer(&mut stdout, &report)?;
        writeln!(stdout)?;
    } else {
        let ui = Output::new(options.display.list.color, false).with_icons(options.display.icons);
        render(&mut stdout, ui, &report)?;
    }
    Ok(report.exit_code)
}

fn inspect(options: &CheckArgs, report: &mut Report) {
    let setup = || {
        let settings = ConfigPaths::from_environment()?.load_user()?;
        let cwd = std::env::current_dir().map_err(config::Error::Io)?;
        let workspace = settings
            .workspace(&cwd)?
            .ok_or(config::Error::NoWorkspace)?;
        Ok::<_, config::Error>((workspace.root, settings.jobs()))
    };
    let (root, jobs) = match setup() {
        Ok(setup) => setup,
        Err(error) => {
            let code = match &error {
                config::Error::Io(error) => io_code(error),
                _ => error.exit_code(),
            };
            report
                .workspace_checks
                .push(Finding::error("workspace", code, error.to_string()));
            return;
        }
    };
    report.workspace = Some(root.clone());

    // A pending workspace transaction makes a check incomplete. Only a
    // publishing command may recover it.
    let _reader = match bundle::lock_workspace_preview(&root) {
        Ok(reader) => reader,
        Err(error) => {
            report.workspace_checks.push(Finding::error(
                "workspace_lock",
                io_code(&error),
                error.to_string(),
            ));
            return;
        }
    };
    let discovered = match build::discover_hosts(&root) {
        Ok(discovered) => discovered,
        Err(error) => {
            report.workspace_checks.push(Finding::error(
                "hosts_directory",
                io_code(&error),
                error.to_string(),
            ));
            return;
        }
    };

    if discovered.hosts.is_empty()
        && discovered.conflicts.is_empty()
        && discovered.invalid.is_empty()
    {
        report
            .workspace_checks
            .push(Finding::warning("empty_hosts", "工作区没有主机入口"));
    }
    for conflict in &discovered.conflicts {
        report.workspace_checks.push(Finding::error(
            "host_entry_conflict",
            4,
            entry_conflict(conflict),
        ));
    }
    scan::workspace(&root, report);
    report
        .workspace_checks
        .sort_by(|left, right| (left.id, &left.message).cmp(&(right.id, &right.message)));
    report
        .secrets
        .errors
        .sort_by(|left, right| (left.id, &left.message).cmp(&(right.id, &right.message)));

    let all_hosts = options.display.list.hosts.is_empty();
    let hosts: Vec<_> = if all_hosts {
        let mut names = discovered.hosts;
        names.extend(discovered.conflicts.iter().map(|item| item.host.clone()));
        names.extend(discovered.invalid.iter().map(|item| item.host.clone()));
        names.sort_unstable();
        names
    } else {
        let mut seen = BTreeSet::new();
        options
            .display
            .list
            .hosts
            .iter()
            .filter(|name| seen.insert(name.as_str()))
            .cloned()
            .collect()
    };
    let unavailable: BTreeMap<_, _> = discovered
        .conflicts
        .iter()
        .map(|item| (item.host.as_str(), (4, entry_conflict(item))))
        .chain(discovered.invalid.iter().map(|item| {
            let code = if item.error.kind() == io::ErrorKind::PermissionDenied {
                3
            } else {
                2
            };
            (
                item.host.as_str(),
                (
                    code,
                    format!("无法读取主机入口 {}: {}", item.path.display(), item.error),
                ),
            )
        }))
        .collect();
    let outcomes = check_hosts(&root, &hosts, &unavailable, jobs, options);

    let complete_references =
        all_hosts && outcomes.iter().all(|outcome| outcome.references.is_some());
    let mut references = BTreeSet::new();
    for outcome in outcomes {
        references.extend(outcome.references.into_iter().flatten());
        report.hosts.push(outcome.report);
    }
    report.secrets.referenced = references.len();
    if report.secrets.total != 0 || !references.is_empty() {
        report.secrets.recipient_verification = "unverified";
    }
    if complete_references {
        report.secrets.orphan_check = "complete";
        report.secrets.orphans = report
            .secrets
            .paths
            .difference(&references)
            .cloned()
            .collect();
    }
}

fn check_hosts(
    workspace: &Path,
    hosts: &[String],
    unavailable: &BTreeMap<&str, (u8, String)>,
    jobs: usize,
    options: &CheckArgs,
) -> Vec<HostOutcome> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..jobs.min(hosts.len()) {
            workers.push(scope.spawn(|| {
                let mut results = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(host) = hosts.get(index) else { break };
                    let outcome =
                        check_host(workspace, host, unavailable.get(host.as_str()), options);
                    results.push((index, outcome));
                }
                results
            }));
        }
        let mut results: Vec<_> = workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("host check worker"))
            .collect();
        results.sort_unstable_by_key(|(index, _)| *index);
        results.into_iter().map(|(_, result)| result).collect()
    })
}

fn check_host(
    workspace: &Path,
    host: &str,
    unavailable: Option<&(u8, String)>,
    options: &CheckArgs,
) -> HostOutcome {
    let mut report = HostReport::new(host);
    if let Some((code, message)) = unavailable {
        report.fail(*code, message);
        return HostOutcome {
            report,
            references: None,
        };
    }
    let evaluation = match build::evaluate(workspace, host) {
        Ok(evaluation) => evaluation,
        Err(error) => {
            record_build_error(&mut report, &error);
            return HostOutcome {
                report,
                references: None,
            };
        }
    };
    report.ports_count = evaluation.ports.len();
    report.declarations_count = evaluation.declarations.len();
    report.collect_warnings(&evaluation.logs);
    let mut references = BTreeSet::new();
    for declaration in &evaluation.declarations {
        if let Some(FileData::Sensitive { fragments }) =
            declaration.content.as_ref().map(|content| &content.data)
        {
            for fragment in fragments {
                if let FileFragment::Secret { item, .. } = fragment {
                    references.insert(item.relative_path());
                }
            }
        }
    }

    match bundle::check_evaluation(workspace, evaluation, options.build) {
        Ok(issues) => {
            for issue in issues {
                report.fail(4, issue.to_string());
            }
        }
        Err(bundle::BundleError::Build(error)) => {
            // Warnings are captured from the evaluation above even when a
            // later stage returns them again as part of its error.
            report.fail(error.exit_code(), error.to_string());
        }
        Err(bundle::BundleError::Io(error)) => report.fail(io_code(&error), error.to_string()),
        Err(error) => report.fail(error.exit_code(), error.to_string()),
    }
    report.finish_warnings(options.strict);
    HostOutcome {
        report,
        references: Some(references),
    }
}

fn record_build_error(report: &mut HostReport, error: &BuildError) {
    report.collect_warnings(&error.logs);
    let code = if error.kind == BuildErrorKind::DuplicateHostEntry {
        4
    } else {
        error.exit_code()
    };
    report.fail(code, error.to_string());
}

fn entry_conflict(conflict: &HostEntryConflict) -> String {
    format!(
        "主机 {:?} 同时存在 {} 和 {}",
        conflict.host,
        conflict.flat.display(),
        conflict.nested.display(),
    )
}

fn io_code(error: &io::Error) -> u8 {
    if error.kind() == io::ErrorKind::PermissionDenied {
        3
    } else {
        1
    }
}

fn text(message: &str) -> String {
    message
        .lines()
        .map(|line| {
            if contains_plaintext_age_secret(line.as_bytes()) {
                "(已隐藏含有疑似明文 age 私钥的诊断)".to_owned()
            } else {
                clean(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn counts(report: &Report) -> (usize, usize) {
    let errors = report
        .workspace_checks
        .iter()
        .filter(|item| item.exit_code != 0)
        .count()
        + report
            .hosts
            .iter()
            .map(|host| host.errors.len())
            .sum::<usize>()
        + report.secrets.errors.len();
    let warnings = report
        .workspace_checks
        .iter()
        .filter(|item| item.status == "warn")
        .count()
        + report
            .hosts
            .iter()
            .map(|host| host.warnings.len())
            .sum::<usize>()
        + report.secrets.orphans.len();
    (errors, warnings)
}

fn render(out: &mut impl Write, ui: Output, report: &Report) -> io::Result<()> {
    writeln!(out, "{}", ui.heading(HeadingIcon::Check, "工作区检查"))?;
    if let Some(root) = &report.workspace {
        writeln!(out, "  {}", text(&root.display().to_string()))?;
    }
    for finding in &report.workspace_checks {
        let tone = if finding.exit_code == 0 {
            Tone::Warn
        } else {
            Tone::Bad
        };
        writeln!(out, "  {}", ui.paint(tone, &finding.message))?;
    }

    let passed = report
        .hosts
        .iter()
        .filter(|host| host.exit_code == 0)
        .count();
    let title = format!("主机求值（{passed}/{} 通过）", report.hosts.len());
    writeln!(out, "{}", ui.heading(HeadingIcon::Host, title))?;
    for host in &report.hosts {
        let (label, tone) = match host.status {
            "error" => ("失败", Tone::Bad),
            "warn" => ("有告警", Tone::Warn),
            _ => ("通过", Tone::Good),
        };
        writeln!(
            out,
            "  {}  {}",
            text(&host.host),
            ui.paint_bold(tone, label)
        )?;
        for warning in &host.warnings {
            writeln!(out, "    {}", ui.paint(Tone::Warn, warning))?;
        }
        for error in &host.errors {
            writeln!(out, "    {}", ui.paint(Tone::Bad, error))?;
        }
    }

    writeln!(out, "{}", ui.heading(HeadingIcon::Secrets, "敏感项检查"))?;
    writeln!(
        out,
        "  {} 份密文，引用 {} 项",
        report.secrets.total, report.secrets.referenced
    )?;
    if report.secrets.recipient_verification == "unverified" {
        writeln!(out, "  已检查密文头部，实际收件人未经验证")?;
    }
    for error in &report.secrets.errors {
        writeln!(out, "  {}", ui.paint(Tone::Bad, &error.message))?;
    }
    for path in &report.secrets.orphans {
        let message = format!("未引用 {}，请清理或确认保留", text(path));
        writeln!(out, "  {}", ui.paint(Tone::Warn, message))?;
    }
    let (errors, warnings) = counts(report);
    writeln!(
        out,
        "共 {errors} 个错误，{warnings} 个告警，耗时 {} ms",
        report.elapsed_ms
    )
}
