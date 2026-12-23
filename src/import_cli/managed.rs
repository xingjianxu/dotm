use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use dotm::resources;
use dotm::secrets::workspace::SecretItem;

use serde::Deserialize;
use tempfile::{NamedTempFile, TempPath};

use super::Error;
use super::source::{self, at};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub path: String,
    pub user: Option<String>,
}

pub(super) enum Resource {
    File {
        source: PathBuf,
        mode: u32,
    },
    Secret {
        reference: String,
        mode: u32,
    },
    Tree {
        source: PathBuf,
        mode: Option<u32>,
        exclude: Vec<String>,
    },
    FileMode {
        mode: u32,
    },
    Directory {
        mode: u32,
    },
    Symlink {
        to: String,
    },
}

#[derive(Deserialize)]
pub(super) struct StaticDeclaration {
    pub kind: String,
    pub path: Option<String>,
    pub user: Option<String>,
    pub source: Option<String>,
    pub metadata: Option<String>,
    pub legacy_metadata: bool,
    pub mode: Option<u32>,
    pub has_mode: bool,
    pub file_mode: Option<u32>,
    pub has_file_mode: bool,
    pub recursive: bool,
    pub exclude: Option<Vec<String>>,
    pub exclude_edit: Option<ExcludeEdit>,
    pub secret: Option<SecretItem>,
    pub secret_uses: Vec<SecretItem>,
    pub uncertain_secret: bool,
    pub generated: bool,
    pub template: Option<String>,
    pub conditional: bool,
    pub line: usize,
}

#[derive(Default, Deserialize)]
struct Inspection {
    declarations: Vec<StaticDeclaration>,
    end_offset: Option<usize>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
pub(super) struct ExcludeEdit {
    kind: EditKind,
    start: usize,
    finish: usize,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum EditKind {
    Keyword,
    String,
    Append,
    EmptyArray,
    WordArray,
}

struct ExcludeRewrite {
    edit: ExcludeEdit,
    replacement: Vec<u8>,
    index: usize,
    expected: Vec<String>,
}

pub(super) struct Managed {
    root: PathBuf,
    path: PathBuf,
    before: Option<Vec<u8>>,
    additions: String,
    exclude_edit: Option<ExcludeRewrite>,
    pub declarations: Vec<StaticDeclaration>,
    end_offset: Option<usize>,
}

impl Managed {
    pub(super) fn workspace(&self) -> &Path {
        &self.root
    }

    pub fn open(root: &Path, relative: &Path) -> Result<Self, Error> {
        let path = root.join(relative);
        ensure_parents(root, path.parent().expect("destination parent"), false)?;
        let before = match metadata(&path)? {
            None => None,
            Some(meta) if meta.is_file() => {
                Some(fs::read(&path).map_err(|error| at(&path, error))?)
            }
            Some(_) => {
                return Err(Error::conflict(format!(
                    "{}: expected a regular Ruby file",
                    path.display()
                )));
            }
        };
        let inspection = if let Some(bytes) = &before {
            inspect_ruby(root, relative, bytes)?
        } else {
            Inspection::default()
        };
        Ok(Self {
            root: root.to_owned(),
            path,
            before,
            additions: String::new(),
            exclude_edit: None,
            declarations: inspection.declarations,
            end_offset: inspection.end_offset,
        })
    }

