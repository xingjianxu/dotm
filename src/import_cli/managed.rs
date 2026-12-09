use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use dotm::secrets::workspace::SecretItem;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use tempfile::NamedTempFile;

use super::Error;
use super::source::{self, at};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub path: String,
    pub user: Option<String>,
}

pub(super) enum Resource {
    File { source: PathBuf, mode: u32 },
    Secret { item: SecretItem, mode: u32 },
    Directory { mode: u32 },
    Symlink { to: String },
}

#[derive(Deserialize)]
pub(super) struct StaticDeclaration {
    pub kind: String,
    pub path: Option<String>,
    pub user: Option<String>,
    pub source: Option<String>,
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

pub(super) struct Managed {
    root: PathBuf,
    path: PathBuf,
    before: Option<Vec<u8>>,
    additions: String,
    pub declarations: Vec<StaticDeclaration>,
    end_offset: Option<usize>,
}

impl Managed {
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
            use std::process::{Command, Stdio};
            let mut inspector = Command::new("ruby")
                .arg("--disable-gems")
                .env_remove("RUBYOPT")
                .args(["-e", include_str!("inspect.rb"), "--"])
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
            serde_json::from_slice(&inspected.stdout).map_err(io::Error::other)?
        } else {
            Inspection::default()
        };
        Ok(Self {
            root: root.to_owned(),
            path,
            before,
            additions: String::new(),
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
            Resource::Secret { item, mode } => {
                let name = ruby_string(&item.name);
                let scope = if item.user.is_none() {
                    ", scope: :host"
                } else {
                    ""
                };
                format!("file({path}, content: secret({name}{scope}), mode: 0o{mode:o})")
            }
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

    pub fn stage(&self) -> Result<Option<Staged<'_>>, Error> {
        let mode = self.current_mode()?;
        if self.additions.is_empty() {
            return Ok(None);
        }
        ensure_parents(
            &self.root,
            self.path.parent().expect("destination parent"),
            true,
        )?;
        let before = self.before.as_deref().unwrap_or_default();
        let (code, data) = before.split_at(self.end_offset.unwrap_or(before.len()));
        let mut text = code.to_owned();
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.extend_from_slice(self.additions.as_bytes());
        text.extend_from_slice(data);
        let mut staged = Staged::new(&self.root, &self.path, &text, mode, self.before.is_some())?;
        staged.expected = self.before.as_deref();
        Ok(Some(staged))
    }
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

pub(super) fn commit(
    root: &Path,
    copies: Vec<Copy>,
    bytes: BTreeMap<String, String>,
    managed: &Managed,
) -> Result<(), Error> {
    let declaration = managed.stage()?;
    let mut staged = Vec::new();
    for copy in copies {
        let encoded = bytes
            .get(&copy.relative)
            .ok_or_else(|| io::Error::other("missing source contents in import response"))?;
        let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
        let path = root.join(copy.path);
        ensure_parents(root, path.parent().expect("absolute resource path"), true)?;
        // The initiating account must be able to build a package from a
        // protected source, including when its deployed mode has no read bit.
        let repository_mode = copy.stamp.mode | 0o400;
        if let Some(existing) = metadata(&path)?
            && copy.replace
            && existing.is_file()
            && existing.mode() & 0o7777 == repository_mode
            && fs::read(&path).map_err(|error| at(&path, error))? == bytes
        {
            continue;
        }
        staged.push(Staged::new(
            root,
            &path,
            &bytes,
            repository_mode,
            copy.replace,
        )?);
    }
    staged.extend(declaration);

    let prepared = staged
        .into_iter()
        .map(|entry| {
            let backup = if entry.replace {
                let backup = NamedTempFile::new_in(entry.path.parent().expect("file parent"))?;
                fs::copy(&entry.path, backup.path()).map_err(|error| at(&entry.path, error))?;
                Some(backup)
            } else {
                None
            };
            Ok::<_, Error>((entry, backup))
        })
        .collect::<Result<Vec<_>, _>>()?;
    managed.check_current()?;
    let mut installed: Vec<(PathBuf, Option<NamedTempFile>)> = Vec::new();
    for (entry, backup) in prepared {
        let path = entry.path.clone();
        if let Err(error) = entry.install() {
            for (path, backup) in installed.into_iter().rev() {
                let result = if let Some(backup) = backup {
                    backup
                        .persist(&path)
                        .map(|_| ())
                        .map_err(|error| error.error)
                } else {
                    fs::remove_file(&path)
                };
                if let Err(error) = result {
                    eprintln!("dotm: {}", at(&path, error));
                }
            }
            return Err(error);
        }
        installed.push((path, backup));
    }
    Ok(())
}

fn changed(path: &Path) -> Error {
    Error::conflict(format!("{} changed during import", path.display()))
}

pub(super) struct Staged<'a> {
    root: &'a Path,
    file: NamedTempFile,
    path: PathBuf,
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
            file,
            path: path.to_owned(),
            replace,
            expected: None,
        })
    }

    pub fn install(self) -> Result<(), Error> {
        let Self {
            root,
            file,
            path,
            replace,
            expected,
        } = self;
        ensure_parents(root, path.parent().expect("destination parent"), false)?;
        let actual = metadata(&path)?;
        if replace && actual.as_ref().is_none_or(|meta| !meta.is_file()) {
            return Err(changed(&path));
        }
        if let Some(expected) = expected
            && fs::read(&path).map_err(|e| at(&path, e))? != expected
        {
            return Err(changed(&path));
        }
        if replace {
            file.persist(&path)
        } else {
            file.persist_noclobber(&path)
        }
        .map_err(|error| at(&path, error.error))?;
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
            None if create => fs::create_dir(&path).map_err(|error| at(&path, error))?,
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

pub(super) fn lock(root: &Path) -> io::Result<nix::fcntl::Flock<File>> {
    use nix::fcntl::{Flock, FlockArg};
    Flock::lock(File::open(root)?, FlockArg::LockExclusive).map_err(|(_, error)| at(root, error))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let staged = ruby.stage().unwrap().unwrap();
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
