use std::fs;
use std::io::{self, BufReader, Cursor};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use dotm::build::{ContentOrigin, Evaluation, Excludes, FileData, FileFragment, SecretFormat};
use dotm::secrets::workspace::{
    SecretItem, SecretWrite, check_ciphertext_header, public_key, write_secret_then,
};

use super::{
    Changes, EntryKind, Error, Plan, Reader, Request, Resource, Target, destination, managed,
    source,
};

impl Plan<'_> {
    pub(super) fn import_secret(
        &mut self,
        workspace: &Path,
        reader: &Reader,
        evaluations: &[Evaluation],
        dry_run: bool,
    ) -> Result<Changes, Error> {
        let [entry] = self.inv.scan.entries.as_slice() else {
            return Err(Error::usage("--secret 需要单个常规文件"));
        };
        let EntryKind::File { stamp } = &entry.kind else {
            return Err(Error::usage("--secret 需要单个常规文件"));
        };
        if !entry.relative.is_empty() {
            return Err(io::Error::other("来源清单无效").into());
        }
        let path = source::absolute(Path::new(&self.inv.path))
            .ok_or_else(|| io::Error::other("来源返回的绝对路径无效"))?;
        let mut target = self.resolve_target(&path)?;
        if self.options.user.is_some() {
            target.user = Some(self.inv.scope_user.clone());
        }
        let item = self
            .options
            .secret
            .as_ref()
            .expect("selected secret import");
        let ciphertext = PathBuf::from(item.relative_path());
        let entry_path = Path::new(self.entry);
        if entry_path.starts_with(&ciphertext) || ciphertext.starts_with(entry_path) {
            return Err(Error::conflict(format!(
                "{}: ciphertext destination overlaps the Ruby declaration",
                ciphertext.display()
            )));
        }
        let item_exists = validate_workspace_landing(workspace, &ciphertext)?;
        let already_declared =
            self.check_secret_declarations(evaluations, &target, &path, item, item_exists)?;
        source::ensure_separate(self.inv, workspace, std::iter::once(ciphertext.as_path()))?;
        if item_exists && !already_declared {
            return Err(Error::conflict(format!(
                "{}: ciphertext already exists. Select its existing declaration or choose another secret path",
                ciphertext.display()
            )));
        }
        let recipient = public_key(workspace)?;
        if !already_declared {
            self.managed.append(
                &target,
                &Resource::Secret {
                    reference: relative_reference(entry_path, &ciphertext)?,
                    mode: stamp.mode,
                },
            );
        }
        let declaration = self.managed.render()?;
        let staged = if dry_run {
            None
        } else {
            declaration
                .as_ref()
                .map(|text| self.managed.stage(text))
                .transpose()?
        };
        let bytes = reader.request(Request::Encrypt {
            path: self.inv.path.clone(),
            stamp: stamp.clone(),
            recipient: recipient.clone(),
        })?;
        let landed = validate_workspace_landing(workspace, &ciphertext)?;
        self.managed.check_current()?;
        if dry_run {
            if landed != item_exists || public_key(workspace)? != recipient {
                return Err(Error::conflict(
                    "工作区密文或公钥在导入预演期间发生变化，请重试",
                ));
            }
            if landed {
                let path = workspace.join(&ciphertext);
                let existing = fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                    .open(&path)?;
                if !existing.metadata()?.is_file() {
                    return Err(Error::conflict(format!(
                        "{}: expected a regular workspace file",
                        ciphertext.display()
                    )));
                }
                check_ciphertext_header(BufReader::new(existing), Some(&recipient))
                    .map_err(|error| source::at(&ciphertext, error))?;
            }
            check_ciphertext_header(Cursor::new(bytes.as_slice()), Some(&recipient))?;
        } else {
            write_secret_then(
                workspace,
                item,
                SecretWrite::Ciphertext {
                    bytes: &bytes,
                    recipient: &recipient,
                    replace: already_declared,
                },
                || match staged {
                    Some(edit) => edit.install().map_err(|err| {
                        io::Error::new(
                            if err.0 == 4 {
                                io::ErrorKind::AlreadyExists
                            } else {
                                io::ErrorKind::Other
                            },
                            err.1,
                        )
                    }),
                    None => Ok(()),
                },
            )
            .map_err(|error| match error.kind() {
                io::ErrorKind::AlreadyExists => Error::conflict(error.to_string()),
                _ => error.into(),
            })?;
        }
        let mut written_files = vec![ciphertext];
        if declaration.is_some() {
            written_files.push(PathBuf::from(self.entry));
            written_files.sort();
        }
        Ok(Changes {
            written_files,
            declaration: declaration.map(|write| write.preview),
        })
    }

    fn check_secret_declarations(
        &self,
        evaluations: &[Evaluation],
        target: &Target,
        path: &Path,
        item: &SecretItem,
        item_exists: bool,
    ) -> Result<bool, Error> {
        self.ensure_unambiguous(target, path)?;
        let workspace = self.managed.workspace().canonicalize()?;
        let ciphertext = Path::new(&item.name);
        let absolute_ciphertext = workspace.join(ciphertext);
        let uses_ciphertext = |candidate: &Path| {
            candidate == ciphertext
                || fs::canonicalize(workspace.join(candidate))
                    .is_ok_and(|absolute| absolute == absolute_ciphertext)
        };
        let companion = |name| {
            destination::declared_source(self.resources, name).map(|path| self.resources.join(path))
        };
        let mut already_declared = false;
        for decl in &self.managed.declarations {
            let matches_target = self.match_static(decl, target, path);
            let same_file = matches_target && decl.secret.as_ref() == Some(item);
            let shares_companion = [&decl.source, &decl.metadata, &decl.template]
                .into_iter()
                .filter_map(|name| companion(name.as_deref()?))
                .any(|path| uses_ciphertext(&path));
            let shares_tree = decl.recursive
                && decl
                    .source
                    .as_deref()
                    .and_then(companion)
                    // Use the effective excludes for evaluated trees below.
                    .filter(|root| {
                        !evaluations.iter().any(|evaluation| {
                            evaluation
                                .inputs
                                .workspace_directory_sources()
                                .any(|(source, site)| {
                                    site.is_workspace_file(self.entry)
                                        && site.line == decl.line as u64
                                        && Path::new(source) == root
                                })
                        })
                    })
                    .is_some_and(|root| {
                        tree_includes(
                            ciphertext,
                            &root,
                            decl.exclude.as_deref().unwrap_or_default(),
                        )
                    });
            if shares_companion
                || shares_tree
                || !same_file && (matches_target || decl.secret_uses.contains(item))
            {
                return Err(Error::conflict(format!(
                    "{}:{}: secret import conflicts with an existing declaration for {}",
                    self.entry,
                    decl.line,
                    ciphertext.display(),
                )));
            }
            if decl.uncertain_secret
                && !evaluations
                    .iter()
                    .flat_map(|evaluation| &evaluation.declarations)
                    .any(|active| {
                        active.source.is_workspace_file(self.entry)
                            && active.source.line == decl.line as u64
                            && active.content.is_some()
                    })
                && item_exists
            {
                return Err(Error::conflict(format!(
                    "{}:{}: cannot determine whether this content also uses secret {:?}",
                    self.entry, decl.line, item.name
                )));
            }
            already_declared |= same_file;
        }
        for (root, site, _, exclude) in evaluations
            .iter()
            .flat_map(|evaluation| evaluation.inputs.workspace_trees())
        {
            if tree_includes(ciphertext, Path::new(root), exclude) {
                return Err(Error::conflict(format!(
                    "{}:{}: secret import conflicts with an existing directory declaration for {}",
                    site.path,
                    site.line,
                    ciphertext.display(),
                )));
            }
        }
        for declaration in evaluations
            .iter()
            .flat_map(|evaluation| &evaluation.declarations)
        {
            let owned = declaration.source.is_workspace_file(self.entry);
            let matches_target = self.matches(declaration, target, path);
            let content = declaration.content.as_ref();
            let shares_companion = !declaration.source.builtin
                && matches!(content.map(|content| &content.origin),
                    Some(ContentOrigin::Source { path } | ContentOrigin::Template { path })
                        if uses_ciphertext(Path::new(path)));
            let fragments = match content.map(|content| &content.data) {
                Some(FileData::Sensitive { fragments }) => fragments.as_slice(),
                _ => &[],
            };
            let same_file = matches_target
                && owned
                && matches!(
                    fragments,
                    [FileFragment::Secret {
                        item: existing,
                        format: SecretFormat::Raw,
                        ..
                    }] if existing == item
                );
            let shares_secret = fragments.iter().any(|fragment| {
                matches!(fragment, FileFragment::Secret { item: existing, .. } if existing == item)
            });
            let applies_to_file =
                matches!(declaration.kind.as_str(), "file" | "directory" | "symlink");
            if shares_companion
                || !same_file
                    && (shares_secret
                        || matches_target
                            && applies_to_file
                            && (owned || declaration.source.builtin || !fragments.is_empty()))
            {
                return Err(Error::conflict(format!(
                    "{}:{}: secret import conflicts with an existing declaration for {}",
                    declaration.source.path,
                    declaration.source.line,
                    ciphertext.display(),
                )));
            }
            already_declared |= same_file;
        }
        for evaluation in evaluations {
            if let Some(resource) = evaluation
                .inputs
                .resource_reads
                .iter()
                .find(|path| uses_ciphertext(Path::new(path)))
            {
                return Err(Error::conflict(format!(
                    "{}: secret import conflicts with workspace resource {resource:?} used by host {:?}",
                    ciphertext.display(),
                    evaluation.host,
                )));
            }
        }
        self.check_configuration_input(ciphertext, evaluations)?;
        Ok(already_declared)
    }
}

