use std::collections::{BTreeMap, BTreeSet};
use std::io;

use super::{Entry, EntryKind, ManagedEntry, invalid};

const BEGIN: &str = "# BEGIN dotm managed disks";
const END: &str = "# END dotm managed disks";

pub(super) struct OptionChange {
    pub(super) entry_key: String,
    pub(super) mountpoint: String,
    pub(super) before: Vec<String>,
    pub(super) after: Vec<String>,
}

pub(super) struct IdentityChange {
    pub(super) mountpoint: String,
    pub(super) reasons: Vec<&'static str>,
}

pub(super) struct Merge {
    pub(super) contents: String,
    pub(super) entries: Vec<ManagedEntry>,
    pub(super) removed: Vec<String>,
    pub(super) released: Vec<String>,
    pub(super) option_changes: Vec<OptionChange>,
    pub(super) identity_changes: Vec<IdentityChange>,
    pub(super) sources: Vec<String>,
    pub(super) external_mountpoints: Vec<String>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Region {
    External,
    Begin,
    Owned,
    End,
}

struct Line<'a> {
    raw: &'a str,
    region: Region,
    row: Option<Row>,
}

#[derive(Debug)]
struct Row {
    source: String,
    target: String,
    fs: String,
    options: Vec<String>,
    dump: u32,
    pass: u32,
}

impl Row {
    fn root_mount(&self) -> bool {
        self.target == "/" && self.fs != "swap"
    }

    fn key(&self) -> Option<String> {
        if self.fs != "swap" {
            return Some(self.target.clone());
        }
        for (prefix, key) in [("UUID=", "swap:"), ("PARTUUID=", "swap-partuuid:")] {
            if let Some(id) = self.source.strip_prefix(prefix) {
                return Some(format!("{key}{}", unquote(id).to_ascii_lowercase()));
            }
        }
        None
    }

    fn matches_target(&self, entry: &Entry) -> bool {
        match entry.managed.kind {
            EntryKind::Mount => self.fs != "swap" && self.target == entry.target,
            EntryKind::Swap => self.fs == "swap" && self.matches_source(entry),
        }
    }

    fn matches_source(&self, entry: &Entry) -> bool {
        let device = &entry.device;
        if self.source == device.path {
            return true;
        }
        let tags = [
            ("UUID", Some(device.uuid.as_str()), true),
            ("PARTUUID", device.partuuid.as_deref(), true),
            ("LABEL", device.label.as_deref(), false),
            ("PARTLABEL", device.partlabel.as_deref(), false),
        ];
        tags.into_iter().any(|(tag, value, insensitive)| {
            let Some(value) = value.filter(|value| !value.is_empty()) else {
                return false;
            };
            let alias = format!("/dev/disk/by-{}/", tag.to_ascii_lowercase());
            self.source
                .strip_prefix(&format!("{tag}="))
                .map(unquote)
                .or_else(|| self.source.strip_prefix(&alias))
                .is_some_and(|candidate| {
                    if insensitive {
                        value.eq_ignore_ascii_case(candidate)
                    } else {
                        value == candidate
                    }
                })
        })
    }

    fn matches_stable_source(&self, entry: &Entry) -> bool {
        ["UUID=", "PARTUUID="]
            .into_iter()
            .any(|prefix| self.source.starts_with(prefix))
            && self.matches_source(entry)
    }

    fn equivalent(&self, entry: &Entry) -> bool {
        self.fs == entry.device.fs
            && self.matches_stable_source(entry)
            && self.dump == 0
            && self.pass == entry.pass()
            && self.options_equivalent(entry)
    }

    fn subvol(&self) -> Option<&str> {
        self.options.iter().find_map(|option| {
            option
                .strip_prefix("subvol=")
                .map(|value| value.trim_start_matches('/'))
        })
    }

