use std::io::{self, Write};
use std::path::PathBuf;

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::build::{ContentOrigin, call_locations};
use dotm::bundle::{BlobData, VerifiedBundle};
use dotm::sync::{Entry, Status};
use serde::Serialize;

use crate::output::{Output, Tone, clean};

use super::Report;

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
        Status::Unchanged => "内容一致",
        Status::Converged => "两端一致，可运行 dotm apply 刷新部署基线",
        Status::Workspace => "工作区已修改，应用前请运行 dotm plan 检查",
        Status::Target => "目标端已修改，可用 dotm sync pull --dry-run 预览",
        Status::Unknown => "无法安全比较，请检查上次部署与文件类型",
        Status::Conflict => "两端均已修改，应用前请手动合并",
        Status::Deleted => "目标端缺失该文件，删除源码前请确认",
        Status::Added => "受管目录树中新增文件，导入前请确认",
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
        source.push_str(&format!(" (调用自 {}:{})", site.path, site.line));
    }
    let mut diff = Vec::new();
    if let Some(content) = &decl.content {
        match &content.origin {
            ContentOrigin::Source { path } => source.push_str(&format!(" (源文件 {path})")),
            ContentOrigin::Template { path } => source.push_str(&format!(" (模板 {path})")),
            ContentOrigin::Literal => {}
        }
        if !entry.hidden
            && let BlobData::Plain { blob } = &content.data
            && let Some(data) = &entry.data
        {
            let before = &bundle.blobs[blob];
            if before.len() > 64 * 1024 || data.len() > 88 * 1024 {
                diff.push("大文件，已省略内容".into());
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
        return vec!["二进制文件，已省略内容".into()];
    };
    if left.contains('\0') || right.contains('\0') {
        return vec!["二进制文件，已省略内容".into()];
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
                output.push("\\ 文件末尾无换行符".into());
            }
        }
        if changed.len() > 24 {
            output.push(format!("{sign} … 其余 {} 行已省略", changed.len() - 24));
        }
    }
    output
}

fn status_badge(status: Status) -> (Tone, &'static str, &'static str) {
    match status {
        Status::Unchanged => (Tone::Muted, "·", "未变更"),
        Status::Target => (Tone::Info, "↓", "目标端已改"),
        Status::Workspace => (Tone::Warn, "↑", "工作区已改"),
        Status::Converged => (Tone::Info, "=", "两端已一致"),
        Status::Conflict => (Tone::Bad, "✗", "双向冲突"),
        Status::Deleted => (Tone::Bad, "-", "目标端缺失"),
        Status::Added => (Tone::Good, "+", "目标端新增"),
        Status::Unknown => (Tone::Warn, "!", "无法比较"),
    }
}

pub(super) fn write(out: &mut impl Write, report: &Report, ui: Output) -> io::Result<()> {
    let host = report.host.as_deref().unwrap_or("(未知主机)");
    let action = if report.command == "sync_pull" {
        if report.dry_run {
            "回拉（演练）"
        } else {
            "回拉"
        }
    } else {
        "差异"
    };
    ui.header(out, host, action)?;
    let mut count = 0;
    for row in &report.entries {
        if row.status == Status::Unchanged {
            continue;
        }
        count += 1;
        let (tone, mark, label) = status_badge(row.status);
        let badge = if row.blocked {
            ui.paint(Tone::Bad, format!("已阻塞 · {label}"))
        } else {
            ui.paint(tone, label)
        };
        writeln!(
            out,
            "  {} {}  {badge}",
            ui.paint(tone, mark),
            clean(&row.path.to_string_lossy()),
        )?;
        writeln!(out, "    {}", ui.paint(Tone::Muted, clean(&row.source)))?;
        writeln!(out, "    {}", clean(&row.message))?;
        for line in &row.diff {
            let line = clean(line);
            let styled = if line.starts_with("+ ") {
                ui.paint(Tone::Good, &line)
            } else if line.starts_with("- ") {
                ui.paint(Tone::Bad, &line)
            } else {
                ui.paint(Tone::Muted, &line)
            };
            writeln!(out, "    {styled}")?;
        }
    }
    if count == 0 {
        writeln!(out, "\n  {} 无内容变更", ui.paint(Tone::Good, "✓"))?;
    } else if report.exit_code == 4 {
        writeln!(
            out,
            "\n  {} {}",
            ui.paint(Tone::Bad, "✗"),
            ui.paint(Tone::Bad, "回拉已阻塞，未修改任何工作区文件")
        )?;
    } else if report.command == "sync_pull" && !report.dry_run {
        writeln!(
            out,
            "\n  {} 请检查 git diff，并在应用前运行 dotm plan",
            ui.paint(Tone::Good, "✓")
        )?;
    }
    if !report.workspace_paths.is_empty() {
        let title = if report.dry_run {
            "拟修改的工作区路径"
        } else {
            "已修改的工作区路径"
        };
        writeln!(out, "\n  {}", ui.paint(Tone::Title, title))?;
        for path in &report.workspace_paths {
            writeln!(out, "    {}", clean(&path.to_string_lossy()))?;
        }
    }
    Ok(())
}