    pub fn append(&mut self, target: &Target, item: &Resource) {
        let path = ruby_string(&target.path);
        let call = match item {
            Resource::File { source, mode } => {
                let resource = ruby_string(source.to_str().expect("UTF-8 resource"));
                format!("file({path}, source: {resource}, mode: 0o{mode:o})")
            }
            Resource::Secret { reference, mode } => {
                let reference = ruby_string(reference);
                format!("file({path}, content: secret({reference}), mode: 0o{mode:o})")
            }
            Resource::Tree {
                source,
                mode,
                exclude,
            } => {
                let source = ruby_string(source.to_str().expect("UTF-8 resource"));
                let mut call = format!("directory({path}, source: {source}");
                if let Some(mode) = mode {
                    write!(call, ", mode: 0o{mode:o}").unwrap();
                }
                if !exclude.is_empty() {
                    write!(call, ", exclude: [{}]", ruby_patterns(exclude)).unwrap();
                }
                call.push(')');
                call
            }
            Resource::FileMode { mode } => format!("file({path}, mode: 0o{mode:o})"),
            Resource::Directory { mode } => format!("directory({path}, mode: 0o{mode:o})"),
            Resource::Symlink { to } => format!("symlink({path}, to: {})", ruby_string(to)),
        };
        match &target.user {
            Some(user) => writeln!(
                self.additions,
                "for_user({}) {{ {call} }}",
                ruby_string(user)
            ),
            None => writeln!(self.additions, "{call}"),
        }
        .expect("writable string");
    }

    pub fn add_excludes(&mut self, edit: ExcludeEdit, patterns: &[String], all: &[String]) {
        let patterns = ruby_patterns(patterns);
        let text = match edit.kind {
            EditKind::Keyword => format!(", exclude: [{patterns}]").into_bytes(),
            EditKind::String => {
                let before = self.before.as_deref().expect("existing declaration");
                [
                    b"[",
                    &before[edit.start..edit.finish],
                    format!(", {patterns}]").as_bytes(),
                ]
                .concat()
            }
            EditKind::Append => format!(", {patterns}").into_bytes(),
            EditKind::EmptyArray => patterns.into_bytes(),
            EditKind::WordArray => format!("[{}]", ruby_patterns(all)).into_bytes(),
        };
        let index = self
            .declarations
            .iter()
            .position(|declaration| declaration.exclude_edit == Some(edit))
            .expect("inspected directory declaration");
        self.exclude_edit = Some(ExcludeRewrite {
            edit,
            replacement: text,
            index,
            expected: all.to_vec(),
        });
    }

    fn current_mode(&self) -> Result<u32, Error> {
        ensure_parents(
            &self.root,
            self.path.parent().expect("destination parent"),
            false,
        )?;
        match metadata(&self.path)? {
            Some(meta)
                if meta.is_file()
                    && self.before.as_deref()
                        == Some(&fs::read(&self.path).map_err(|e| at(&self.path, e))?) =>
            {
                Ok(meta.mode() & 0o7777)
            }
            None if self.before.is_none() => Ok(0o644),
            _ => Err(changed(&self.path)),
        }
    }

    pub fn check_current(&self) -> Result<(), Error> {
        self.current_mode().map(|_| ())
    }

    pub(super) fn render(&self) -> Result<Option<DeclarationWrite>, Error> {
        self.check_current()?;
        if self.additions.is_empty() && self.exclude_edit.is_none() {
            return Ok(None);
        }
        let before = self.before.as_deref().unwrap_or_default();
        let (code, data) = before.split_at(self.end_offset.unwrap_or(before.len()));
        let mut text = code.to_owned();
        let mut preview = String::new();
        if let Some(rewrite) = &self.exclude_edit {
            text.splice(
                rewrite.edit.start..rewrite.edit.finish,
                rewrite.replacement.iter().copied(),
            );
            // Ruby can fold adjacent literals into one AST node with a shorter span.
            // Reparse before publishing and confirm the proposed edit preserved the rule list.
            let relative = self.path.strip_prefix(&self.root).expect("workspace file");
            let line = self.declarations[rewrite.index].line;
            let failure = || {
                Error::conflict(format!(
                    "{}:{line}: cannot safely update directory exclude rules; edit the declaration directly",
                    relative.display()
                ))
            };
            let inspected = inspect_ruby(&self.root, relative, &text).map_err(|_| failure())?;
            if inspected
                .declarations
                .get(rewrite.index)
                .and_then(|declaration| declaration.exclude.as_ref())
                != Some(&rewrite.expected)
            {
                return Err(failure());
            }
            writeln!(preview, "exclude: [{}]", ruby_patterns(&rewrite.expected)).unwrap();
        }
        if !self.additions.is_empty() && !text.is_empty() && !text.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.extend_from_slice(self.additions.as_bytes());
        text.extend_from_slice(data);
        preview.push_str(&self.additions);
        Ok(Some(DeclarationWrite { text, preview }))
    }