    fn identity_changes(&self, entry: &Entry) -> Vec<&'static str> {
        let mut reasons = Vec::new();
        if !self.matches_source(entry) {
            reasons.push("device source");
        }
        if self.fs != entry.device.fs {
            reasons.push("filesystem type");
        }
        if self.subvol() != entry.subvol.as_deref().map(|s| s.trim_start_matches('/')) {
            reasons.push("btrfs subvolume");
        }
        reasons
    }

    fn options_equivalent(&self, entry: &Entry) -> bool {
        normalize_options(&self.options, &self.fs, &self.target)
            == normalize_options(
                &entry.options_with_subvol(),
                &entry.device.fs,
                &entry.target,
            )
    }
}

impl Entry {
    fn pass(&self) -> u32 {
        match self.device.fs.as_str() {
            "ext4" | "vfat" if self.target == "/" => 1,
            "ext4" | "vfat" => 2,
            _ => 0,
        }
    }

    fn options_with_subvol(&self) -> Vec<String> {
        let mut options = self.options.clone();
        if let Some(subvol) = &self.subvol {
            options.push(format!("subvol={subvol}"));
        }
        options
    }

    fn render(&self, growfs: bool) -> (String, String) {
        let source = format!("UUID={}", self.device.uuid);
        let mut options = self.options.clone();
        if options.is_empty() {
            options.push(
                if self.managed.kind == EntryKind::Swap {
                    "sw"
                } else {
                    "defaults"
                }
                .into(),
            );
        }
        if let Some(subvol) = &self.subvol {
            options.push(format!("subvol={subvol}"));
        }
        if growfs && !options.iter().any(|opt| opt == "x-systemd.growfs") {
            options.push("x-systemd.growfs".into());
        }
        let raw = format!(
            "{source}\t{}\t{}\t{}\t0\t{}\n",
            encode(&self.target),
            self.device.fs,
            encode(&options.join(",")),
            self.pass(),
        );
        (source, raw)
    }
}

