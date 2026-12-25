use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use console::measure_text_width;
use serde::Deserialize;
use serde_json::Value;

use dotm::build::{FeatureCall, ModuleOrigin, call_locations};
use dotm::target::withdrawal::Resolution;

use crate::output::{HeadingIcon, Output, Tone, clean, pad_left, pad_right};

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
            Self::Plan => "预览",
            Self::Preview => "应用前预览",
            Self::Applied | Self::PreflightFailed => "应用",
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
        if matches!(self, Self::Warning | Self::Failure) {
            ui.paint_bold(tone, mark)
        } else {
            ui.paint(tone, mark)
        }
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

    fn maybe_status(mut self, status: Option<&'static str>) -> Self {
        self.status = status;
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
                            " (调用自 {}:{})",
                            clean(&site.path),
                            site.line
                        ));
                    }
                }
                self.details.push(match attribute {
                    Some(attribute) => format!("{} 源自 {location}", clean(attribute)),
                    None => format!("源自 {location}"),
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

fn section(
    out: &mut impl Write,
    ui: Output,
    icon: HeadingIcon,
    name: &str,
    rows: &[Row],
) -> io::Result<bool> {
    if rows.is_empty() {
        return Ok(false);
    }
    writeln!(
        out,
        "\n  {} {}",
        ui.heading(icon, name),
        ui.paint(Tone::Muted, format!("({})", rows.len())),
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
) -> io::Result<bool> {
    let host_name = string(&report["host"], "(未知主机)");
    ui.header(out, host_name, phase.title())?;
    if phase != Phase::Applied {
        for (key, label) in [("entry", "入口"), ("bundle_sha256", "配置包 SHA-256")] {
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
            HeadingIcon::Package,
            "软件包",
            &packages(&report["packages"], planning, ui.verbose),
        )?;
    }
    work |= section(
        out,
        ui,
        HeadingIcon::Account,
        "账号",
        &accounts(report, planning, ui.verbose),
    )?;
    let disks_managed = report["disks"].is_object();
    work |= section(
        out,
        ui,
        HeadingIcon::Resource,
        "资源",
        &resources(changes, planning, ui.verbose, disks_managed),
    )?;
    if disks_managed {
        work |= section(
            out,
            ui,
            HeadingIcon::Disk,
            "磁盘",
            &disks(&report["disks"], phase, status.success()),
        )?;
    }
    work |= section(
        out,
        ui,
        HeadingIcon::Service,
        "服务",
        &services(report, planning, ui.verbose),
    )?;
    if planning {
        work |= section(
            out,
            ui,
            HeadingIcon::Environment,
            "环境",
            &environment(report, ui.verbose),
        )?;
    }
    work |= section(
        out,
        ui,
        HeadingIcon::Action,
        "动作",
        &actions(report, ui.verbose),
    )?;
    work |= section(
        out,
        ui,
        HeadingIcon::Attention,
        "注意",
        &attention(report, planning, ui.verbose),
    )?;

    let errors = items(&report["errors"]);
    let incomplete_reasons = items(&report["incomplete_reasons"]);
    let issue_count = errors.len() + incomplete_reasons.len();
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
        "无变更"
    } else if phase == Phase::Preview && status.success() {
        "准备应用"
    } else {
        status.heading(phase)
    };
    let mut counts = match phase {
        Phase::Plan | Phase::Preview => plan_counts(changes),
        Phase::Applied => result_counts(changes),
        Phase::PreflightFailed => Vec::new(),
    };
    if unchanged != 0 && phase != Phase::Applied {
        counts.push(format!("未变更 {unchanged}"));
    }
    let candidates = items(&report["delete_candidates"]).len();
    if planning && candidates != 0 {
        counts.push(format!("删除候选 {candidates}"));
    }
    write_status_line(out, ui, mark, title, &counts)?;
    for item in errors {
        write_issue(out, ui, Mark::Failure, item, host_name)?;
    }
    for item in incomplete_reasons {
        write_issue(out, ui, Mark::Warning, item, host_name)?;
    }
    Ok(work)
}

fn write_status_line(
    out: &mut impl Write,
    ui: Output,
    mark: Mark,
    title: &str,
    counts: &[String],
) -> io::Result<()> {
    let summary = counts.join(" · ");
    let inline = !counts.is_empty()
        && 7 + measure_text_width(title) + measure_text_width(&summary) <= ui.width;
    if inline {
        writeln!(
            out,
            "\n  {} {}  {}",
            mark.paint(ui),
            ui.paint_bold(mark.style().0, title),
            ui.paint(Tone::Muted, summary),
        )
    } else {
        writeln!(
            out,
            "\n  {} {}",
            mark.paint(ui),
            ui.paint_bold(mark.style().0, title)
        )?;
        write_counts(out, ui.width, counts)
    }
}

fn write_issue(
    out: &mut impl Write,
    ui: Output,
    mark: Mark,
    item: &Value,
    host_name: &str,
) -> io::Result<()> {
    let raw = item["message"].as_str().or_else(|| item.as_str());
    let Some(raw) = raw else {
        return Ok(());
    };
    let prefix = format!("host {host_name:?}: ");
    let trimmed = raw.strip_prefix(&prefix).unwrap_or(raw);
    let mut lines = trimmed.lines();
    let Some(first) = lines.next() else {
        return Ok(());
    };
    writeln!(
        out,
        "    {} {}",
        mark.paint(ui),
        ui.paint(mark.style().0, clean(first))
    )?;
    if ui.verbose {
        for line in lines {
            if !line.trim().is_empty() {
                writeln!(out, "      {}", ui.paint(Tone::Muted, clean(line.trim())))?;
            }
        }
    }
    Ok(())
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

fn plan_counts(changes: &[Value]) -> Vec<String> {
    [
        ("add", "新增"),
        ("update", "更新"),
        ("take_over", "接管"),
        ("management_unknown", "管理状态未知"),
    ]
    .into_iter()
    .filter_map(|(change, label)| {
        let count = changes.iter().filter(|row| row["change"] == change).count();
        (count != 0).then(|| format!("{label} {count}"))
    })
    .collect()
}

fn result_counts(changes: &[Value]) -> Vec<String> {
    [
        ("completed", "完成"),
        ("failed", "失败"),
        ("pending", "未执行"),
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
        (count != 0).then(|| format!("{label} {count}"))
    })
    .collect()
}

fn packages(report: &Value, planning: bool, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let mark = if planning { Mark::Add } else { Mark::Success };
    for (key, label) in [
        ("archlinuxcn", Some("Arch Linux CN")),
        ("official", None),
        ("aur", Some("AUR")),
    ] {
        let mut first = true;
        for entry in items(&report[key]).iter().filter_map(Value::as_str) {
            let mut row = Row::new(mark, clean(entry)).maybe_status(label);
            if planning && key == "archlinuxcn" && first {
                row.details
                    .push("应用 pacman 配置并同步 archlinuxcn 后安装".to_owned());
            }
            if planning && key == "aur" && first {
                let user = clean(string(&report["aur_user"], "(不可用)"));
                row.details.push(format!("由 {user} 通过 paru 安装"));
                if verbose && report["aur_authorization"] == "checked_at_install" {
                    row.details
                        .push("安装时由 sudo 逐条校验实际 pacman 命令".to_owned());
                }
            }
            rows.push(row);
            first = false;
        }
    }
    rows
}

fn resources(changes: &[Value], planning: bool, verbose: bool, disks_managed: bool) -> Vec<Row> {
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
                    "add" => (Mark::Add, None),
                    "update" => (Mark::Update, None),
                    "take_over" => (Mark::Adopt, Some("接管")),
                    "unchanged" => (Mark::Unchanged, None),
                    _ => (Mark::Warning, Some("管理状态未知")),
                }
            } else {
                match (change["result"].as_str(), operation) {
                    (Some("failed"), _) => (Mark::Failure, Some("失败")),
                    (Some("completed"), "unchanged") => (Mark::Unchanged, None),
                    (Some("completed"), "add") => (Mark::Success, Some("已创建")),
                    (Some("completed"), "update") => (Mark::Success, Some("已更新")),
                    (Some("completed"), "take_over") => (Mark::Success, Some("已接管")),
                    (Some("completed"), _) => (Mark::Success, Some("已完成")),
                    (Some("pending"), _) => (Mark::Pending, Some("未执行")),
                    (_, _) if backup.is_string() => (Mark::Warning, Some("已记录备份")),
                    _ => return None,
                }
            };
            let deferred = planning && change["package_config_attributes_deferred"] == true;
            if !verbose && mark == Mark::Unchanged && backup.is_null() && !deferred {
                return None;
            }
            let mut row = Row::new(mark, path).maybe_status(status);
            if deferred {
                row.details.push("安装软件包后确定配置文件权限".to_owned());
            }
            let attributes_source = match change["package_config_attributes_source"].as_str() {
                Some("file") => Some("配置文件权限基线取自接管前的文件"),
                Some("package") => Some("配置文件权限基线取自软件包生成的默认配置"),
                Some("service") => Some("配置文件权限基线根据服务身份推导"),
                Some("explicit") => Some("配置文件权限取自显式声明"),
                _ => None,
            };
            if let Some(source) = attributes_source {
                row.details.push(source.to_owned());
            }
            if planning && change["overwrites_local_changes"] == true {
                row.details.push(
                    "警告: 将覆盖本地修改（可用 dotm sync diff 查看或 dotm sync pull 同步）".into(),
                );
            }
            if let Some(path) = backup.as_str() {
                let encrypted = change["encrypted_backup"] == true;
                let label = match (planning, encrypted) {
                    (true, true) if change["conditional_backup"] == true => {
                        "若软件包创建默认配置则加密备份至"
                    }
                    (true, false) if change["conditional_backup"] == true => {
                        "若软件包创建默认配置则备份至"
                    }
                    (true, true) if change["save_original"] == true => "接管时加密保存原件至",
                    (true, false) if change["save_original"] == true => "接管时保存原件至",
                    (true, true) => "替换前加密备份至",
                    (true, false) => "替换前备份至",
                    (false, true) => "已加密备份至",
                    (false, false) => "已备份至",
                };
                row.details.push(format!("{label} {}", clean(path)));
            } else if planning && change["save_original"] == true {
                row.details.push("将记录接管前不存在".into());
            }
            if planning {
                for diff in items(&change["diff"]) {
                    if let Some(attribute) = diff["attribute"].as_str() {
                        if attribute == "content"
                            && disks_managed
                            && change["path"] == dotm::target::DISKS_FSTAB_PATH
                        {
                            row.details
                                .extend(fstab_differences(&diff["before"], &diff["after"]));
                        } else {
                            row.details.push(resource_difference(
                                attribute,
                                &diff["before"],
                                &diff["after"],
                                verbose,
                            ));
                        }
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

fn fstab_differences(before: &Value, after: &Value) -> Vec<String> {
    // Show the lines that differ while retaining the order within each version.
    let before = before.as_str().unwrap_or_default();
    let after = after.as_str().unwrap_or_default();
    let lines = |old: &str, new: &str, prefix: char| {
        let mut remaining = std::collections::BTreeMap::new();
        for line in old.lines() {
            *remaining.entry(line).or_insert(0usize) += 1;
        }
        new.lines()
            .filter_map(|line| {
                if let Some(count) = remaining.get_mut(line)
                    && *count > 0
                {
                    *count -= 1;
                    None
                } else {
                    Some(format!("{prefix} {}", clean(line)))
                }
            })
            .collect::<Vec<_>>()
    };
    let mut diff = lines(after, before, '-');
    diff.extend(lines(before, after, '+'));
    if diff.is_empty() {
        diff.push("挂载条目顺序或换行已变更".into());
    }
    diff
}

fn disks(disk: &Value, phase: Phase, succeeded: bool) -> Vec<Row> {
    let applied = phase == Phase::Applied && succeeded;
    let mut rows = Vec::new();
    for activation in items(&disk["activations"]) {
        let unit = clean(string(&activation["unit"], ""));
        let title = match activation["mountpoint"].as_str() {
            Some(path) if applied => format!("已核验挂载 {}", clean(path)),
            Some(path) => format!("自动挂载 {}", clean(path)),
            None if applied => format!("已核验交换区 {unit}"),
            None => format!("启用交换区 {unit}"),
        };
        let mut row = Row::new(
            if applied {
                Mark::Success
            } else {
                Mark::Pending
            },
            title,
        );
        if !applied && activation["create_directory"] == true {
            row.details.push("创建挂载目录".into());
        }
        rows.push(row);
    }
    let remount_results = items(&disk["remount_results"]);
    let mut handled_remounts = BTreeSet::new();
    if phase == Phase::Applied {
        for result in remount_results {
            let Some(mountpoint) = result["mountpoint"].as_str() else {
                continue;
            };
            handled_remounts.insert(mountpoint);
            let label = clean(mountpoint);
            let mut row = match result["status"].as_str() {
                Some("remounted") => Row::new(Mark::Success, format!("已重新挂载 {label}")),
                Some("skipped") => {
                    let mut row = Row::new(Mark::Warning, format!("待重新挂载 {label}"));
                    row.details
                        .push("已保存 /etc/fstab，运行中的挂载仍使用旧选项".into());
                    row
                }
                Some("failed") => {
                    let mut row = Row::new(Mark::Failure, format!("重新挂载失败 {label}"));
                    if let Some(error) = result["error"].as_str() {
                        row.details.push(clean(error));
                    }
                    row
                }
                _ => continue,
            };
            if let Some(candidate) = items(&disk["remounts"])
                .iter()
                .find(|item| item["mountpoint"].as_str() == Some(mountpoint))
            {
                let before = format_option_list(&candidate["before"]);
                let after = format_option_list(&candidate["after"]);
                row.details.push(format!("{before} → {after}"));
            }
            rows.push(row);
        }
    } else {
        for candidate in items(&disk["remounts"]) {
            let Some(mountpoint) = candidate["mountpoint"].as_str() else {
                continue;
            };
            handled_remounts.insert(mountpoint);
            let mut row = Row::new(Mark::Update, format!("重新挂载 {}", clean(mountpoint)));
            let before = format_option_list(&candidate["before"]);
            let after = format_option_list(&candidate["after"]);
            row.details.push(format!("{before} → {after}"));
            rows.push(row);
        }
    }
    for directory in items(&disk["directories"]) {
        let path = clean(string(&directory["path"], ""));
        let (mark, title) = match directory["status"].as_str() {
            Some("applied") => (Mark::Success, format!("已配置磁盘目录 {path}")),
            Some("mount_pending") => (Mark::Pending, format!("挂载后检查磁盘目录 {path}")),
            Some("remount_pending") => (
                Mark::Pending,
                format!("重新挂载为可写后配置磁盘目录 {path}"),
            ),
            Some("identity_pending") => (Mark::Pending, format!("账号就绪后检查磁盘目录 {path}")),
            Some("first_boot_pending") => (Mark::Pending, format!("首次启动后配置磁盘目录 {path}")),
            _ => (Mark::Update, format!("配置磁盘目录 {path}")),
        };
        let mut row = Row::new(mark, title);
        for diff in items(&directory["diff"]) {
            if let Some(attribute) = diff["attribute"].as_str() {
                row.details.push(resource_difference(
                    attribute,
                    &diff["before"],
                    &diff["after"],
                    false,
                ));
            }
        }
        if mark == Mark::Pending {
            for attribute in ["mode", "owner", "group"] {
                if !directory[attribute].is_null() {
                    row.details.push(resource_difference(
                        attribute,
                        &Value::Null,
                        &directory[attribute],
                        false,
                    ));
                }
            }
        }
        rows.push(row);
    }
    for (key, label) in [("kept", "保留系统盘条目"), ("removed", "移除受管条目")] {
        for entry in items(&disk[key]).iter().filter_map(Value::as_str) {
            rows.push(Row::new(Mark::Update, format!("{label} {}", clean(entry))));
        }
    }
    for notice in items(&disk["notices"]).iter().filter_map(Value::as_str) {
        if let Some(mountpoint) = notice
            .strip_suffix(" is already mounted; changed options take effect on remount or reboot")
            && handled_remounts.contains(mountpoint)
        {
            continue;
        }
        rows.push(Row::new(Mark::Warning, clean(notice)));
    }
    rows
}

fn format_option_list(value: &Value) -> String {
    let options: Vec<_> = items(value).iter().filter_map(Value::as_str).collect();
    if options.is_empty() {
        "defaults".to_owned()
    } else {
        clean(&options.join(", "))
    }
}

fn resource_difference(attribute: &str, before: &Value, after: &Value, verbose: bool) -> String {
    if attribute == "content" && (before == "redacted" || after == "redacted") {
        return "内容: 已变更（已脱敏）".to_owned();
    }
    if attribute == "content" && !verbose {
        return "内容: 已变更".to_owned();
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
                (true, _) => (Mark::Add, "新建"),
                (false, true) => (Mark::Update, "更新"),
                (false, false) => (Mark::Unchanged, "复用"),
            };
            let mut row = Row::new(mark, format!("账号 {name}: {label}"));
            if let Some(group_create) = group {
                let status = if group_create { "新建" } else { "复用" };
                row.details.push(format!("主组 {name}: {status}"));
            }
            account_attributes(&mut row, account, create, false, verbose);
            if let Some(after) = linger["after"].as_bool()
                && (verbose || create || linger_changed)
            {
                row.details.push(match linger["before"].as_bool() {
                    Some(before) => format!("linger: {before} → {after}"),
                    None => format!("创建后 linger: {after}"),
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
                ("creation_result", "已新建", "新建失败"),
                ("update_result", "已更新", "更新失败"),
            ] {
                match account[key].as_str() {
                    Some("completed") => {
                        let mut row = Row::new(Mark::Success, format!("账号 {name}: {success}"));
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
                    Some("failed") => {
                        rows.push(Row::new(Mark::Failure, format!("账号 {name}: {failure}")))
                    }
                    _ => {}
                }
            }
            match linger["result"].as_str() {
                Some("completed") => {
                    if let Some(after) = linger["after"].as_bool() {
                        rows.push(Row::new(
                            Mark::Success,
                            format!("账号 {name}: 已设 linger 为 {after}"),
                        ));
                    }
                }
                Some("failed") => rows.push(Row::new(
                    Mark::Failure,
                    format!("账号 {name}: 设置 linger 失败"),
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
            (true, _, "set") => (Mark::Update, "设置"),
            (true, _, "restore") => (Mark::Update, "恢复"),
            (true, _, "release") => (Mark::Adopt, "释放"),
            (true, _, _) if verbose => (Mark::Unchanged, "未变更"),
            (false, Some("failed"), _) => (Mark::Failure, "失败"),
            (false, Some("completed"), "set") => (Mark::Success, "已设置"),
            (false, Some("completed"), "restore") => (Mark::Success, "已恢复"),
            (false, Some("completed"), "release") => (Mark::Success, "已释放"),
            (false, Some("completed"), _) if verbose => (Mark::Unchanged, "未变更"),
            _ => continue,
        };
        let mut row = Row::new(mark, format!("账号 {} 登录 shell", clean(name))).status(label);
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
            "（创建后）"
        } else {
            ""
        };
        if attribute == "password" {
            let status = if needs_change { "更新" } else { "未变更" };
            row.details
                .push(format!("密码{suffix}: {status}（已脱敏）"));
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

fn format_scoped(name: &str, account: &Value, verbose: bool) -> String {
    let name = clean(name);
    match account.as_str() {
        Some(account) if account != "system" => format!("{name} ({})", clean(account)),
        _ if verbose => format!("{name} (system)"),
        _ => name,
    }
}

fn services(report: &Value, planning: bool, verbose: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let succeeded = report["status"] == "succeeded";
    for unit in items(&report["systemd_units"]) {
        let Some(name) = unit["name"].as_str() else {
            continue;
        };
        let mut row = Row::new(
            Mark::Unchanged,
            format_scoped(name, &unit["account"], verbose),
        );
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
                (_, Some("skipped_offline")) => (Mark::Warning, "（跳过，管理器离线）"),
                (_, Some("skipped_install")) => (Mark::Warning, "（安装阶段跳过）"),
                (_, Some("on_boot")) => (Mark::Action, "（重启后生效）"),
                (_, Some("failed")) => (Mark::Failure, "（失败）"),
                (false, Some("succeeded")) => (Mark::Success, "（已完成）"),
                (false, _) if succeeded && changed && attribute == "enabled" => {
                    (Mark::Success, "（已完成）")
                }
                (true, _) if changed => (Mark::Update, ""),
                (_, _) if verbose && !changed => (Mark::Unchanged, ""),
                _ => continue,
            };
            let before = before.map_or("未知", |value| if value { "true" } else { "false" });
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
        let entry = clean(string(&environment["entry"], "下次 env exec 或用户动作"));
        let path = string(&environment["path"], "(未知路径)");
        let mut row = Row::new(
            Mark::Unchanged,
            format_scoped(path, &environment["account"], verbose),
        );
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
                    .push(format!("{}: {}（已声明）", clean(name), literal(after)));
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
            row.details.insert(0, format!("生效于 {entry}"));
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
            "pending" => (Mark::Action, Some("待执行")),
            "failed" => (Mark::Failure, Some("失败")),
            "unknown" => (Mark::Warning, Some("结果未知")),
            "succeeded" => (Mark::Success, None),
            "skipped_offline" => (Mark::Warning, Some("跳过（管理器离线）")),
            "skipped_install" => (Mark::Warning, Some("跳过（安装阶段）")),
            "already_succeeded" if verbose => (Mark::Unchanged, Some("已执行")),
            "already_succeeded" => continue,
            _ => (Mark::Warning, Some("状态未知")),
        };
        let mut row =
            Row::new(mark, format_scoped(name, &action["account"], verbose)).maybe_status(label);
        row.details.extend(
            items(&action["paths"])
                .iter()
                .filter_map(Value::as_str)
                .map(clean),
        );
        if verbose {
            if let Some(timeout) = action["timeout"].as_u64() {
                row.details.push(format!("超时: {timeout}s"));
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
            let host = clean(string(&report["host"], "(未知主机)"));
            rows.push(Row::new(
                Mark::Warning,
                format!("首次应用将把本机绑定到 {host}"),
            ));
        }
        for dependency in items(&report["deferred_resources"]) {
            let path = clean(string(&dependency["path"], "(未知路径)"));
            let attribute = clean(string(&dependency["attribute"], "属性"));
            let name = clean(string(&dependency["account"], "(未知账号)"));
            let mut row = Row::new(Mark::Warning, path).status("延迟");
            row.details
                .push(format!("将在创建账号 {name} 后解析 {attribute}"));
            if verbose {
                row.sources(None, &dependency["sources"]);
            }
            rows.push(row);
        }
        for candidate in items(&report["delete_candidates"]) {
            let Some(path) = candidate["path"].as_str() else {
                continue;
            };
            let mut row = Row::new(Mark::Warning, clean(path)).status("删除候选");
            match candidate["locally_modified"].as_bool() {
                Some(true) => row.details.push("本地已修改".into()),
                Some(false) => {}
                None => row.details.push("原有文件状态未知".into()),
            }
            if candidate["pending"] == true {
                row.details.push("待决定".into());
            }
            let original = &candidate["original"];
            if let Some(reason) = original["unavailable"].as_str() {
                row.details.push(format!("无法恢复原件：{}", clean(reason)));
            } else if original["kind"].is_string() {
                row.details.push("可恢复接管前的原件".into());
            } else if original.is_object() {
                row.details.push("接管前不存在".into());
            } else {
                row.details.push("没有可恢复的原件记录".into());
            }
            rows.push(row);
        }
        for path in items(&report["automatic_withdrawals"])
            .iter()
            .filter_map(Value::as_str)
        {
            rows.push(Row::new(Mark::Delete, clean(path)).status("将自动撤回"));
        }
        for environment in items(&report["environment"]) {
            for notice in items(&environment["overrides"]) {
                if let (Some(name), Some(path)) = (notice["name"].as_str(), notice["path"].as_str())
                {
                    let mut row = Row::new(
                        Mark::Notice,
                        format!("{} 可能被 {} 覆盖", clean(name), clean(path)),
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
                    let (mark, status) = match result {
                        Resolution::Deleted => (Mark::Delete, "已删除"),
                        Resolution::Restored => (Mark::Success, "已恢复原件，请核验配置和服务"),
                        Resolution::Kept => (Mark::Success, "已保留"),
                        Resolution::Deferred => (Mark::Warning, "已延后"),
                        Resolution::SkippedChanged => (Mark::Warning, "已跳过（本地已修改）"),
                        Resolution::Failed => (Mark::Failure, "撤回失败"),
                    };
                    let mut row = Row::new(mark, clean(path)).status(status);
                    if matches!(result, Resolution::Kept | Resolution::Deleted)
                        && let Some(location) = items(&report["delete_candidates"])
                            .iter()
                            .find(|candidate| {
                                candidate["path"].as_str() == Some(path)
                                    && candidate["original"]["kind"].is_string()
                            })
                            .and_then(|candidate| candidate["original"]["location"].as_str())
                    {
                        row.details.push(format!("原件归档于 {}", clean(location)));
                    }
                    rows.push(row);
                }
            }
        }
        // Older targets may omit a resolution for a candidate whose deletion
        // still needs the operator's decision.
        for candidate in items(&report["delete_candidates"]) {
            if let Some(path) = candidate["path"].as_str()
                && !withdrawals.is_some_and(|withdrawals| withdrawals.contains_key(path))
            {
                rows.push(Row::new(Mark::Warning, clean(path)).status("删除候选"));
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
            Self::Complete => "完成",
            Self::Succeeded => "成功",
            Self::Incomplete => "不完整",
            Self::Conflict => "冲突",
            Self::Failed => "失败",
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
            (Phase::Plan, Self::Complete | Self::Succeeded) => "预览完成",
            (Phase::Plan, Self::Incomplete) => "预览不完整",
            (Phase::Plan, Self::Conflict) => "预览冲突",
            (Phase::Plan, Self::Failed) => "预览失败",
            (_, Self::Complete | Self::Succeeded) => "应用成功",
            (_, Self::Incomplete) => "应用预检不完整",
            (_, Self::Conflict) => "应用冲突",
            (_, Self::Failed) => "应用失败",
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
        "部署汇总"
    } else {
        "预览汇总"
    };
    writeln!(out, "\n  {}", ui.heading(HeadingIcon::Summary, title))?;
    let host_width = reports
        .iter()
        .map(|report| measure_text_width(&clean(string(&report["host"], "(未知主机)"))))
        .max()
        .unwrap_or_default()
        .max(4);
    let status_col_width = 8;
    let pending_header = if apply { "  未执行" } else { "" };
    let table = ui.width >= 60 && host_width + 26 + measure_text_width(pending_header) <= ui.width;
    let changed_label = if apply { "已变更" } else { "计划" };
    if table {
        let header = format!(
            "{}  {}  {}  {}{pending_header}",
            pad_right("主机", host_width),
            pad_right("状态", status_col_width),
            pad_left(changed_label, 6),
            pad_left("失败", 4),
        );
        writeln!(out, "  {}", ui.paint(Tone::Muted, header))?;
    }
    let mut totals = BTreeMap::new();
    for report in reports {
        let name = clean(string(&report["host"], "(未知主机)"));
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
            let status_padding =
                status_col_width.saturating_sub(2 + measure_text_width(status.name()));
            write!(
                out,
                "  {}  {} {text}{:status_padding$}  {:>6}  {:>4}",
                pad_right(&name, host_width),
                mark.paint(ui),
                "",
                changed,
                failed,
            )?;
            if apply {
                write!(out, "  {:>6}", pending)?;
            }
            writeln!(out)?;
        } else {
            writeln!(out, "    {} {name}  {text}", mark.paint(ui))?;
            let counts = if apply {
                format!("{changed_label} {changed} · 失败 {failed} · 未执行 {pending}")
            } else {
                format!("{changed_label} {changed} · 失败 {failed}")
            };
            if 6 + measure_text_width(&counts) <= ui.width {
                writeln!(out, "      {counts}")?;
            } else {
                writeln!(out, "      {changed_label} {changed}\n      失败 {failed}")?;
                if apply {
                    writeln!(out, "      未执行 {pending}")?;
                }
            }
        }
    }
    let totals = totals
        .iter()
        .map(|(status, count)| format!("{} {count}", status.name()))
        .collect::<Vec<_>>();
    write_counts(out, ui.width, &totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_config_reports_attribute_sources_for_visible_rows() {
        for (source, detail) in [
            ("file", "配置文件权限基线取自接管前的文件"),
            ("package", "配置文件权限基线取自软件包生成的默认配置"),
            ("service", "配置文件权限基线根据服务身份推导"),
            ("explicit", "配置文件权限取自显式声明"),
        ] {
            let changes = [serde_json::json!({
                "path": "/etc/native.conf",
                "change": "unchanged",
                "result": "completed",
                "package_config_attributes_source": source
            })];
            assert!(resources(&changes, true, false, false).is_empty());
            assert_eq!(resources(&changes, true, true, false)[0].details, [detail]);
            assert_eq!(resources(&changes, false, true, false)[0].details, [detail]);
        }
    }

    #[test]
    fn encrypted_package_default_backup_stays_conditional_in_preview() {
        let changes = [serde_json::json!({
            "path": "/etc/native.conf",
            "change": "add",
            "backup_path": "/etc/.native.conf.bak",
            "conditional_backup": true,
            "encrypted_backup": true,
            "package_config_attributes_deferred": true,
        })];
        assert_eq!(
            resources(&changes, true, false, false)[0].details,
            [
                "安装软件包后确定配置文件权限",
                "若软件包创建默认配置则加密备份至 /etc/.native.conf.bak",
            ]
        );
    }

    #[test]
    fn fstab_preview_shows_changed_rows_and_keeps_external_comments_out_of_the_diff() {
        let before = serde_json::json!("# local comment\nUUID=123 /data ext4 defaults 0 2\n");
        let after = serde_json::json!("# local comment\nUUID=123 /data ext4 noatime 0 2\n");
        assert_eq!(
            fstab_differences(&before, &after),
            [
                "- UUID=123 /data ext4 defaults 0 2",
                "+ UUID=123 /data ext4 noatime 0 2",
            ],
        );
    }

    #[test]
    fn disks_renders_remount_preview_and_results_without_duplicate_notice() {
        let report = serde_json::json!({
            "remounts": [{
                "entry_key": "/data",
                "mountpoint": "/data",
                "before": [],
                "after": ["compress=zstd:3"],
            }],
            "notices": [
                "/data is already mounted; changed options take effect on remount or reboot"
            ],
        });
        let preview = disks(&report, Phase::Preview, true);
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].title, "重新挂载 /data");
        assert_eq!(preview[0].details, ["defaults → compress=zstd:3"]);

        let mut applied = report.clone();
        applied["remount_results"] = serde_json::json!([{
            "mountpoint": "/data",
            "status": "skipped",
        }]);
        let skipped = disks(&applied, Phase::Applied, true);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].title, "待重新挂载 /data");
        assert_eq!(
            skipped[0].details,
            [
                "已保存 /etc/fstab，运行中的挂载仍使用旧选项",
                "defaults → compress=zstd:3"
            ]
        );

        applied["remount_results"] = serde_json::json!([{
            "mountpoint": "/data",
            "status": "failed",
            "error": "permission denied",
        }]);
        let failed = disks(&applied, Phase::Applied, false);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].title, "重新挂载失败 /data");
        assert_eq!(
            failed[0].details,
            ["permission denied", "defaults → compress=zstd:3"]
        );
    }
}