    pub(super) fn stage(&self, declaration: &DeclarationWrite) -> Result<Staged<'_>, Error> {
        let mode = self.current_mode()?;
        ensure_parents(
            &self.root,
            self.path.parent().expect("destination parent"),
            true,
        )?;
        let mut staged = Staged::new(
            &self.root,
            &self.path,
            &declaration.text,
            mode,
            self.before.is_some(),
        )?;
        staged.expected = self.before.as_deref();
        Ok(staged)
    }
}

pub(super) struct DeclarationWrite {
    text: Vec<u8>,
    pub preview: String,
}

fn inspect_ruby(root: &Path, relative: &Path, bytes: &[u8]) -> Result<Inspection, Error> {
    use std::process::{Command, Stdio};
    let code = format!(
        "{}\n{}",
        resources::read_text("src/build/secret_path.rb")?,
        resources::read_text("src/import_cli/inspect.rb")?,
    );
    let mut inspector = Command::new("ruby")
        .arg("--disable-gems")
        .env_remove("RUBYOPT")
        .args(["-e", &code, "--"])
        .arg(relative)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    inspector
        .stdin
        .take()
        .expect("piped Ruby input")
        .write_all(bytes)?;
    let inspected = inspector.wait_with_output()?;
    if !inspected.status.success() {
        return Err(Error::conflict(
            String::from_utf8_lossy(&inspected.stderr).trim().to_owned(),
        ));
    }
    Ok(serde_json::from_slice(&inspected.stdout).map_err(io::Error::other)?)
}

fn ruby_patterns(patterns: &[String]) -> String {
    patterns
        .iter()
        .map(|pattern| ruby_string(pattern))
        .collect::<Vec<_>>()
        .join(", ")
}

fn ruby_string(value: &str) -> String {
    let mut string = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' | '"' | '#' => {
                string.push('\\');
                string.push(ch);
            }
            ch if !ch.is_ascii() || ch.is_control() => {
                write!(string, "\\u{{{:x}}}", u32::from(ch)).unwrap()
            }
            _ => string.push(ch),
        }
    }
    string.push('"');
    string
}

pub(super) struct Copy {
    pub path: PathBuf,
    pub relative: String,
    pub stamp: source::FileStamp,
    pub replace: bool,
}

/// Paths are workspace-relative.
pub(super) struct TreeWrites {
    pub directories: Vec<PathBuf>,
    pub links: Vec<(PathBuf, String, bool)>,
    pub markers: Vec<PathBuf>,
}

pub(super) struct PreparedWrites {
    copies: Vec<Copy>,
    bytes: BTreeMap<String, zeroize::Zeroizing<Vec<u8>>>,
    tree: Option<TreeWrites>,
    declaration: Option<DeclarationWrite>,
}

impl PreparedWrites {
    pub(super) fn new(
        root: &Path,
        copies: Vec<Copy>,
        bytes: BTreeMap<String, zeroize::Zeroizing<Vec<u8>>>,
        managed: &Managed,
        mut tree: Option<TreeWrites>,
    ) -> Result<Self, Error> {
        let declaration = managed.render()?;
        let mut changed = Vec::new();
        for copy in copies {
            let content = bytes
                .get(&copy.relative)
                .ok_or_else(|| io::Error::other("missing source contents in import response"))?;
            let path = root.join(&copy.path);
            let mode = copy.stamp.mode | 0o400;
            if let Some(existing) = metadata(&path)?
                && copy.replace
                && existing.is_file()
                && existing.mode() & 0o7777 == mode
                && fs::read(&path).map_err(|error| at(&path, error))? == content.as_slice()
            {
                continue;
            }
            changed.push(copy);
        }
        if let Some(tree) = &mut tree {
            tree.links.retain(|(path, target, replace)| {
                !*replace
                    || !fs::read_link(root.join(path))
                        .is_ok_and(|old| old.as_os_str() == std::ffi::OsStr::new(target))
            });
        }
        Ok(Self {
            copies: changed,
            bytes,
            tree,
            declaration,
        })
    }