pub(super) fn merge(
    existing: &str,
    desired: Option<&[Entry]>,
    previous: &[ManagedEntry],
    device_path: impl Fn(&str) -> Option<String>,
) -> io::Result<Merge> {
    let lines = parse(existing)?;
    let has_fence = lines.iter().any(|line| line.region == Region::Begin);
    let expected = desired.unwrap_or_default();
    let root_recorded = previous.iter().any(|entry| {
        entry.kind == EntryKind::Mount && entry.is_system_disk && entry.entry_key == "/"
    });
    if desired.is_some()
        && (root_recorded
            || lines.iter().any(|line| {
                line.region == Region::Owned && line.row.as_ref().is_some_and(Row::root_mount)
            }))
        && !expected.iter().any(|entry| entry.target == "/")
    {
        return Err(invalid(
            "the managed system disk must retain its root (/) mount while disks is declared",
        ));
    }

    let mut matched = BTreeMap::new();
    let mut owned = String::new();
    let mut external = String::new();
    let mut insertion = None;
    let mut removed = Vec::new();
    let mut released = Vec::new();
    let mut option_changes = Vec::new();
    let mut identity_changes = Vec::new();

    for line in lines {
        if line.region == Region::Begin {
            insertion = Some(external.len());
            continue;
        }
        if line.region == Region::End {
            continue;
        }
        let Some(row) = line.row else {
            if line.region == Region::Owned && desired.is_some() {
                owned.push_str(line.raw);
            } else {
                external.push_str(line.raw);
            }
            continue;
        };
        let previous_entry = if line.region == Region::Owned {
            row.key()
                .and_then(|key| previous.iter().find(|entry| entry.entry_key == key))
        } else {
            None
        };
        let alias = if row.fs == "swap" && desired.is_some() {
            device_path(&row.source)
        } else {
            None
        };
        let desired_entry = expected.iter().enumerate().find(|(_, entry)| {
            row.matches_target(entry)
                || (entry.managed.kind == EntryKind::Swap
                    && alias.as_deref() == Some(entry.device.path.as_str()))
        });
        if let Some((index, entry)) = desired_entry {
            let equivalent = row.equivalent(entry);
            let adopting = line.region == Region::External;
            if (adopting && has_fence) || (previous_entry.is_none() && !equivalent) {
                return Err(invalid(format!(
                    "{} conflicts with an existing /etc/fstab entry",
                    entry.managed.entry_key
                )));
            }
            if adopting {
                insertion.get_or_insert(external.len());
            }
            if entry.managed.kind == EntryKind::Mount {
                let reasons = row.identity_changes(entry);
                if !reasons.is_empty() {
                    identity_changes.push(IdentityChange {
                        mountpoint: entry.target.clone(),
                        reasons,
                    });
                } else if !row.options_equivalent(entry) {
                    option_changes.push(OptionChange {
                        entry_key: entry.managed.entry_key.clone(),
                        mountpoint: entry.target.clone(),
                        before: normalized_mount_options(&row.options, &row.fs, &row.target),
                        after: normalized_mount_options(
                            &entry.options,
                            &entry.device.fs,
                            &entry.target,
                        ),
                    });
                }
            }
            let (source, raw) = if equivalent {
                (row.source.clone(), line.raw.to_owned())
            } else {
                let growfs = entry.target == "/"
                    && row.matches_stable_source(entry)
                    && row
                        .options
                        .iter()
                        .any(|option| option == "x-systemd.growfs");
                entry.render(growfs)
            };
            if matched.insert(index, source).is_some() {
                return Err(invalid(format!(
                    "duplicate fstab source for {}",
                    entry.managed.entry_key
                )));
            }
            push_line(&mut owned, &raw);
        } else if line.region == Region::Owned {
            let prior = previous_entry.ok_or_else(|| {
                invalid(format!(
                    "cannot determine ownership of /etc/fstab entry {} {}",
                    row.source, row.target
                ))
            })?;
            if desired.is_none() && prior.is_system_disk {
                released.push(prior.entry_key.clone());
                external.push_str(line.raw);
            } else {
                removed.push(prior.entry_key.clone());
            }
        } else {
            external.push_str(line.raw);
        }
    }

    let mut entries = Vec::new();
    let mut sources = Vec::new();
    for (index, entry) in expected.iter().enumerate() {
        let source = matched.remove(&index).unwrap_or_else(|| {
            let (source, raw) = entry.render(false);
            push_line(&mut owned, &raw);
            source
        });
        let mut managed = entry.managed.clone();
        if managed.kind == EntryKind::Swap
            && let Some(partuuid) = source.strip_prefix("PARTUUID=")
        {
            managed.entry_key = format!("swap-partuuid:{}", unquote(partuuid).to_ascii_lowercase());
        }
        entries.push(managed);
        sources.push(source);
    }

    if !entries.is_empty() {
        let mut section = String::new();
        push_line(&mut section, BEGIN);
        section.push_str(&owned);
        push_line(&mut section, END);
        // A hand-maintained last line may lack a newline. Insert before it to keep its bytes.
        let position = insertion.unwrap_or_else(|| {
            if external.ends_with('\n') {
                external.len()
            } else {
                external.rfind('\n').map_or(0, |i| i + 1)
            }
        });
        external.insert_str(position, &section);
    }

    let staged = parse(&external)?;
    if (root_recorded || expected.iter().any(|entry| entry.target == "/"))
        && !staged
            .iter()
            .any(|line| line.row.as_ref().is_some_and(Row::root_mount))
    {
        return Err(invalid(
            "the resulting /etc/fstab lacks its required root mount",
        ));
    }
    let external_mountpoints = staged
        .into_iter()
        .filter(|line| line.region == Region::External)
        .filter_map(|line| line.row)
        .filter_map(|row| (row.fs != "swap").then_some(row.target))
        .collect();
    Ok(Merge {
        contents: external,
        entries,
        removed,
        released,
        option_changes,
        identity_changes,
        sources,
        external_mountpoints,
    })
}

