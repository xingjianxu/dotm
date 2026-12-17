use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use console::measure_text_width;
use serde::Deserialize;
use serde_json::Value;

use dotm::build::{FeatureCall, ModuleOrigin, call_locations};
use dotm::target::withdrawal::Resolution;

use crate::output::{Output, Tone, clean};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Plan,
    Preview,
    Applied,
    PreflightFailed,
}

impl Phase {
    fn title(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Preview => "Apply preview",
            Self::Applied | Self::PreflightFailed => "Apply",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Add,
    Update,
    Adopt,
    Delete,
    Action,
    Warning,
    Notice,
    Success,
    Failure,
    Pending,
    Unchanged,
}

impl Mark {
    fn style(self) -> (Tone, &'static str) {
        match self {
            Self::Add => (Tone::Good, "+"),
            Self::Update => (Tone::Warn, "~"),
            Self::Adopt => (Tone::Info, "="),
            Self::Delete => (Tone::Bad, "-"),
            Self::Action => (Tone::Info, "↻"),
            Self::Warning | Self::Notice => (Tone::Warn, "!"),
            Self::Success => (Tone::Good, "✓"),
            Self::Failure => (Tone::Bad, "✗"),
            Self::Pending | Self::Unchanged => (Tone::Muted, "·"),
        }
    }

    fn paint(self, ui: Output) -> String {
        let (tone, mark) = self.style();
        ui.paint(tone, mark)
    }
}

struct Row {
    mark: Mark,
    title: String,
    status: Option<&'static str>,
    details: Vec<String>,
}

impl Row {
    fn new(mark: Mark, title: impl Into<String>) -> Self {
        Self {
            mark,
            title: title.into(),
            status: None,
            details: Vec::new(),
        }
    }

    fn status(mut self, status: &'static str) -> Self {
        self.status = Some(status);
        self
    }

    fn sources(&mut self, attribute: Option<&str>, values: &Value) {
        for item in items(values) {
            if let Ok(source) = SourceDisplay::deserialize(item) {
                let mut location = format!("{}:{}", clean(source.path), source.line);
                let mut seen = BTreeSet::new();
                for site in call_locations(&source.feature_calls, source.module_origin.as_ref()) {
                    if seen.insert((&site.path, site.line)) {
                        location.push_str(&format!(
                            " (called at {}:{})",
                            clean(&site.path),
                            site.line
                        ));
                    }
                }
                self.details.push(match attribute {
                    Some(attribute) => format!("{} from {location}", clean(attribute)),
                    None => format!("from {location}"),
                });
            }
        }
    }

