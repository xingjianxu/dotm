use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::builder::NonEmptyStringValueParser;
use clap::{ArgMatches, Args};
use dotm::build::{
    self, BuildErrorKind, ContentOrigin, Declaration, Evaluation, Excludes, FileData,
};
use dotm::config;
use dotm::secrets::workspace::SecretItem;
use dotm::state::StatePaths;
use serde::Serialize;

use crate::output::{self, Color, Output, Tone, clean};
use crate::runtime::RuntimeContext;

mod destination;
mod managed;
mod secret;
mod source;
mod tree;

use destination::Owner;
use managed::{Copy, Managed, Resource, StaticDeclaration, Target};
use source::{EntryKind, Inventory, Reader, Request};

pub(super) const USAGE: &str = "dotm import <local-path> <destination.rb> [--user <account>] [--as <relative-name> | --secret <workspace-path.age>] [--exclude <pattern> ...] [--dry-run] [--json]";

#[derive(Args)]
pub(super) struct ImportArgs {
    #[arg(value_name = "LOCAL-PATH", value_parser = NonEmptyStringValueParser::new())]
    source: String,
    #[arg(value_name = "DESTINATION.RB", value_parser = NonEmptyStringValueParser::new())]
    destination: String,
    /// 以指定账号身份读取本地路径
    #[arg(long, value_name = "ACCOUNT", value_parser = NonEmptyStringValueParser::new())]
    user: Option<String>,
    /// 以指定相对名称保存导入内容
    #[arg(long = "as", value_name = "RELATIVE-NAME", value_parser = NonEmptyStringValueParser::new())]
    name: Option<String>,
    /// 将导入文件加密保存到指定的工作区相对 .age 路径
    #[arg(long, value_name = "WORKSPACE-PATH.AGE", conflicts_with_all = ["name", "exclude"], value_parser = NonEmptyStringValueParser::new())]
    secret: Option<String>,
    /// 跳过匹配此模式的条目，可重复指定多个模式
    #[arg(long, value_name = "PATTERN", value_parser = NonEmptyStringValueParser::new())]
    exclude: Vec<String>,
    /// 检查来源并预览将写入的文件和声明
    #[arg(long)]
    dry_run: bool,
    /// 输出机器可读的 JSON
    #[arg(long)]
    json: bool,
}

#[derive(Default, Serialize)]
struct Changes {
    written_files: Vec<PathBuf>,
    declaration: Option<String>,
}

#[derive(Serialize)]
struct Report {
    schema_version: u8,
    command: &'static str,
    dry_run: bool,
    destination: Option<String>,
    #[serde(flatten)]
    changes: Changes,
    exit_code: u8,
    errors: Vec<String>,
}

impl Report {
    fn new(dry_run: bool, destination: Option<String>) -> Self {
        Self {
            schema_version: 1,
            command: "import",
            dry_run,
            destination,
            changes: Changes::default(),
            exit_code: 0,
            errors: Vec::new(),
        }
    }

    fn fail(&mut self, error: Error, color: Color) -> io::Result<()> {
        self.exit_code = error.0;
        output::write_error(&mut io::stderr().lock(), color, &error.1)?;
        self.errors.push(error.1);
        Ok(())
    }

    fn write_json(&self) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        serde_json::to_writer(&mut stdout, self)?;
        writeln!(stdout)
    }
}

pub(super) fn report_context_error(args: &ImportArgs, error: &config::Error) -> io::Result<bool> {
    if !args.json {
        return Ok(false);
    }
    let mut report = Report::new(args.dry_run, Some(args.destination.clone()));
    report.fail(Error(error.exit_code(), error.to_string()), Color::Never)?;
    report.write_json()?;
    Ok(true)
}

pub(super) fn report_argument_error(
    matches: &ArgMatches,
    dry_run_requested: bool,
    message: &str,
) -> io::Result<u8> {
    let destination = matches
        .try_get_one::<String>("destination")
        .ok()
        .flatten()
        .cloned();
    let mut report = Report::new(dry_run_requested, destination);
    report.fail(Error(2, message.to_owned()), Color::Never)?;
    report.write_json()?;
    Ok(report.exit_code)
}