pub(super) fn installed_ownership(
    existing: &str,
    expected: &[Entry],
) -> io::Result<Vec<ManagedEntry>> {
    let lines = parse(existing)?;
    if !lines.iter().any(|line| line.region == Region::Begin) {
        return Err(invalid("installed /etc/fstab is missing its disks fence"));
    }
    let mut owners = BTreeMap::new();
    let mut matched = BTreeSet::new();
    for line in lines
        .into_iter()
        .filter(|line| line.region == Region::Owned)
    {
        let Some(row) = line.row else {
            continue;
        };
        let entry = expected
            .iter()
            .find(|entry| row.matches_target(entry) && row.equivalent(entry))
            .ok_or_else(|| {
                invalid(format!(
                    "installed /etc/fstab row has no matching disk binding: {} {}",
                    row.source, row.target
                ))
            })?;
        if !matched.insert(&entry.managed.entry_key) {
            return Err(invalid(
                "installed /etc/fstab contains duplicate disk entries",
            ));
        }
        let key = row
            .key()
            .ok_or_else(|| invalid("installed swap row has no stable source"))?;
        let mut managed = entry.managed.clone();
        managed.entry_key = key.clone();
        if owners.insert(key, managed).is_some() {
            return Err(invalid(
                "installed /etc/fstab contains duplicate disk entries",
            ));
        }
    }
    if owners.len() != expected.len() {
        return Err(invalid(
            "installed /etc/fstab does not contain all expected disk entries",
        ));
    }
    Ok(owners.into_values().collect())
}

fn parse(contents: &str) -> io::Result<Vec<Line<'_>>> {
    if contents.contains('\0') {
        return Err(invalid("/etc/fstab contains a NUL byte"));
    }
    let mut lines = Vec::new();
    let mut region = Region::External;
    let mut seen_fence = false;
    let mut keys = BTreeSet::new();
    for (i, raw) in contents.split_inclusive('\n').enumerate() {
        let marker = raw.trim_end_matches(['\n', '\r']);
        let line_region = match marker {
            BEGIN if region == Region::External && !seen_fence => {
                seen_fence = true;
                region = Region::Owned;
                Region::Begin
            }
            END if region == Region::Owned => {
                region = Region::External;
                Region::End
            }
            BEGIN | END => return Err(invalid("mismatched /etc/fstab disks fences")),
            _ => region,
        };
        let row = if matches!(line_region, Region::Begin | Region::End) {
            None
        } else {
            parse_row(raw)
                .map_err(|error| invalid(format!("/etc/fstab line {}: {error}", i + 1)))?
        };
        if let Some(row) = &row {
            let key = row
                .key()
                .unwrap_or_else(|| format!("swap-source:{}", row.source));
            if !keys.insert(key) {
                return Err(invalid(format!(
                    "duplicate /etc/fstab entry on line {}",
                    i + 1
                )));
            }
        }
        lines.push(Line {
            raw,
            region: line_region,
            row,
        });
    }
    if region == Region::Owned {
        return Err(invalid("unterminated /etc/fstab disks fence"));
    }
    Ok(lines)
}

fn parse_row(line: &str) -> io::Result<Option<Row>> {
    let fields = line
        .split_ascii_whitespace()
        .take_while(|field| !field.starts_with('#'))
        .collect::<Vec<_>>();
    if fields.is_empty() {
        return Ok(None);
    }
    let [source, target, fs, options, rest @ ..] = fields.as_slice() else {
        return Err(invalid("expected 4 to 6 fields"));
    };
    if rest.len() > 2 {
        return Err(invalid("expected 4 to 6 fields"));
    }
    let number = |index: usize| {
        rest.get(index).map_or(Ok(0), |field| {
            if field.bytes().all(|byte| byte.is_ascii_digit()) {
                field
                    .parse::<u32>()
                    .map_err(|_| invalid("invalid dump/pass field"))
            } else {
                Err(invalid("invalid dump/pass field"))
            }
        })
    };
    let source = decode(source)?;
    let target = decode(target)?;
    let fs = decode(fs)?;
    let target = if fs == "swap" {
        target
    } else {
        fstab_path(&target)?
    };
    Ok(Some(Row {
        source,
        target,
        fs,
        options: decode(options)?.split(',').map(str::to_owned).collect(),
        dump: number(0)?,
        pass: number(1)?,
    }))
}