    fn write(&self, out: &mut impl Write, ui: Output) -> io::Result<()> {
        write!(out, "    {} {}", self.mark.paint(ui), self.title)?;
        let mut separate_status = None;
        if let Some(status) = self.status {
            if 8 + measure_text_width(&self.title) + measure_text_width(status) <= ui.width {
                writeln!(out, "  {}", ui.paint(self.mark.style().0, status))?;
            } else {
                separate_status = Some(ui.paint(self.mark.style().0, status));
                writeln!(out)?;
            }
        } else {
            writeln!(out)?;
        }
        let mut details = separate_status
            .iter()
            .map(String::as_str)
            .chain(self.details.iter().map(String::as_str))
            .peekable();
        while let Some(detail) = details.next() {
            let branch = if details.peek().is_some() {
                "├─"
            } else {
                "└─"
            };
            writeln!(out, "      {} {detail}", ui.paint(Tone::Muted, branch))?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct SourceDisplay<'a> {
    path: &'a str,
    line: u64,
    #[serde(default)]
    feature_calls: Vec<FeatureCall>,
    #[serde(default)]
    module_origin: Option<ModuleOrigin>,
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn string<'a>(value: &'a Value, fallback: &'a str) -> &'a str {
    value.as_str().unwrap_or(fallback)
}

fn literal(value: &Value) -> String {
    clean(&value.to_string())
}

fn difference(name: &str, before: &Value, after: &Value) -> String {
    format!("{}: {} → {}", clean(name), literal(before), literal(after))
}

fn section(out: &mut impl Write, ui: Output, name: &str, rows: &[Row]) -> io::Result<bool> {
    if rows.is_empty() {
        return Ok(false);
    }
    let count = rows.len();
    let gap = 40usize
        .min(ui.width)
        .saturating_sub(2 + measure_text_width(name) + count.to_string().len())
        .max(2);
    writeln!(
        out,
        "\n  {}{:<gap$}{}",
        ui.paint(Tone::Title, name),
        "",
        ui.paint(Tone::Muted, count),
    )?;
    for row in rows {
        row.write(out, ui)?;
    }
    Ok(rows
        .iter()
        .any(|row| !matches!(row.mark, Mark::Unchanged | Mark::Notice)))
}

pub(super) fn host(
    out: &mut impl Write,
    ui: Output,
    report: &Value,
    phase: Phase,
) -> io::Result<()> {
    ui.header(
        out,
        string(&report["host"], "(unknown host)"),
        phase.title(),
    )?;
    if phase != Phase::Applied {
        for (key, label) in [("entry", "Entry"), ("bundle_sha256", "Bundle SHA-256")] {
            if key == "bundle_sha256" && !ui.verbose && report["entry"].is_string() {
                continue;
            }
            if let Some(value) = report[key].as_str() {
                let value = clean(value);
                let caption = ui.paint(Tone::Muted, format!("{label}:"));
                if 4 + measure_text_width(label) + measure_text_width(&value) <= ui.width {
                    writeln!(out, "  {caption} {value}")?;
                } else {
                    writeln!(out, "  {caption}\n    {value}")?;
                }
            }
        }
    }

    let changes = items(&report["changes"]);
    let planning = phase != Phase::Applied;
    let mut work = false;
    let status = HostStatus::of(report, phase != Phase::Plan);
    if planning || status.success() {
        work |= section(
            out,
            ui,
            "Packages",
            &packages(&report["packages"], planning),
        )?;
    }
    work |= section(out, ui, "Accounts", &accounts(report, planning, ui.verbose))?;
    work |= section(
        out,
        ui,
        "Resources",
        &resources(changes, planning, ui.verbose),
    )?;
    work |= section(out, ui, "Services", &services(report, planning, ui.verbose))?;
    if planning {
        work |= section(out, ui, "Environment", &environment(report, ui.verbose))?;
    }
    work |= section(out, ui, "Actions", &actions(report, ui.verbose))?;
    work |= section(
        out,
        ui,
        "Attention",
        &attention(report, planning, ui.verbose),
    )?;

    let issue_count = items(&report["errors"]).len() + items(&report["incomplete_reasons"]).len();
    let unchanged = changes
        .iter()
        .filter(|row| row["change"] == "unchanged")
        .count();
    let no_changes = planning
        && matches!(phase, Phase::Plan | Phase::Preview)
        && status.success()
        && issue_count == 0
        && !work;
    let mark = if no_changes {
        Mark::Success
    } else {
        status.mark()
    };
    let title = if no_changes {
        "No changes"
    } else if phase == Phase::Preview && status.success() {
        "Ready to apply"
    } else {
        status.heading(phase)
    };
    writeln!(
        out,
        "\n  {} {}",
        mark.paint(ui),
        ui.paint(mark.style().0, title)
    )?;
    let mut counts = match phase {
        Phase::Plan | Phase::Preview => plan_counts(changes),
        Phase::Applied => result_counts(changes),
        Phase::PreflightFailed => Vec::new(),
    };
    if unchanged != 0 && phase != Phase::Applied {
        counts.push(format!("{unchanged} unchanged"));
    }
    let candidates = items(&report["delete_candidates"]).len();
    if planning && candidates != 0 {
        counts.push(counted(candidates, "delete candidate", "delete candidates"));
    }
    if issue_count != 0 {
        counts.push(counted(
            issue_count,
            "diagnostic on stderr",
            "diagnostics on stderr",
        ));
    }
    write_counts(out, ui.width, &counts)
}

fn write_counts(out: &mut impl Write, width: usize, counts: &[String]) -> io::Result<()> {
    let mut col = 0;
    for count in counts {
        let cols = measure_text_width(count);
        if col == 0 {
            write!(out, "    {count}")?;
            col = 4 + cols;
        } else if col + 3 + cols <= width {
            write!(out, " · {count}")?;
            col += 3 + cols;
        } else {
            write!(out, "\n    {count}")?;
            col = 4 + cols;
        }
    }
    if col != 0 {
        writeln!(out)?;
    }
    Ok(())
}

fn counted(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn plan_counts(changes: &[Value]) -> Vec<String> {
    [
        ("add", "added"),
        ("update", "updated"),
        ("take_over", "taken over"),
        ("management_unknown", "with unknown management state"),
    ]
    .into_iter()
    .filter_map(|(change, label)| {
        let count = changes.iter().filter(|row| row["change"] == change).count();
        (count != 0).then(|| format!("{count} {label}"))
    })
    .collect()
}

fn result_counts(changes: &[Value]) -> Vec<String> {
    [
        ("completed", "completed"),
        ("failed", "failed"),
        ("pending", "pending"),
    ]
    .into_iter()
    .filter_map(|(result, label)| {
        // Applying an unchanged resource can still fail or remain unattempted.
        let count = changes
            .iter()
            .filter(|row| {
                row["result"] == result && (result != "completed" || row["change"] != "unchanged")
            })
            .count();
        (count != 0).then(|| format!("{count} {label}"))
    })
    .collect()
}

fn packages(report: &Value, planning: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let mark = if planning { Mark::Add } else { Mark::Success };
    let official = if planning {
        "official"
    } else {
        "official package available"
    };
    let aur = if planning {
        "AUR"
    } else {
        "AUR package available"
    };
    for (key, label) in [("official", official), ("aur", aur)] {
        let mut first = true;
        for entry in items(&report[key]).iter().filter_map(Value::as_str) {
            let mut row = Row::new(mark, clean(entry)).status(label);
            if planning && key == "aur" && first {
                let user = clean(string(&report["aur_user"], "(unavailable)"));
                row.details
                    .push(format!("Install AUR packages with paru as {user}"));
                if report["aur_authorization"] == "checked_at_install" {
                    row.details
                        .push("sudo checks each actual pacman command at install time".to_owned());
                }
            }
            rows.push(row);
            first = false;
        }
    }
    rows
}

fn resources(changes: &[Value], planning: bool, verbose: bool) -> Vec<Row> {
    changes
        .iter()
        .filter_map(|change| {
            let path = clean(change["path"].as_str()?);
            let operation = change["change"].as_str()?;
            let backup = if planning {
                &change["backup_path"]
            } else {
                &change["actual_backup_path"]
            };
            let (mark, status) = if planning {
                match operation {
                    "add" => (Mark::Add, "add"),
                    "update" => (Mark::Update, "update"),
                    "take_over" => (Mark::Adopt, "take over without modifying"),
                    "unchanged" => (Mark::Unchanged, "unchanged"),
                    _ => (Mark::Warning, "management state unknown"),
                }
            } else {
                match (change["result"].as_str(), operation) {
                    (Some("failed"), _) => (Mark::Failure, "failed"),
                    (Some("completed"), "unchanged") => (Mark::Unchanged, "unchanged"),
                    (Some("completed"), "add") => (Mark::Success, "created"),
                    (Some("completed"), "update") => (Mark::Success, "updated"),
                    (Some("completed"), "take_over") => (Mark::Success, "taken over"),
                    (Some("completed"), _) => (Mark::Success, "completed"),
                    (Some("pending"), _) => (Mark::Pending, "pending"),
                    (_, _) if backup.is_string() => (Mark::Warning, "backup recorded"),
                    _ => return None,
                }
            };
            if !verbose && mark == Mark::Unchanged && backup.is_null() {
                return None;
            }
            let mut row = Row::new(mark, path).status(status);
            if planning && change["overwrites_local_changes"] == true {
                row.details.push("warning: apply will overwrite local changes. Review with dotm diff or recover with dotm pull first".into());
            }
            if let Some(path) = backup.as_str() {
                let encrypted = change["encrypted_backup"] == true;
                let label = match (planning, encrypted) {
                    (true, true) => "encrypt backup before replacing at",
                    (true, false) => "back up before replacing at",
                    (false, true) => "encrypted backup at",
                    (false, false) => "backed up to",
                };
                row.details.push(format!("{label} {}", clean(path)));
            }
            if planning {
                for diff in items(&change["diff"]) {
                    if let Some(attribute) = diff["attribute"].as_str() {
                        row.details.push(resource_difference(
                            attribute,
                            &diff["before"],
                            &diff["after"],
                            verbose,
                        ));
                    }
                }
            }
            if verbose && let Some(sources) = change["sources"].as_object() {
                for (attribute, sites) in sources {
                    row.sources(Some(attribute), sites);
                }
            }
            Some(row)
        })
        .collect()
}

fn resource_difference(attribute: &str, before: &Value, after: &Value, verbose: bool) -> String {
    if attribute == "content" && (before == "redacted" || after == "redacted") {
        return "content: changed (redacted)".to_owned();
    }
    if attribute == "content" && !verbose {
        return "content: changed".to_owned();
    }
    let render = |value: &Value| {
        match attribute {
            "mode" => value.as_u64().map(|mode| format!("{mode:04o}")),
            "type" => value.as_str().map(clean),
            _ => None,
        }
        .unwrap_or_else(|| literal(value))
    };
    let name = clean(attribute);
    let wanted = render(after);
    if before.is_null() && !after.is_null() {
        format!("{name}: {wanted}")
    } else {
        format!("{name}: {} → {wanted}", render(before))
    }
}

fn accounts(report: &Value, planning: bool, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for account in items(&report["accounts"]) {
        let Some(name) = account["name"].as_str().map(clean) else {
            continue;
        };
        let create = account["create"] == true;
        let linger = &account["linger"];
        if planning {
            let group = account["sysuser"]["group_create"].as_bool();
            let linger_changed = linger["after"]
                .as_bool()
                .is_some_and(|after| linger["before"].as_bool().unwrap_or(false) != after);
            let changed = create
                || group == Some(true)
                || linger_changed
                || items(&account["attributes"])
                    .iter()
                    .any(|row| row["needs_change"] == true);
            if !verbose && !changed {
                continue;
            }
            let (mark, label) = match (create, changed) {
                (true, _) => (Mark::Add, "create"),
                (false, true) => (Mark::Update, "update"),
                (false, false) => (Mark::Unchanged, "reuse"),
            };
            let mut row = Row::new(mark, format!("Account {name}: {label}"));
            if let Some(group_create) = group {
                let status = if group_create { "create" } else { "reuse" };
                row.details.push(format!("primary group {name}: {status}"));
            }
            account_attributes(&mut row, account, create, false, verbose);
            if let Some(after) = linger["after"].as_bool()
                && (verbose || create || linger_changed)
            {
                row.details.push(match linger["before"].as_bool() {
                    Some(before) => format!("linger: {before} → {after}"),
                    None => format!("linger after creation: {after}"),
                });
                if verbose {
                    row.sources(Some("linger"), &linger["sources"]);
                }
            }
            if verbose {
                row.sources(None, &account["sources"]);
            }
            rows.push(row);
        } else {
            for (key, success, failure) in [
                ("creation_result", "created", "creation failed"),
                ("update_result", "updated", "update failed"),
            ] {
                match account[key].as_str() {
                    Some("completed") => {
                        let mut row = Row::new(Mark::Success, format!("Account {name}: {success}"));
                        account_attributes(
                            &mut row,
                            account,
                            false,
                            key == "creation_result",
                            verbose,
                        );
                        if verbose {
                            row.sources(None, &account["sources"]);
                        }
                        rows.push(row);
                    }
                    Some("failed") => rows.push(Row::new(
                        Mark::Failure,
                        format!("Account {name}: {failure}"),
                    )),
                    _ => {}
                }
            }
            match linger["result"].as_str() {
                Some("completed") => {
                    if let Some(after) = linger["after"].as_bool() {
                        rows.push(Row::new(
                            Mark::Success,
                            format!("Account {name}: set linger to {after}"),
                        ));
                    }
                }
                Some("failed") => rows.push(Row::new(
                    Mark::Failure,
                    format!("Account {name}: setting linger failed"),
                )),
                _ => {}
            }
        }
    }
    for shell in items(&report["login_shells"]) {
        let (Some(name), Some(operation)) = (shell["name"].as_str(), shell["operation"].as_str())
        else {
            continue;
        };
        let (mark, label) = match (planning, shell["result"].as_str(), operation) {
            (true, _, "set") => (Mark::Update, "set"),
            (true, _, "restore") => (Mark::Update, "restore"),
            (true, _, "release") => (Mark::Adopt, "release"),
            (true, _, _) if verbose => (Mark::Unchanged, "unchanged"),
            (false, Some("failed"), _) => (Mark::Failure, "failed"),
            (false, Some("completed"), "set") => (Mark::Success, "set"),
            (false, Some("completed"), "restore") => (Mark::Success, "restored"),
            (false, Some("completed"), "release") => (Mark::Success, "released"),
            (false, Some("completed"), _) if verbose => (Mark::Unchanged, "unchanged"),
            _ => continue,
        };
        let mut row = Row::new(mark, format!("Account {} login shell", clean(name))).status(label);
        if shell["after"].is_string() {
            row.details
                .push(difference("shell", &shell["before"], &shell["after"]));
        } else if let Some(before) = shell["before"].as_str() {
            row.details.push(format!("shell: {}", clean(before)));
        }
        if verbose {
            row.sources(None, &shell["sources"]);
        }
        rows.push(row);
    }
    rows
}

fn account_attributes(
    row: &mut Row,
    account: &Value,
    after_creation: bool,
    created: bool,
    verbose: bool,
) {
    let updated = account["update_result"] == "completed";
    for item in items(&account["attributes"]) {
        let Some(attribute) = item["attribute"].as_str() else {
            continue;
        };
        let needs_change = item["needs_change"] == true;
        if !(needs_change || verbose)
            || (created && (updated || matches!(attribute, "password" | "locked")))
        {
            continue;
        }
        let suffix = if after_creation {
            " after creation"
        } else {
            ""
        };
        if attribute == "password" {
            let status = if needs_change { "update" } else { "unchanged" };
            row.details
                .push(format!("password{suffix}: {status} (redacted)"));
        } else {
            row.details.push(difference(
                &format!("{attribute}{suffix}"),
                &item["before"],
                &item["after"],
            ));
        }
        if verbose {
            row.sources(Some(attribute), &item["sources"]);
        }
    }
}

fn services(report: &Value, planning: bool, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let succeeded = report["status"] == "succeeded";
    for unit in items(&report["systemd_units"]) {
        let Some(name) = unit["name"].as_str().map(clean) else {
            continue;
        };
        let account = clean(string(&unit["account"], "system"));
        let mut row = Row::new(Mark::Unchanged, format!("{name} ({account})"));
        for (attribute, status_key) in [
            ("enabled", "enablement_status"),
            ("running", "running_status"),
        ] {
            let setting = &unit[attribute];
            let Some(after) = setting["after"].as_bool() else {
                continue;
            };
            let before = setting["before"].as_bool();
            let changed = before != Some(after);
            let (mark, status) = match (planning, unit[status_key].as_str()) {
                (_, Some("skipped_offline")) => (Mark::Warning, " (skipped, manager offline)"),
                (_, Some("skipped_install")) => (Mark::Warning, " (skipped during installation)"),
                (_, Some("on_boot")) => (Mark::Action, " (on boot)"),
                (_, Some("failed")) => (Mark::Failure, " (failed)"),
                (false, Some("succeeded")) => (Mark::Success, " (completed)"),
                (false, _) if succeeded && changed && attribute == "enabled" => {
                    (Mark::Success, " (completed)")
                }
                (true, _) if changed => (Mark::Update, ""),
                (_, _) if verbose && !changed => (Mark::Unchanged, ""),
                _ => continue,
            };
            let before = before.map_or("unknown", |value| if value { "true" } else { "false" });
            row.details
                .push(format!("{attribute}: {before} → {after}{status}"));
            if verbose {
                row.sources(Some(attribute), &setting["sources"]);
            }
            let priority = |mark| match mark {
                Mark::Failure => 4,
                Mark::Warning => 3,
                Mark::Action | Mark::Update | Mark::Success => 2,
                _ => 1,
            };
            if priority(mark) > priority(row.mark) {
                row.mark = mark;
            }
        }
        if !row.details.is_empty() {
            rows.push(row);
        }
    }
    rows
}

fn environment(report: &Value, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for environment in items(&report["environment"]) {
        let account = clean(string(&environment["account"], "system"));
        let entry = clean(string(
            &environment["entry"],
            "the next env exec or user action",
        ));
        let path = string(&environment["path"], "(unknown path)");
        let mut row = Row::new(Mark::Unchanged, format!("{} ({account})", clean(path)));
        // Systemd reports only the desired layer. The generated resources
        // determine whether anything needs to be written.
        let systemd = environment["entry"].is_string();
        let snapshot_unchanged = !systemd
            && items(&report["changes"])
                .iter()
                .any(|resource| resource["path"] == path && resource["change"] == "unchanged");
        for variable in items(&environment["variables"]) {
            let Some(name) = variable["name"].as_str() else {
                continue;
            };
            let before = &variable["before"];
            let after = &variable["after"];
            let declaration_only = systemd || (snapshot_unchanged && before.is_null());
            if declaration_only {
                if !verbose || after.is_null() {
                    continue;
                }
                row.details
                    .push(format!("{}: {} (declared)", clean(name), literal(after)));
            } else {
                let changed = before != after;
                if !verbose && !changed {
                    continue;
                }
                if changed {
                    row.mark = Mark::Update;
                }
                row.details.push(difference(name, before, after));
            }
            if verbose {
                row.sources(Some(name), &variable["sources"]);
            }
        }
        if !row.details.is_empty() {
            row.details.insert(0, format!("used on {entry}"));
            rows.push(row);
        }
    }
    if let Some(stage) = report["pam_login"].as_str() {
        rows.push(Row::new(Mark::Notice, clean(stage)));
    }
    rows
}

fn actions(report: &Value, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for action in items(&report["actions"]) {
        let (Some(name), Some(status)) = (action["name"].as_str(), action["status"].as_str())
        else {
            continue;
        };
        let (mark, label) = match status {
            "pending" => (Mark::Action, "pending"),
            "failed" => (Mark::Failure, "failed"),
            "unknown" => (Mark::Warning, "outcome unknown"),
            "succeeded" => (Mark::Success, "succeeded"),
            "skipped_offline" => (Mark::Warning, "skipped, manager offline"),
            "skipped_install" => (Mark::Warning, "skipped during installation"),
            "already_succeeded" if verbose => (Mark::Unchanged, "already succeeded"),
            "already_succeeded" => continue,
            _ => (Mark::Warning, "unknown status"),
        };
        let account = clean(string(&action["account"], "system"));
        let mut row = Row::new(mark, format!("{} ({account})", clean(name))).status(label);
        row.details.extend(
            items(&action["paths"])
                .iter()
                .filter_map(Value::as_str)
                .map(clean),
        );
        if verbose {
            if let Some(timeout) = action["timeout"].as_u64() {
                row.details.push(format!("timeout: {timeout}s"));
            }
            row.sources(None, &action["sources"]);
        }
        rows.push(row);
    }
    rows
}

fn attention(report: &Value, planning: bool, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    if planning {
        if report["will_bind"] == true {
            let host = clean(string(&report["host"], "(unknown host)"));
            rows.push(Row::new(
                Mark::Warning,
                format!("First apply will bind this machine to {host}."),
            ));
        }
        for dependency in items(&report["deferred_resources"]) {
            let path = clean(string(&dependency["path"], "(unknown path)"));
            let attribute = clean(string(&dependency["attribute"], "attributes"));
            let name = clean(string(&dependency["account"], "(unknown account)"));
            let mut row = Row::new(Mark::Warning, path).status("deferred");
            row.details
                .push(format!("resolve {attribute} after creating account {name}"));
            if verbose {
                row.sources(None, &dependency["sources"]);
            }
            rows.push(row);
        }
        for candidate in items(&report["delete_candidates"]) {
            let Some(path) = candidate["path"].as_str() else {
                continue;
            };
            let mut row = Row::new(Mark::Warning, clean(path)).status("delete candidate");
            match candidate["locally_modified"].as_bool() {
                Some(true) => row.details.push("locally modified".into()),
                Some(false) => {}
                None => row.details.push("prior file state unknown".into()),
            }
            if candidate["pending"] == true {
                row.details.push("pending decision".into());
            }
            rows.push(row);
        }
        for environment in items(&report["environment"]) {
            for notice in items(&environment["overrides"]) {
                if let (Some(name), Some(path)) = (notice["name"].as_str(), notice["path"].as_str())
                {
                    let mut row = Row::new(
                        Mark::Notice,
                        format!("{} may be overridden by {}", clean(name), clean(path)),
                    );
                    if verbose {
                        row.sources(None, &notice["sources"]);
                    }
                    rows.push(row);
                }
            }
        }
    } else {
        let withdrawals = report["withdrawal_results"].as_object();
        if let Some(withdrawals) = withdrawals {
            for (path, value) in withdrawals {
                if let Ok(result) = Resolution::deserialize(value) {
                    let mark = match result {
                        Resolution::Deleted => Mark::Delete,
                        Resolution::Kept => Mark::Success,
                        Resolution::Deferred | Resolution::SkippedChanged => Mark::Warning,
                        Resolution::Failed => Mark::Failure,
                    };
                    rows.push(Row::new(mark, clean(path)).status(result.description()));
                }
            }
        }
        // Older targets may omit a resolution for a candidate whose deletion
        // still needs the operator's decision.
        for candidate in items(&report["delete_candidates"]) {
            if let Some(path) = candidate["path"].as_str()
                && !withdrawals.is_some_and(|withdrawals| withdrawals.contains_key(path))
            {
                rows.push(Row::new(Mark::Warning, clean(path)).status("delete candidate"));
            }
        }
    }
    rows
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum HostStatus {
    Complete,
    Succeeded,
    Incomplete,
    Conflict,
    Failed,
}

impl HostStatus {
    fn of(report: &Value, apply: bool) -> Self {
        match report["status"].as_str() {
            Some("complete") => Self::Complete,
            Some("succeeded") => Self::Succeeded,
            Some("incomplete") => Self::Incomplete,
            Some("conflict") => Self::Conflict,
            Some("failed") => Self::Failed,
            _ => match report["exit_code"].as_u64() {
                Some(0) if apply => Self::Succeeded,
                Some(0) => Self::Complete,
                Some(3) => Self::Incomplete,
                Some(4) => Self::Conflict,
                _ => Self::Failed,
            },
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Succeeded => "succeeded",
            Self::Incomplete => "incomplete",
            Self::Conflict => "conflict",
            Self::Failed => "failed",
        }
    }

    fn success(self) -> bool {
        matches!(self, Self::Complete | Self::Succeeded)
    }

    fn mark(self) -> Mark {
        match self {
            Self::Complete | Self::Succeeded => Mark::Success,
            Self::Incomplete => Mark::Warning,
            Self::Conflict | Self::Failed => Mark::Failure,
        }
    }

    fn heading(self, phase: Phase) -> &'static str {
        match (phase, self) {
            (Phase::Plan, Self::Complete | Self::Succeeded) => "Plan complete",
            (Phase::Plan, Self::Incomplete) => "Plan incomplete",
            (Phase::Plan, Self::Conflict) => "Plan conflict",
            (Phase::Plan, Self::Failed) => "Plan failed",
            (_, Self::Complete | Self::Succeeded) => "Apply succeeded",
            (_, Self::Incomplete) => "Apply preflight incomplete",
            (_, Self::Conflict) => "Apply conflict",
            (_, Self::Failed) => "Apply failed",
        }
    }
}

pub(super) fn summary(
    out: &mut impl Write,
    ui: Output,
    reports: &[Value],
    apply: bool,
) -> io::Result<()> {
    if reports.len() < 2 {
        return Ok(());
    }
    let title = if apply {
        "Deployment summary"
    } else {
        "Plan summary"
    };
    writeln!(out, "\n  {}", ui.paint(Tone::Title, title))?;
    let host_width = reports
        .iter()
        .map(|report| measure_text_width(&clean(string(&report["host"], "(unknown host)"))))
        .max()
        .unwrap_or_default()
        .max(4);
    let pending_header = if apply { "  PENDING" } else { "" };
    let table = ui.width >= 60 && host_width + 33 + pending_header.len() <= ui.width;
    let changed_label = if apply { "CHANGED" } else { "PLANNED" };
    if table {
        writeln!(
            out,
            "  {:<host_width$}  {:<12}  {changed_label:>7}  {:>6}{pending_header}",
            "HOST", "STATUS", "FAILED"
        )?;
    }
    let mut totals = BTreeMap::new();
    for report in reports {
        let name = clean(string(&report["host"], "(unknown host)"));
        let status = HostStatus::of(report, apply);
        *totals.entry(status).or_insert(0) += 1;
        let changes = items(&report["changes"]);
        let changed = changes
            .iter()
            .filter(|row| {
                matches!(row["change"].as_str(), Some("add" | "update" | "take_over"))
                    && (!apply || row["result"] == "completed")
            })
            .count();
        let failed = changes
            .iter()
            .filter(|row| row["result"] == "failed")
            .count();
        let pending = changes
            .iter()
            .filter(|row| row["result"] == "pending")
            .count();
        let mark = status.mark();
        let text = ui.paint(mark.style().0, status.name());
        if table {
            let padding = host_width.saturating_sub(measure_text_width(&name));
            let status_padding = 10usize.saturating_sub(status.name().len());
            write!(
                out,
                "  {name}{:<padding$}  {} {text}{:<status_padding$}  {changed:>7}  {failed:>6}",
                "",
                mark.paint(ui),
                "",
            )?;
            if apply {
                write!(out, "  {pending:>7}")?;
            }
            writeln!(out)?;
        } else {
            writeln!(out, "    {} {name}  {text}", mark.paint(ui))?;
            let label = changed_label.to_ascii_lowercase();
            let counts = if apply {
                format!("{changed} {label} · {failed} failed · {pending} pending")
            } else {
                format!("{changed} {label} · {failed} failed")
            };
            if 6 + measure_text_width(&counts) <= ui.width {
                writeln!(out, "      {counts}")?;
            } else {
                writeln!(out, "      {changed} {label}\n      {failed} failed")?;
                if apply {
                    writeln!(out, "      {pending} pending")?;
                }
            }
        }
    }
    let totals = totals
        .iter()
        .map(|(status, count)| format!("{count} {}", status.name()))
        .collect::<Vec<_>>();
    writeln!(out)?;
    write_counts(out, ui.width, &totals)
}