    pub(super) fn changes(&self, destination: &Path) -> super::Changes {
        let mut written_files: Vec<_> = self.copies.iter().map(|copy| copy.path.clone()).collect();
        if let Some(tree) = &self.tree {
            written_files.extend(tree.links.iter().map(|(path, _, _)| path.clone()));
            written_files.extend(tree.markers.iter().cloned());
        }
        if self.declaration.is_some() {
            written_files.push(destination.to_owned());
        }
        written_files.sort();
        super::Changes {
            written_files,
            declaration: self
                .declaration
                .as_ref()
                .map(|declaration| declaration.preview.clone()),
        }
    }

    pub(super) fn commit(self, root: &Path, managed: &Managed) -> Result<(), Error> {
        let mut directories = CreatedDirectories::default();
        let mut staged = Vec::new();
        directories.ensure(root, managed.path.parent().expect("destination parent"))?;
        let declaration = self
            .declaration
            .as_ref()
            .map(|text| managed.stage(text))
            .transpose()?;
        if let Some(tree) = &self.tree {
            for path in &tree.directories {
                directories.ensure(root, &root.join(path))?;
            }
            for (path, target, replace) in &tree.links {
                let path = root.join(path);
                directories.ensure(root, path.parent().expect("link parent"))?;
                staged.push(Staged::link(root, &path, target, *replace)?);
            }
        }
        for copy in self.copies {
            let bytes = self
                .bytes
                .get(&copy.relative)
                .expect("prepared source contents");
            let path = root.join(copy.path);
            directories.ensure(root, path.parent().expect("absolute resource path"))?;
            // A 0000 deployment still needs readable input in the workspace.
            let repository_mode = copy.stamp.mode | 0o400;
            staged.push(Staged::new(
                root,
                &path,
                bytes,
                repository_mode,
                copy.replace,
            )?);
        }
        if let Some(tree) = &self.tree {
            for path in &tree.markers {
                let path = root.join(path);
                staged.push(Staged::new(root, &path, &[], 0o644, false)?);
            }
        }
        managed.check_current()?;
        staged.extend(declaration);
        install_all(staged)?;
        directories.0.clear();
        Ok(())
    }
}