fn fstab_path(path: &str) -> io::Result<String> {
    if !path.starts_with('/') || path.split('/').any(|part| matches!(part, "." | "..")) {
        return Err(invalid(format!("invalid fstab mount point {path:?}")));
    }
    let parts = path
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    Ok(format!("/{}", parts.join("/")))
}

pub(super) fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|stripped| stripped.strip_suffix('"'))
        .unwrap_or(value)
}

fn normalize_options(options: &[String], fs: &str, target: &str) -> BTreeSet<String> {
    let has_ro = options.iter().any(|option| option == "ro");
    options
        .iter()
        .filter_map(|option| match option.as_str() {
            "" | "defaults" => None,
            "rw" if !has_ro => None,
            "sw" if fs == "swap" => None,
            "x-systemd.growfs" if target == "/" => None,
            value if value.starts_with("subvol=/") => {
                Some(format!("subvol={}", &value["subvol=/".len()..]))
            }
            _ => Some(option.clone()),
        })
        .collect()
}

fn normalized_mount_options(options: &[String], fs: &str, target: &str) -> Vec<String> {
    normalize_options(options, fs, target)
        .into_iter()
        .filter(|option| !option.starts_with("subvol=") && !option.starts_with("subvolid="))
        .collect()
}

pub(super) fn decode(field: &str) -> io::Result<String> {
    let mut bytes = field.bytes();
    let mut decoded = Vec::with_capacity(field.len());
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            decoded.push(byte);
            continue;
        }
        let octal = (0..3).try_fold(0u16, |value, _| match bytes.next() {
            Some(byte @ b'0'..=b'7') => Ok(value * 8 + u16::from(byte - b'0')),
            _ => Err(invalid("invalid fstab octal escape")),
        })?;
        if !(1..=255).contains(&octal) {
            return Err(invalid("invalid fstab octal escape"));
        }
        decoded.push(octal as u8);
    }
    String::from_utf8(decoded).map_err(|_| invalid("invalid UTF-8 fstab field"))
}