pub(super) fn run(arguments: &ImportArgs, ctx: &RuntimeContext) -> io::Result<u8> {
    let mut report = Report::new(arguments.dry_run, Some(arguments.destination.clone()));
    let result =
        Options::from_args(arguments).and_then(|options| import(options, &mut report, ctx));
    let notes = match result {
        Ok(notes) => notes,
        Err(error) => {
            report.fail(
                error,
                if arguments.json {
                    Color::Never
                } else {
                    ctx.color
                },
            )?;
            Vec::new()
        }
    };
    if arguments.json {
        report.write_json()?;
    } else if report.exit_code == 0 {
        let mut stdout = io::stdout().lock();
        for note in notes {
            writeln!(stdout, "{note}")?;
        }
        if report.dry_run {
            write_preview(&mut stdout, &report, ctx)?;
        }
    }
    Ok(report.exit_code)
}

fn write_preview(output: &mut impl Write, report: &Report, ctx: &RuntimeContext) -> io::Result<()> {
    let ui = Output::new(ctx.color, false).with_icons(ctx.icons);
    writeln!(
        output,
        "{} {}",
        ui.heading(crate::output::HeadingIcon::Resource, "导入预演"),
        clean(
            report
                .destination
                .as_deref()
                .expect("successful import destination")
        )
    )?;
    if report.changes.written_files.is_empty() {
        writeln!(output, "  无文件需要写入")?;
    } else {
        for path in &report.changes.written_files {
            writeln!(output, "  将写入 {}", clean(&path.to_string_lossy()))?;
        }
    }
    if let Some(declaration) = &report.changes.declaration {
        writeln!(output, "\n{}", ui.paint(Tone::Title, "Ruby 声明"))?;
        write!(output, "{declaration}")?;
    }
    Ok(())
}

#[derive(Debug)]
struct Error(u8, String);

impl Error {
    fn usage(message: impl std::fmt::Display) -> Self {
        Self(2, format!("{message}\n用法: {USAGE}"))
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self(4, message.into())
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        let code = if value.kind() == io::ErrorKind::PermissionDenied {
            3
        } else {
            1
        };
        Self(code, value.to_string())
    }
}

impl From<config::Error> for Error {
    fn from(value: config::Error) -> Self {
        Self(value.exit_code(), value.to_string())
    }
}

impl From<build::BuildError> for Error {
    fn from(value: build::BuildError) -> Self {
        Self(
            if value.kind == BuildErrorKind::Io {
                1
            } else {
                2
            },
            value.to_string(),
        )
    }
}

struct Options<'a> {
    source: &'a str,
    destination: &'a str,
    user: Option<&'a str>,
    name: Option<PathBuf>,
    secret: Option<SecretItem>,
    exclude: Vec<String>,
}

impl<'a> Options<'a> {
    fn from_args(args: &'a ImportArgs) -> Result<Self, Error> {
        let name = args
            .name
            .as_deref()
            .map(|value| {
                source::safe_relative(Path::new(value)).ok_or_else(|| {
                    Error::usage("--as must be relative and contain no '..' components")
                })
            })
            .transpose()?;
        let mut seen = BTreeSet::new();
        let exclude: Vec<_> = args
            .exclude
            .iter()
            .filter(|pattern| seen.insert(pattern.as_str()))
            .cloned()
            .collect();
        Excludes::new(&exclude).map_err(Error::usage)?;
        let secret = args
            .secret
            .as_deref()
            .map(|path| {
                let item = SecretItem {
                    name: path.strip_prefix("./").unwrap_or(path).to_owned(),
                };
                if item.valid() {
                    Ok(item)
                } else {
                    Err(Error::usage(
                        "--secret requires a workspace-relative .age path",
                    ))
                }
            })
            .transpose()?;
        Ok(Self {
            source: &args.source,
            destination: &args.destination,
            user: args.user.as_deref(),
            name,
            secret,
            exclude,
        })
    }
}

