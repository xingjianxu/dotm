use std::io::{self, Write};
use std::path::PathBuf;

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::build::{ContentOrigin, call_locations};
use dotm::bundle::{BlobData, VerifiedBundle};
use dotm::sync::{Entry, Status};
use serde::Serialize;

use super::{Report, clean};

#[derive(Serialize)]
pub(super) struct Row {
    path: PathBuf,
    status: Status,
    source: String,
    message: String,
    pub(super) blocked: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diff: Vec<String>,
}

pub(super) fn advice(status: Status) -> &'static str {
    match status {
        Status::Unchanged => "contents match",
        Status::Converged => "both sides match. Apply to refresh the deployment baseline",
        Status::Workspace => "workspace changed. Review dotm plan before applying",
        Status::Target => "target changed. Preview with dotm pull --dry-run",
        Status::Unknown => "no safe comparison. Check the last deployment and file type",
        Status::Conflict => "both sides changed. Reconcile manually before applying",
        Status::Deleted => "missing on target. Review before removing from the source tree",
        Status::Added => "new target file in a managed tree. Review before importing",
    }
}

pub(super) fn row(
    bundle: &VerifiedBundle,
    entry: &Entry,
    (message, blocked): (String, bool),
) -> Row {
    let decl = &bundle.manifest.declarations[entry.declaration];
    let mut source = format!("{}:{}", decl.source.path, decl.source.line);
    for site in call_locations(&decl.feature_calls, decl.module_origin.as_deref()) {
        source.push_str(&format!(" (called at {}:{})", site.path, site.line));
    }
    let mut diff = Vec::new();
    if let Some(content) = &decl.content {
        match &content.origin {
            ContentOrigin::Source { path } => source.push_str(&format!(" (source {path})")),
            ContentOrigin::Template { path } => source.push_str(&format!(" (template {path})")),
            ContentOrigin::Literal => {}
        }
        if !entry.hidden
            && let BlobData::Plain { blob } = &content.data
            && let Some(data) = &entry.data
        {
            let before = &bundle.blobs[blob];
            if before.len() > 64 * 1024 || data.len() > 88 * 1024 {
                diff.push("Large file, content omitted".into());
            } else if let Ok(after) = STANDARD.decode(data) {
                diff = changes(before, &after);
            }
        }
    }
    Row {
        path: entry.path.clone(),
        status: entry.status,
        source,
        message: if message.is_empty() {
            advice(entry.status).into()
        } else {
            message
        },
        blocked,
        diff,
    }
}

// Show one bounded change hunk in the direction of pull. Retain line endings
// during comparison so a final newline change is visible.
fn changes(before: &[u8], after: &[u8]) -> Vec<String> {
    let (Ok(left), Ok(right)) = (std::str::from_utf8(before), std::str::from_utf8(after)) else {
        return vec!["Binary file, content omitted".into()];
    };
    if left.contains('\0') || right.contains('\0') {
        return vec!["Binary file, content omitted".into()];
    }
    let left: Vec<_> = left.split_inclusive('\n').collect();
    let right: Vec<_> = right.split_inclusive('\n').collect();
    let start = left.iter().zip(&right).take_while(|(a, b)| a == b).count();
    let end = left[start..]
        .iter()
        .rev()
        .zip(right[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut output = Vec::new();
    for (sign, lines) in [("-", left), ("+", right)] {
        let changed = &lines[start..lines.len() - end];
        for line in changed.iter().take(24) {
            let mut text = format!("{sign} {}", line.trim_end_matches('\n'));
            if text.len() > 512 {
                text.truncate(text.floor_char_boundary(512));
                text.push('…');
            }
            output.push(text);
            if !line.ends_with('\n') {
                output.push("\\ No newline at end of file".into());
            }
        }
        if changed.len() > 24 {
            output.push(format!("{sign} … {} more lines", changed.len() - 24));
        }
    }
    output
}

pub(super) fn write(out: &mut impl Write, report: &Report) -> io::Result<()> {
    let host = clean(report.host.as_deref().unwrap_or_default());
    let preview = if report.dry_run { " (dry run)" } else { "" };
    writeln!(out, "{host}  {}{preview}", report.command)?;
    let mut count = 0;
    for row in &report.entries {
        if row.status == Status::Unchanged {
            continue;
        }
        count += 1;
        let status = format!("{:?}", row.status).to_lowercase();
        let flag = if row.blocked { "blocked: " } else { "" };
        writeln!(
            out,
            "  {flag}{status}  {}",
            clean(&row.path.to_string_lossy())
        )?;
        writeln!(out, "    {}", clean(&row.source))?;
        writeln!(out, "    {}", clean(&row.message))?;
        for line in &row.diff {
            writeln!(out, "    {}", clean(line))?;
        }
    }
    if count == 0 {
        writeln!(out, "  No content changes")?;
    } else if report.exit_code == 4 {
        writeln!(out, "  Pull blocked. No workspace files changed")?;
    } else if report.command == "pull" && !report.dry_run {
        writeln!(out, "  Review git diff and dotm plan before applying")?;
    }
    Ok(())
}