fn encode(field: &str) -> String {
    let mut escaped = String::new();
    for ch in field.chars() {
        match ch {
            ' ' => escaped.push_str("\\040"),
            '\t' => escaped.push_str("\\011"),
            '\n' => escaped.push_str("\\012"),
            '\r' => escaped.push_str("\\015"),
            '#' => escaped.push_str("\\043"),
            '\\' => escaped.push_str("\\134"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::disks::{Device, EntryKind};

    fn merge(
        existing: &str,
        desired: Option<&[Entry]>,
        previous: &[ManagedEntry],
    ) -> io::Result<Merge> {
        super::merge(existing, desired, previous, |_| None)
    }

    const UUID: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
    const PARTUUID: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";

    fn entry(path: &str, fs: &str, system: bool) -> Entry {
        let kind = if fs == "swap" {
            EntryKind::Swap
        } else {
            EntryKind::Mount
        };
        Entry {
            managed: ManagedEntry {
                entry_key: if kind == EntryKind::Swap {
                    format!("swap:{UUID}")
                } else {
                    path.into()
                },
                disk_name: if system {
                    "system".into()
                } else {
                    "data".into()
                },
                is_system_disk: system,
                kind,
            },
            target: path.into(),
            subvol: None,
            options: Vec::new(),
            device: Device {
                path: "/dev/sdb1".into(),
                fs: fs.into(),
                uuid: UUID.into(),
                partuuid: Some(PARTUUID.into()),
                label: Some("DATA".into()),
                partlabel: None,
            },
        }
    }

    #[test]
    fn adopts_equivalent_escaped_lines_and_preserves_external_bytes() {
        let raw = "# manual comment\n\n/dev/vda1 / ext4 defaults 0 1\nPARTUUID=aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa /data\\040space btrfs rw,subvol=/@data 0 0\n# final comment";
        let mut desired = entry("/data space", "btrfs", false);
        desired.subvol = Some("@data".into());
        let result = merge(raw, Some(&[desired]), &[]).unwrap();
        assert_eq!(
            result.contents,
            "# manual comment\n\n/dev/vda1 / ext4 defaults 0 1\n# BEGIN dotm managed disks\nPARTUUID=aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa /data\\040space btrfs rw,subvol=/@data 0 0\n# END dotm managed disks\n# final comment"
        );
        assert_eq!(result.entries[0].entry_key, "/data space");
    }

    #[test]
    fn refuses_a_conflicting_handwritten_mount_even_when_other_rows_are_managed() {
        let desired = entry("/data", "ext4", false);
        assert!(merge("/dev/vdb2 /data ext4 defaults 0 2\n", Some(&[desired]), &[]).is_err());
    }

    #[test]
    fn fenced_build_image_root_keeps_boot_options_and_representation() {
        let raw = "# BEGIN dotm managed disks\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc\t/\tbtrfs\tcompress=zstd:3,subvol=@root,x-systemd.growfs\t0\t0\n# END dotm managed disks\n";
        let mut root = entry("/", "btrfs", true);
        root.options = vec!["compress=zstd:3".into()];
        root.subvol = Some("@root".into());
        let result = merge(raw, Some(&[root]), &[]).unwrap();
        assert_eq!(result.contents, raw);
    }

    #[test]
    fn withdrawal_releases_system_rows_and_cleans_data_even_if_swap_is_missing() {
        let raw = "# before\n# BEGIN dotm managed disks\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc / ext4 defaults 0 1\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc /data xfs defaults 0 0\nPARTUUID=aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa none swap sw 0 0\n# END dotm managed disks\n# after\n";
        let previous = [
            entry("/", "ext4", true).managed,
            entry("/data", "xfs", false).managed,
            ManagedEntry {
                entry_key: format!("swap-partuuid:{PARTUUID}"),
                ..entry("none", "swap", false).managed
            },
        ];
        let result = merge(raw, None, &previous).unwrap();
        assert_eq!(
            result.contents,
            "# before\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc / ext4 defaults 0 1\n# after\n"
        );
        assert_eq!(result.released, ["/"]);
        assert_eq!(
            result.removed,
            [
                "/data",
                "swap-partuuid:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"
            ]
        );
    }

    #[test]
    fn external_swap_source_by_existing_device_alias_conflicts() {
        let desired = entry("none", "swap", false);
        let raw = "/dev/disk/by-id/working-swap none swap sw 0 0\n";
        let plan = super::merge(raw, Some(&[desired]), &[], |reference| {
            (reference == "/dev/disk/by-id/working-swap").then(|| "/dev/sdb1".into())
        });
        assert!(plan.is_err());
    }

    #[test]
    fn equivalent_deferred_swap_stays_withdrawable_without_the_device() {
        let raw = "# BEGIN dotm managed disks\nPARTUUID=aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa none swap sw 0 0\n# END dotm managed disks\n";
        let swap = entry("none", "swap", false);
        let plan = merge(raw, Some(&[swap]), &[]).unwrap();
        assert_eq!(plan.contents, raw);
        let withdrawal = merge(raw, None, &plan.entries).unwrap();
        assert!(withdrawal.contents.is_empty());
    }

    #[test]
    fn installed_ownership_cannot_hide_a_missing_swap_with_an_aliased_duplicate() {
        let raw = "# BEGIN dotm managed disks\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc none swap sw 0 0\nPARTUUID=aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa none swap sw 0 0\n# END dotm managed disks\n";
        let first = entry("none", "swap", false);
        let mut second = first.clone();
        second.managed.entry_key = "swap:bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into();
        second.device.uuid = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into();
        second.device.partuuid = None;
        assert!(installed_ownership(raw, &[first, second]).is_err());
    }

    #[test]
    fn withdrawal_refuses_missing_recorded_root_but_accepts_root_already_outside_fence() {
        let before = "# BEGIN dotm managed disks\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc /srv/data xfs defaults 0 0\n# END dotm managed disks\n";
        let previous = [
            entry("/", "ext4", true).managed,
            entry("/srv/data", "xfs", false).managed,
        ];
        assert!(
            merge(before, None, &previous)
                .err()
                .is_some_and(|error| error.to_string().contains("required root mount"))
        );
        let manual_root = "UUID=cccccccc-cccc-cccc-cccc-cccccccccccc / ext4 defaults 0 1\n";
        let existing = format!("{manual_root}{before}");
        assert_eq!(
            merge(&existing, None, &previous).unwrap().contents,
            manual_root
        );
    }

    #[test]
    fn rejects_root_removal_with_disks_still_declared_and_unknown_owned_rows() {
        let raw = "# BEGIN dotm managed disks\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc / ext4 defaults 0 1\n# END dotm managed disks\n";
        let root = entry("/", "ext4", true).managed;
        assert!(merge(raw, Some(&[entry("/data", "xfs", false)]), &[root]).is_err());
        assert!(merge(raw, None, &[]).is_err());
    }

    #[test]
    fn reports_option_and_identity_changes_separately_for_managed_mounts() {
        let raw = "# BEGIN dotm managed disks\nUUID=cccccccc-cccc-cccc-cccc-cccccccccccc\t/data\tbtrfs\tdefaults,subvol=@data\t0\t0\n# END dotm managed disks\n";
        let mut updated = entry("/data", "btrfs", false);
        updated.subvol = Some("@data".into());
        updated.options = vec!["compress=zstd:3".into()];
        let plan = merge(raw, Some(&[updated.clone()]), &[updated.managed.clone()]).unwrap();
        assert!(plan.identity_changes.is_empty());
        assert_eq!(plan.option_changes.len(), 1);
        assert_eq!(plan.option_changes[0].mountpoint, "/data");
        assert!(plan.option_changes[0].before.is_empty());
        assert_eq!(plan.option_changes[0].after, ["compress=zstd:3"]);

        let mut moved_subvol = entry("/data", "btrfs", false);
        moved_subvol.subvol = Some("@data2".into());
        let plan = merge(
            raw,
            Some(&[moved_subvol.clone()]),
            &[moved_subvol.managed.clone()],
        )
        .unwrap();
        assert!(plan.option_changes.is_empty());
        assert_eq!(plan.identity_changes.len(), 1);
        assert_eq!(plan.identity_changes[0].reasons, ["btrfs subvolume"]);

        let mut changed_source = entry("/data", "btrfs", false);
        changed_source.subvol = Some("@data".into());
        changed_source.device.uuid = "dddddddd-dddd-dddd-dddd-dddddddddddd".into();
        changed_source.device.partuuid = None;
        changed_source.device.path = "/dev/sdc1".into();
        let plan = merge(
            raw,
            Some(&[changed_source.clone()]),
            &[changed_source.managed.clone()],
        )
        .unwrap();
        assert!(plan.option_changes.is_empty());
        assert_eq!(plan.identity_changes[0].reasons, ["device source"]);

        let mut changed_fs = entry("/data", "xfs", false);
        let plan = merge(
            raw,
            Some(&[changed_fs.clone()]),
            &[changed_fs.managed.clone()],
        )
        .unwrap();
        assert!(plan.option_changes.is_empty());
        assert_eq!(
            plan.identity_changes[0].reasons,
            ["filesystem type", "btrfs subvolume"]
        );
        changed_fs.device.fs = "btrfs".into();
        changed_fs.subvol = Some("@data".into());
        let plan = merge(
            raw,
            Some(&[changed_fs.clone()]),
            &[changed_fs.managed.clone()],
        )
        .unwrap();
        assert!(plan.option_changes.is_empty());
        assert!(plan.identity_changes.is_empty());
    }
}