fn import(
    options: Options<'_>,
    report: &mut Report,
    ctx: &RuntimeContext,
) -> Result<Vec<String>, Error> {
    let settings = ctx.settings()?;
    let workspace = ctx
        .workspace(&settings.user)?
        .ok_or(config::Error::NoWorkspace)?
        .root;
    let _lock = if report.dry_run {
        dotm::bundle::lock_workspace_preview(&workspace)?
    } else {
        dotm::secrets::workspace::lock(&workspace)?
    };
    let entry_path = destination::relative(&workspace, options.destination)?;
    let entry = source::utf8(&entry_path)?;
    report.destination = Some(entry.to_owned());
    let (owner, resources) = destination::classify(&workspace, &entry_path)?;
    let mut managed = Managed::open(&workspace, &entry_path)?;

    let source_host = config::effective_host(&settings.machine, &StatePaths::default())?.name;
    let evaluations = evaluate(
        &workspace,
        &source_host,
        owner,
        &options,
        &mut io::stderr().lock(),
    )?;
    let (owner, resources) =
        destination::resolve_module_destination(&workspace, entry, owner, resources, &evaluations)?;
    managed::ensure_parents(&workspace, &workspace.join(&resources), false)?;
    let reader = Reader;
    let path = if options.source == "~" || options.source.starts_with("~/") {
        options.source.to_owned()
    } else {
        source::utf8(&std::env::current_dir()?.join(options.source))?.to_owned()
    };
    let check_directory = !options.exclude.is_empty();
    let inv: Inventory = reader.metadata(Request::Locate {
        check_directory,
        path,
        user: options.user.map(str::to_owned),
        accounts: evaluations
            .iter()
            .flat_map(|evaluation| evaluation.declarations.iter())
            .filter_map(|decl| decl.target_user.clone())
            .chain(managed.declarations.iter().filter_map(|d| d.user.clone()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
    })?;
    if check_directory && !inv.directory {
        return Err(Error::usage("--exclude 需要目录来源"));
    }
    let input = PathBuf::from(&inv.path);
    let (selected, prefix, exclude) = {
        let plan = Plan::new(&resources, entry, owner, &inv, &mut managed, &options);
        let mut selected = if options.secret.is_none() {
            plan.find_tree(&input)?
        } else {
            None
        };
        let (prefix, exclude) = plan.tree_excludes(&input, selected.as_mut(), &evaluations)?;
        (selected, prefix, exclude)
    };
    let scan = reader.metadata(Request::Inventory {
        check_directory,
        path: inv.path.clone(),
        prefix,
        exclude,
    })?;
    let inv = Inventory { scan, ..inv };
    let mut plan = Plan::new(&resources, entry, owner, &inv, &mut managed, &options);
    if check_directory && !inv.scan.directory {
        return Err(Error::usage("--exclude 需要目录来源"));
    }
    let remaining =
        plan.excluded_declarations(&input, selected.as_ref().and_then(|t| t.line), &evaluations);
    if plan.inv.scan.entries.is_empty() && !plan.inv.scan.excluded.is_empty() {
        let mut notes = vec![format!("已跳过 {}: 被目录规则排除", input.display())];
        notes.extend(remaining);
        return Ok(notes);
    }
    source::ensure_separate(plan.inv, &workspace, std::iter::once(entry_path.as_path()))?;
    let ui = Output::new(ctx.color, false);
    if let Some(secret) = &options.secret {
        report.changes = plan.import_secret(&workspace, &reader, &evaluations, report.dry_run)?;
        return Ok(if report.dry_run {
            Vec::new()
        } else {
            vec![format!(
                "{} 已导入加密文件至 {}",
                ui.paint(Tone::Good, "✓"),
                secret.relative_path()
            )]
        });
    }
    let tree = plan.prepare(&workspace, selected, &evaluations)?;
    let Plan {
        mut copies,
        skipped,
        retained,
        mode_notes,
        ..
    } = plan;
    managed::validate_copies(&workspace, &entry_path, &mut copies)?;
    source::ensure_separate(
        &inv,
        &workspace,
        copies.iter().map(|copy| copy.path.as_path()),
    )?;
    let files = copies
        .iter()
        .map(|copy| (copy.relative.clone(), copy.stamp.clone()))
        .collect();
    let bytes = reader.files(&input, files)?;
    let copied = copies.len();
    let writes = managed::PreparedWrites::new(&workspace, copies, bytes, &managed, tree)?;
    let changes = writes.changes(&entry_path);
    if !report.dry_run {
        writes.commit(&workspace, &managed)?;
    }
    report.changes = changes;

    let mut notes = mode_notes;
    notes.extend(
        retained
            .into_iter()
            .map(|path| format!("已保留 {path}: 导入源中缺失")),
    );
    notes.extend(
        inv.scan
            .excluded
            .iter()
            .map(|path| format!("已跳过 {}: 被目录规则排除", input.join(path).display())),
    );
    notes.extend(remaining);
    notes.extend(
        skipped
            .iter()
            .map(|(path, reason)| format!("已跳过 {path}: {reason}")),
    );
    if !report.dry_run {
        notes.push(format!(
            "{} 已导入 {} 项到 {}（复制 {copied} 个文件源，跳过 {} 项）",
            ui.paint(Tone::Good, "✓"),
            inv.scan.entries.len() - skipped.len(),
            entry,
            skipped.len() + inv.scan.excluded.len()
        ));
    }
    Ok(notes)
}

fn evaluate(
    workspace: &Path,
    host: &str,
    owner: Option<Owner<'_>>,
    options: &Options<'_>,
    diagnostics: &mut impl Write,
) -> Result<Vec<Evaluation>, Error> {
    let mut evaluations = Vec::new();
    let owner_host = match owner {
        Some(Owner::Host(name)) => Some(name),
        _ => None,
    };
    for name in owner_host
        .into_iter()
        .chain(std::iter::once(host).filter(|_| owner_host != Some(host)))
    {
        match build::evaluate_for_import(workspace, name) {
            Err(error) if error.kind == BuildErrorKind::MissingHostEntry => {}
            result => evaluations.push(with_diagnostics(result, diagnostics)?),
        }
    }
    if let Some(Owner::Feature(feature)) = owner
        && !evaluations
            .iter()
            .any(|e| e.active_features.iter().any(|f| f == feature))
        && build::find_feature_entry(workspace, feature).is_ok()
    {
        let host_resolution = evaluations
            .iter()
            .find(|evaluation| evaluation.host == host)
            .and_then(|evaluation| evaluation.resolution.as_ref());
        evaluations.push(with_diagnostics(
            build::evaluate_feature(
                workspace,
                host,
                feature,
                options.user.unwrap_or("dotm-import"),
                host_resolution,
            ),
            diagnostics,
        )?);
    }
    Ok(evaluations)
}

fn with_diagnostics(
    result: Result<Evaluation, build::BuildError>,
    diagnostics: &mut impl Write,
) -> Result<Evaluation, Error> {
    match result {
        Ok(result) => {
            diagnostics.write_all(&result.logs)?;
            Ok(result)
        }
        Err(error) => {
            diagnostics.write_all(&error.logs)?;
            Err(error.into())
        }
    }
}

struct Plan<'a> {
    owner: Option<Owner<'a>>,
    resources: &'a Path,
    entry: &'a str,
    inv: &'a Inventory,
    managed: &'a mut Managed,
    options: &'a Options<'a>,
    copies: Vec<Copy>,
    skipped: Vec<(String, String)>,
    retained: Vec<String>,
    mode_notes: Vec<String>,
}

impl<'a> Plan<'a> {
    fn new(
        resources: &'a Path,
        entry: &'a str,
        owner: Option<Owner<'a>>,
        inv: &'a Inventory,
        managed: &'a mut Managed,
        options: &'a Options<'a>,
    ) -> Self {
        Self {
            resources,
            entry,
            owner,
            inv,
            managed,
            options,
            copies: Vec::new(),
            skipped: Vec::new(),
            retained: Vec::new(),
            mode_notes: Vec::new(),
        }
    }

    fn prepare(
        &mut self,
        workspace: &Path,
        tree: Option<tree::TreeSource>,
        evaluations: &[Evaluation],
    ) -> Result<Option<managed::TreeWrites>, Error> {
        let root = Path::new(&self.inv.path);
        let root = source::absolute(root)
            .ok_or_else(|| io::Error::other("source returned invalid absolute path"))?;
        let basename = self
            .options
            .name
            .clone()
            .unwrap_or_else(|| root.file_name().unwrap().into());
        let inventory = &self.inv.scan.entries;
        let mut seen = std::collections::BTreeSet::new();
        if inventory
            .first()
            .is_none_or(|entry| !entry.relative.is_empty())
            || inventory.iter().any(|entry| !seen.insert(&entry.relative))
        {
            return Err(io::Error::other("invalid source inventory").into());
        }
        for item in inventory {
            let relative = Path::new(&item.relative);
            if !item.relative.is_empty()
                && source::safe_relative(relative).as_deref() != Some(relative)
            {
                return Err(io::Error::other("invalid source inventory path").into());
            }
        }
        if tree.is_some() || matches!(inventory[0].kind, EntryKind::Directory { .. }) {
            return self
                .prepare_tree(workspace, &root, &basename, tree, evaluations)
                .map(Some);
        }
        if inventory.len() != 1 {
            return Err(io::Error::other("invalid source inventory").into());
        }
        let target = self.resolve_target(&root)?;
        self.plan_entry(target, &root, &inventory[0], &basename, evaluations)?;
        Ok(None)
    }

    // An exclude applies to the recursive source only. Report independent
    // declarations even under a skipped directory, without walking its contents.
    fn excluded_declarations(
        &self,
        input: &Path,
        tree_line: Option<u64>,
        evaluations: &[Evaluation],
    ) -> BTreeSet<String> {
        let mut notes = BTreeSet::new();
        if self.inv.scan.excluded.is_empty() {
            return notes;
        }
        let excluded: BTreeSet<_> = self
            .inv
            .scan
            .excluded
            .iter()
            .map(|p| input.join(p))
            .collect();
        let mut check = |raw: &str, user: Option<&str>, file: &str, line: u64| {
            let path = if let Ok(relative) = Path::new(raw).strip_prefix("~") {
                let user = match user {
                    None if file == self.entry => &self.inv.scope_user,
                    Some("dotm-import") => &self.inv.scope_user,
                    Some(user) => user,
                    None => return,
                };
                let Some(home) = self.inv.homes.get(user) else {
                    return;
                };
                home.join(relative)
            } else {
                PathBuf::from(raw)
            };
            if path.ancestors().any(|p| excluded.contains(p)) {
                notes.insert(format!(
                    "仍存在声明: {} 位于 {file}:{line}；若不再管理请检查该声明",
                    path.display()
                ));
            }
        };
        for decl in &self.managed.declarations {
            if !decl.recursive
                && !decl.conditional
                && let Some(path) = &decl.path
            {
                check(path, decl.user.as_deref(), self.entry, decl.line as u64);
            }
        }
        for eval in evaluations {
            for decl in &eval.declarations {
                if matches!(decl.kind.as_str(), "file" | "directory" | "symlink")
                    && self.destination_includes(eval, decl)
                    && !(decl.source.is_workspace_file(self.entry)
                        && Some(decl.source.line) == tree_line)
                    && let Some(path) = declared_path(decl)
                {
                    check(
                        path,
                        decl.target_user.as_deref(),
                        &decl.source.path,
                        decl.source.line,
                    );
                }
            }
        }
        notes
    }

    fn resolve_target(&self, path: &Path) -> Result<Target, Error> {
        let scope_home = self.inv.homes.get(&self.inv.scope_user);
        Ok(
            match scope_home.and_then(|home| path.strip_prefix(home).ok()) {
                Some(relative) => Target {
                    path: if relative.as_os_str().is_empty() {
                        "~".to_owned()
                    } else {
                        format!("~/{}", source::utf8(relative)?)
                    },
                    user: if matches!(self.owner, Some(Owner::Host(_))) {
                        Some(self.inv.scope_user.clone())
                    } else {
                        None
                    },
                },
                None => Target {
                    path: source::utf8(path)?.to_owned(),
                    user: None,
                },
            },
        )
    }

    fn plan_entry(
        &mut self,
        target: Target,
        path: &Path,
        item: &source::Entry,
        basename: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        self.ensure_unambiguous(&target, path)?;
        let declarations = evaluations
            .iter()
            .flat_map(|result| result.declarations.iter().map(move |decl| (result, decl)))
            .filter(|(_, decl)| matches!(decl.kind.as_str(), "file" | "directory" | "symlink"))
            .filter(|(_, decl)| self.matches(decl, &target, path));
        let existing = self
            .managed
            .declarations
            .iter()
            .find(|decl| self.match_static(decl, &target, path));
        let expected_kind = match item.kind {
            EntryKind::File { .. } => "file",
            EntryKind::Directory { .. } => "directory",
            EntryKind::Symlink { .. } => "symlink",
        };
        if let Some(decl) = existing
            && decl.kind != expected_kind
        {
            return Err(Error::conflict(format!(
                "{}:{}: source type differs for {}",
                self.entry,
                decl.line,
                path.display()
            )));
        }
        let generated = declarations
            .clone()
            .find_map(|(_, decl)| sensitive_at(decl))
            .or_else(|| {
                existing.filter(|decl| decl.generated).map(|decl| {
                    let location = format!("{}:{}", self.entry, decl.line);
                    decl.template
                        .as_ref()
                        .map_or_else(|| location.clone(), |t| format!("{t} ({location})"))
                })
            })
            .or_else(|| {
                declarations
                    .clone()
                    .map(|(_, decl)| decl)
                    .filter(|decl| {
                        decl.source.is_workspace_file(self.entry)
                            || matches!(self.owner, Some(Owner::Feature(_) | Owner::Module(_)))
                                && existing.is_none()
                    })
                    .find_map(generated_at)
            });
        if let Some(location) = generated {
            self.skipped
                .push((target.path, format!("generated by {location}")));
            return Ok(());
        }
        // Evaluated declarations can originate in arbitrary Ruby code. Never
        // append a second declaration when its source cannot be identified.
        if declarations
            .clone()
            .any(|(_, decl)| decl.source.is_workspace_file(self.entry))
            && existing.is_none()
        {
            return Err(Error::conflict(format!(
                "{}: cannot identify an unconditional declaration for {}",
                self.entry,
                path.display()
            )));
        }
        if existing.is_none() {
            self.check_external_tree_target(&target, path, evaluations)?;
            if let Some((_, decl)) = declarations.clone().find(|(evaluation, decl)| {
                decl.source.builtin && self.destination_includes(evaluation, decl)
            }) {
                return Err(self.builtin_conflict(&decl.source, &target.path));
            }
        }
        let updated = match &item.kind {
            EntryKind::File { stamp } => {
                let (name, replace) = match existing {
                    Some(decl) => {
                        let source = decl.source.as_deref().and_then(|s| destination::declared_source(self.resources, s)).ok_or_else(|| {
                            Error::conflict(format!("{}:{}: file needs a static source inside its resource directory", self.entry, decl.line))
                        })?;
                        (source, true)
                    }
                    None if item.relative.is_empty() => (basename.to_owned(), false),
                    None => (basename.join(&item.relative), false),
                };
                self.check_name(&name)?;
                let companion = self.resources.join(&name);
                self.check_tree_overlap(&companion, None, evaluations)?;
                self.check_companion(
                    &companion,
                    existing.map(|decl| (self.entry, decl.line as u64)),
                    &target,
                    path,
                    evaluations,
                )?;
                self.copies.push(Copy {
                    path: companion,
                    relative: item.relative.clone(),
                    stamp: stamp.clone(),
                    replace,
                });
                Resource::File {
                    source: name,
                    mode: stamp.mode,
                }
            }
            EntryKind::Directory { mode } => Resource::Directory { mode: *mode },
            EntryKind::Symlink { to } => Resource::Symlink { to: to.clone() },
        };
        if existing.is_none() {
            self.managed.append(&target, &updated);
        }
        Ok(())
    }

    fn check_companion(
        &self,
        companion: &Path,
        site: Option<(&str, u64)>,
        target: &Target,
        path: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        self.check_companion_with_tree(companion, site, None, target, path, evaluations)
    }

    fn check_companion_with_tree(
        &self,
        companion: &Path,
        site: Option<(&str, u64)>,
        tree: Option<(&str, u64)>,
        target: &Target,
        path: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        self.check_configuration_input(companion, evaluations)?;
        let shared_static = self.managed.declarations.iter().any(|decl| {
            [decl.source.as_deref(), decl.metadata.as_deref()]
                .into_iter()
                .flatten()
                .filter_map(|s| destination::declared_source(self.resources, s))
                .any(|name| self.resources.join(name) == companion)
                && site != Some((self.entry, decl.line as u64))
        });
        let shared_active = evaluations.iter().flat_map(|eval| &eval.declarations).any(|decl| {
            let origin = decl.content.as_ref().map(|content| &content.origin);
            let location = Some((decl.source.path.as_str(), decl.source.line));
            !decl.source.builtin
                && matches!(origin, Some(ContentOrigin::Source { path }) if Path::new(path) == companion)
                && !((site == location || tree == location) && self.matches(decl, target, path))
        });
        if shared_static || shared_active {
            return Err(Error::conflict(format!(
                "{}: source name already declared. Choose another name with --as",
                companion.display()
            )));
        }
        Ok(())
    }

    fn check_configuration_input(
        &self,
        companion: &Path,
        evaluations: &[Evaluation],
    ) -> Result<(), Error> {
        let name = source::utf8(companion)?;
        if companion == Path::new(self.entry)
            || evaluations.iter().any(|evaluation| {
                evaluation.inputs.read_files.contains_key(name)
                    || evaluation.declarations.iter().any(|decl| {
                        decl.source.is_workspace_file(name)
                            || decl
                                .feature_calls
                                .iter()
                                .any(|call| call.site.is_workspace_file(name))
                    })
            })
        {
            return Err(Error::conflict(format!(
                "{name}: source is also used to evaluate the configuration"
            )));
        }
        Ok(())
    }

    fn match_static(&self, decl: &StaticDeclaration, target: &Target, absolute: &Path) -> bool {
        decl.path
            .as_deref()
            .is_some_and(|p| self.path_matches(p, decl.user.as_deref(), true, target, absolute))
    }

    fn ensure_unambiguous(&self, target: &Target, absolute: &Path) -> Result<(), Error> {
        let mut matched = false;
        for decl in &self.managed.declarations {
            if decl.path.is_none() || self.match_static(decl, target, absolute) {
                if decl.conditional || matched {
                    return Err(Error::conflict(format!(
                        "{}:{}: ambiguous declaration for {}",
                        self.entry, decl.line, target.path
                    )));
                }
                matched = true;
            }
        }
        Ok(())
    }

    fn matches(&self, decl: &Declaration, target: &Target, absolute: &Path) -> bool {
        let Some(path) = declared_path(decl) else {
            return false;
        };
        self.path_matches(
            path,
            decl.target_user.as_deref(),
            decl.source.is_workspace_file(self.entry),
            target,
            absolute,
        )
    }

    fn path_matches(
        &self,
        path: &str,
        user: Option<&str>,
        owned: bool,
        target: &Target,
        absolute: &Path,
    ) -> bool {
        if path == "~" || path.starts_with("~/") {
            let contextual = Some(self.inv.scope_user.as_str()) == user
                || (owned && user.is_none())
                || user == Some("dotm-import");
            if contextual && Path::new(&target.path) == Path::new(path) {
                return true;
            }
            let Some(home) = user.and_then(|name| self.inv.homes.get(name)) else {
                return false;
            };
            return home.join(path.get(2..).unwrap_or("").trim_start_matches('/')) == absolute;
        }
        source::absolute(Path::new(path)).as_deref() == Some(absolute)
    }

    fn check_name(&self, path: &Path) -> Result<(), Error> {
        let companion = self.resources.join(path);
        let reserved =
            destination::reserved_companion(self.managed.workspace(), &companion, self.owner);
        if source::safe_relative(path).is_none() || reserved {
            return Err(Error::conflict(format!(
                "{}: reserved or invalid source name. Choose another name with --as",
                self.resources.join(path).display()
            )));
        }
        Ok(())
    }
}

fn declared_path(declaration: &Declaration) -> Option<&str> {
    declaration
        .arguments
        .first()
        .and_then(|value| value.get("value").unwrap_or(value).as_str())
}

fn generated_at(declaration: &Declaration) -> Option<String> {
    let location = || format!("{}:{}", declaration.source.path, declaration.source.line);
    match declaration.content.as_ref().map(|content| &content.origin) {
        Some(ContentOrigin::Template { path }) => Some(format!("{path} ({})", location())),
        Some(ContentOrigin::Literal) => Some(location()),
        _ => None,
    }
}

fn sensitive_at(declaration: &Declaration) -> Option<String> {
    if matches!(
        declaration.content.as_ref().map(|content| &content.data),
        Some(FileData::Sensitive { .. })
    ) {
        generated_at(declaration)
    } else {
        None
    }
}