fn install_all(staged: Vec<Staged<'_>>) -> Result<(), Error> {
    let mut installed: Vec<Installed> = Vec::new();
    for entry in staged {
        match entry.publish() {
            Ok(change) => installed.push(change),
            Err(error) => {
                for change in installed.into_iter().rev() {
                    if let Err(cause) = change.undo() {
                        crate::output::eprint_error(crate::output::Color::Auto, &cause.1);
                    }
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct CreatedDirectories(Vec<PathBuf>);

impl CreatedDirectories {
    fn ensure(&mut self, root: &Path, path: &Path) -> Result<(), Error> {
        visit_parents(root, path, true, |created| self.0.push(created.to_owned()))
    }
}

impl Drop for CreatedDirectories {
    fn drop(&mut self) {
        for path in self.0.iter().rev() {
            // An external writer may have added a file; only roll back empty directories.
            let _ = fs::remove_dir(path);
        }
    }
}

fn changed(path: &Path) -> Error {
    Error::conflict(format!("{} changed during import", path.display()))
}

pub(super) struct Staged<'a> {
    root: &'a Path,
    file: TempPath,
    path: PathBuf,
    previous_link: Option<PathBuf>,
    replace: bool,
    expected: Option<&'a [u8]>,
}

impl<'a> Staged<'a> {
    fn new(
        root: &'a Path,
        path: &Path,
        bytes: &[u8],
        mode: u32,
        replace: bool,
    ) -> Result<Self, Error> {
        let mut file = NamedTempFile::new_in(path.parent().expect("destination parent"))
            .map_err(|error| at(path, error))?;
        file.write_all(bytes).map_err(|error| at(path, error))?;
        file.as_file()
            .set_permissions(Permissions::from_mode(mode))
            .map_err(|error| at(path, error))?;
        file.as_file().sync_all().map_err(|error| at(path, error))?;
        Ok(Self {
            root,
            file: file.into_temp_path(),
            path: path.to_owned(),
            previous_link: None,
            replace,
            expected: None,
        })
    }

    fn link(root: &'a Path, path: &Path, target: &str, replace: bool) -> Result<Self, Error> {
        let parent = path.parent().expect("link parent");
        let replacing_marker = replace
            && path.file_name().is_some_and(|name| name == ".keep")
            && metadata(path)?.is_some_and(|meta| meta.is_file() && meta.len() == 0);
        let previous_link = if replace && !replacing_marker {
            Some(fs::read_link(path).map_err(|_| changed(path))?)
        } else {
            None
        };
        let file = tempfile::Builder::new()
            .make_in(parent, |temporary| {
                std::os::unix::fs::symlink(target, temporary)
            })?
            .into_temp_path();
        Ok(Self {
            root,
            file,
            path: path.to_owned(),
            previous_link,
            replace,
            expected: replacing_marker.then_some(&[]),
        })
    }

    pub fn install(self) -> Result<(), Error> {
        self.publish().map(drop)
    }

    fn publish(self) -> Result<Installed, Error> {
        use nix::fcntl::{AT_FDCWD, RenameFlags, renameat2};
        let Self {
            root,
            file,
            path,
            replace,
            expected,
            previous_link,
        } = self;
        ensure_parents(root, path.parent().expect("destination parent"), false)?;
        let new = fs::symlink_metadata(&file)?;
        let old = if replace {
            let before = metadata(&path)?.ok_or_else(|| changed(&path))?;
            if let Some(previous) = previous_link {
                if fs::read_link(&path)?.as_os_str() != previous.as_os_str() {
                    return Err(changed(&path));
                }
            } else if !before.is_file() {
                return Err(changed(&path));
            }
            if let Some(expected) = expected
                && fs::read(&path).map_err(|e| at(&path, e))? != expected
            {
                return Err(changed(&path));
            }
            // The old object becomes our rollback copy, including a dangling
            // symlink or the original permissions on a protected regular file.
            let temporary: &Path = file.as_ref();
            renameat2(
                AT_FDCWD,
                temporary,
                AT_FDCWD,
                &path,
                RenameFlags::RENAME_EXCHANGE,
            )
            .map_err(|cause| at(&path, cause))?;
            Some(file)
        } else {
            file.persist_noclobber(&path)
                .map_err(|e| at(&path, e.error))?;
            None
        };
        Ok(Installed {
            path,
            old,
            inode: (new.dev(), new.ino()),
        })
    }
}

struct Installed {
    path: PathBuf,
    old: Option<TempPath>,
    inode: (u64, u64),
}

impl Installed {
    fn undo(self) -> Result<(), Error> {
        let stat = fs::symlink_metadata(&self.path)?;
        if (stat.dev(), stat.ino()) != self.inode {
            return Err(changed(&self.path));
        }
        if let Some(old) = self.old {
            old.persist(&self.path)
                .map_err(|e| at(&self.path, e.error))?;
        } else {
            fs::remove_file(self.path)?;
        }
        Ok(())
    }
}

pub(super) fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at(path, error)),
    }
}

pub(super) fn ensure_parents(root: &Path, parent: &Path, create: bool) -> Result<(), Error> {
    visit_parents(root, parent, create, |_| {})
}

fn visit_parents(
    root: &Path,
    parent: &Path,
    create: bool,
    mut created: impl FnMut(&Path),
) -> Result<(), Error> {
    let relative = parent.strip_prefix(root).expect("path inside workspace");
    let mut path = root.to_owned();
    for component in relative.components() {
        path.push(component);
        match metadata(&path)? {
            Some(meta) if meta.is_dir() => {}
            Some(_) => {
                return Err(Error::conflict(format!(
                    "{}: expected a real resource directory",
                    path.display()
                )));
            }
            None if create => {
                fs::create_dir(&path).map_err(|error| at(&path, error))?;
                created(&path);
            }
            None => break,
        }
    }
    Ok(())
}

pub(super) fn validate_copies(
    workspace: &Path,
    entry: &Path,
    copies: &mut [Copy],
) -> Result<(), Error> {
    let mut occupied: BTreeSet<&Path> = BTreeSet::from([entry]);
    for copy in copies {
        let path = workspace.join(&copy.path);
        ensure_parents(workspace, path.parent().expect("resource parent"), false)?;
        let existing = metadata(&path)?;
        if existing.is_some()
            && path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().ends_with(b".age"))
        {
            return Err(Error::conflict(format!(
                "{}: existing .age files require --secret to replace",
                path.display()
            )));
        }
        let allowed = existing
            .as_ref()
            .is_none_or(|metadata| copy.replace && metadata.is_file());
        if !allowed || !occupied.insert(&copy.path) {
            return Err(Error::conflict(format!(
                "{}: source name collision. Choose another name with --as",
                path.display()
            )));
        }
        // There may be a declaration for an old companion file that was removed.
        copy.replace = existing.is_some();
    }
    for path in &occupied {
        if path
            .ancestors()
            .skip(1)
            .any(|parent| occupied.contains(parent))
        {
            return Err(Error::conflict(format!(
                "{}: source name collision. Choose another name with --as",
                workspace.join(path).display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_import_restores_replaced_link_and_drops_new_directories() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let destination = root.join("old");
        std::os::unix::fs::symlink("missing", &destination).unwrap();
        let mut directories = CreatedDirectories::default();
        directories.ensure(root, &root.join("new/sub")).unwrap();
        let update = Staged::link(root, &destination, "updated", true).unwrap();
        let blocked = root.join("new/sub/raced");
        let create = Staged::new(root, &blocked, b"new", 0o600, false).unwrap();
        fs::write(&blocked, b"concurrent").unwrap();
        assert!(install_all(vec![update, create]).is_err());
        assert_eq!(fs::read_link(&destination).unwrap(), Path::new("missing"));
        assert_eq!(fs::read(&blocked).unwrap(), b"concurrent");
        fs::remove_file(blocked).unwrap();
        drop(directories);
        assert!(!root.join("new").exists());
    }

    #[test]
    fn staged_declaration_preserves_a_late_user_edit_or_deletion() {
        for remove in [false, true] {
            let workspace = tempfile::tempdir().unwrap();
            let relative = Path::new("shared.rb");
            let entry = workspace.path().join(relative);
            fs::write(&entry, "# before\n").unwrap();
            let mut ruby = Managed::open(workspace.path(), relative).unwrap();
            ruby.append(
                &Target {
                    path: "/tmp/tree".into(),
                    user: None,
                },
                &Resource::Directory { mode: 0o755 },
            );
            let declaration = ruby.render().unwrap().unwrap();
            let staged = ruby.stage(&declaration).unwrap();
            if remove {
                fs::remove_file(&entry).unwrap()
            } else {
                fs::write(&entry, "# my edit\n").unwrap()
            }
            assert!(staged.install().is_err());
            if remove {
                assert!(!entry.exists())
            } else {
                assert_eq!(fs::read(entry).unwrap(), b"# my edit\n")
            }
        }
    }
}