fn tree_includes(ciphertext: &Path, root: &Path, exclude: &[String]) -> bool {
    ciphertext.strip_prefix(root).is_ok_and(|relative| {
        Excludes::new(exclude).map_or(true, |excludes| !excludes.matches_or_ancestor(relative))
    })
}

fn relative_reference(entry: &Path, ciphertext: &Path) -> Result<String, Error> {
    let directory = entry.parent().expect("Ruby destination parent");
    let common = directory
        .ancestors()
        .find(|ancestor| ciphertext.starts_with(ancestor))
        .expect("two workspace-relative paths share the root");
    let parents = directory.strip_prefix(common).expect("common ancestor");
    let tail = ciphertext.strip_prefix(common).expect("common ancestor");
    let mut path: PathBuf = parents.components().map(|_| "..").collect();
    path.push(tail);
    let reference = source::utf8(&path)?;
    if reference.starts_with("@/") {
        return Ok(format!("./{reference}"));
    }
    Ok(reference.to_owned())
}

fn validate_workspace_landing(workspace: &Path, ciphertext: &Path) -> Result<bool, Error> {
    let path = workspace.join(ciphertext);
    managed::ensure_parents(
        workspace,
        path.parent().expect("secret entry has a parent"),
        false,
    )?;
    match managed::metadata(&path)? {
        Some(entry) if entry.is_file() => Ok(true),
        None => Ok(false),
        Some(_) => Err(Error::conflict(format!(
            "{}: expected a regular workspace file",
            ciphertext.display(),
        ))),
    }
}
