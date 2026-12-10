use std::io::{self, Write};
use std::path::Path;

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::build::{Evaluation, FileData, FileFragment, SecretFormat};
use dotm::secrets::workspace::{SecretItem, SecretWrite, authorized_recipients, write_secret_then};

use super::{EntryKind, Error, Owner, Plan, Reader, Request, Resource, Target, managed, source};

impl Plan<'_> {
    pub(super) fn import_secret(
        &mut self,
        workspace: &Path,
        reader: &Reader,
        evaluations: &mut [Evaluation],
        output: &mut impl Write,
    ) -> Result<(), Error> {
        let [entry] = self.inv.scan.entries.as_slice() else {
            return Err(Error::usage("--secret requires a single regular file"));
        };
        let EntryKind::File { stamp } = &entry.kind else {
            return Err(Error::usage("--secret requires a single regular file"));
        };
        if !entry.relative.is_empty() {
            return Err(io::Error::other("invalid source inventory").into());
        }
        let path = source::absolute(Path::new(&self.inv.path))
            .ok_or_else(|| io::Error::other("source returned invalid absolute path"))?;
        let mut target = self.resolve_target(&path)?;
        if self.options.user.is_some() {
            target.user = Some(self.inv.scope_user.clone());
        }
        let item = SecretItem {
            name: self
                .options
                .secret
                .expect("selected secret import")
                .to_owned(),
            user: target.user.clone(),
        };
        if !item.valid() {
            return Err(Error::usage("invalid secret item name or user"));
        }
        let Some(Owner::Host(host)) = self.owner else {
            return Err(Error::usage("--secret requires a host destination"));
        };
        let evaluation = evaluations
            .iter_mut()
            .find(|evaluation| evaluation.host == host)
            .ok_or_else(|| {
                Error::usage(format!(
                    "no host entry for {host} to determine secret authorization"
                ))
            })?;
        let secret_dir = Path::new("hosts").join(host).join("secrets");
        let ciphertext = secret_dir.join(item.relative_path());
        let metadata = secret_dir.join("metadata.json");
        validate_workspace_landing(workspace, &ciphertext, &metadata)?;
        let item_exists = managed::metadata(&workspace.join(&ciphertext))?.is_some();
        let already_declared =
            self.check_secret_declarations(evaluation, &target, &path, &item, item_exists)?;
        self.inv.ensure_separate(
            workspace,
            [ciphertext.as_path(), metadata.as_path()].into_iter(),
        )?;
        if item_exists && !already_declared {
            return Err(Error::conflict(format!(
                "{}: item already exists; select its existing declaration or choose another secret name",
                ciphertext.display()
            )));
        }
        let recipients = authorized_recipients(workspace, evaluation, &item)?;
        if !already_declared {
            self.managed.append(
                &target,
                &Resource::Secret {
                    item: item.clone(),
                    mode: stamp.mode,
                },
            );
        }
        // Validate and stage the declaration before asking the source to encrypt the file.
        let declaration = self.managed.stage()?;
        let encoded: String = reader.request(Request::Encrypt {
            path: self.inv.path.clone(),
            stamp: stamp.clone(),
            recipients: recipients.clone(),
        })?;
        let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
        validate_workspace_landing(workspace, &ciphertext, &metadata)?;
        self.managed.check_current()?;
        write_secret_then(
            workspace,
            evaluation,
            &item,
            SecretWrite::Ciphertext {
                bytes: &bytes,
                recipients: &recipients,
                replace: already_declared,
            },
            || match declaration {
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
        writeln!(
            output,
            "Imported encrypted file to {}",
            ciphertext.display()
        )?;
        Ok(())
    }

    fn check_secret_declarations(
        &self,
        evaluation: &Evaluation,
        target: &Target,
        path: &Path,
        item: &SecretItem,
        item_exists: bool,
    ) -> Result<bool, Error> {
        self.ensure_unambiguous(target, path)?;
        let mut already_declared = false;
        for decl in &self.managed.declarations {
            let matches_target = self.match_static(decl, target, path);
            let same_file = matches_target && decl.secret.as_ref() == Some(item);
            if !same_file && (matches_target || decl.secret_uses.contains(item)) {
                return Err(Error::conflict(format!(
                    "{}:{}: secret import conflicts with an existing declaration",
                    self.entry, decl.line
                )));
            }
            if decl.uncertain_secret
                && !evaluation.declarations.iter().any(|active| {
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
        for declaration in &evaluation.declarations {
            let owned = declaration.source.is_workspace_file(self.entry);
            let matches_target = self.matches(declaration, target, path);
            let fragments = match declaration.content.as_ref().map(|content| &content.data) {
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
            if !same_file
                && (shares_secret
                    || matches_target
                        && applies_to_file
                        && (owned || declaration.source.builtin || !fragments.is_empty()))
            {
                return Err(Error::conflict(format!(
                    "{}:{}: secret import conflicts with an existing declaration",
                    declaration.source.path, declaration.source.line,
                )));
            }
            already_declared |= same_file;
        }
        Ok(already_declared)
    }
}

fn validate_workspace_landing(
    workspace: &Path,
    ciphertext: &Path,
    metadata: &Path,
) -> Result<(), Error> {
    for relative in [ciphertext, metadata] {
        let path = workspace.join(relative);
        managed::ensure_parents(
            workspace,
            path.parent().expect("secret entry has a parent"),
            false,
        )?;
        if managed::metadata(&path)?.is_some_and(|entry| !entry.is_file()) {
            return Err(Error::conflict(format!(
                "{}: expected a regular workspace file",
                relative.display()
            )));
        }
    }
    Ok(())
}
