use std::io::{self, Write};
use std::path::Path;

use base64::{Engine, engine::general_purpose::STANDARD};
use dotm::build::{Evaluation, FileData, FileFragment};
use dotm::secrets::workspace::{SecretItem, SecretWrite, authorized_recipients, write_secret};

use super::{EntryKind, Error, Plan, Reader, Request, Resource, managed, source};

impl Plan<'_> {
    pub(super) fn import_secret(
        &mut self,
        workspace: &Path,
        reader: &Reader,
        evaluations: &mut [Evaluation],
        output: &mut impl Write,
    ) -> Result<(), Error> {
        let [entry] = self.inv.entries.as_slice() else {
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
            target.user.clone_from(&self.inv.scope_user);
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
        let evaluation = evaluations.first_mut().expect("owner host evaluated");
        let imports = self.resources.join("imports.rb");
        let mut handwritten = false;
        for declaration in &evaluation.declarations {
            let owned = declaration.source.path == self.entry
                || Path::new(&declaration.source.path) == imports;
            let matches_target = self.matches(declaration, &target, &path);
            let fragments = match declaration.content.as_ref().map(|content| &content.data) {
                Some(FileData::Sensitive { fragments }) => fragments.as_slice(),
                _ => &[],
            };
            let same_file = matches_target
                && owned
                && matches!(fragments, [FileFragment::Secret { item: existing, .. }] if *existing == item);
            let shares_secret = fragments.iter().any(|fragment| {
                matches!(fragment, FileFragment::Secret { item: existing, .. } if *existing == item)
            });
            let applies_to_file =
                matches!(declaration.kind.as_str(), "file" | "directory" | "symlink");
            if !same_file
                && (shares_secret
                    || matches_target && applies_to_file && (owned || !fragments.is_empty()))
            {
                return Err(Error::conflict(format!(
                    "{}:{}: secret import conflicts with an existing declaration",
                    declaration.source.path, declaration.source.line,
                )));
            }
            handwritten |= same_file && declaration.source.path == self.entry;
        }
        if let Some(existing) = self.managed.records.get(&target)
            && !matches!(existing, Resource::Secret { item: existing, .. } if *existing == item)
        {
            return Err(Error::conflict(
                "target already has a different managed import",
            ));
        }
        let secret_dir = self.resources.join("secrets");
        let ciphertext = secret_dir.join(item.relative_path());
        let metadata = secret_dir.join("metadata.json");
        validate_workspace_landing(workspace, &ciphertext, &metadata)?;
        let recipients = authorized_recipients(workspace, evaluation, &item)?;
        if !handwritten {
            self.managed.records.insert(
                target,
                Resource::Secret {
                    item: item.clone(),
                    mode: stamp.mode,
                },
            );
            managed::ensure_parents(workspace, &workspace.join(self.resources), true)?;
        }
        // Check the managed entry and stage only its Ruby declarations before
        // requesting source data. The source sends age ciphertext exclusively.
        let declaration = self.managed.stage()?;
        let encoded: String = reader.request(Request::Encrypt {
            path: self.inv.path.clone(),
            stamp: stamp.clone(),
            recipients: recipients.clone(),
        })?;
        let bytes = STANDARD.decode(encoded).map_err(io::Error::other)?;
        validate_workspace_landing(workspace, &ciphertext, &metadata)?;
        write_secret(
            workspace,
            evaluation,
            &item,
            SecretWrite::Ciphertext {
                bytes: &bytes,
                recipients: &recipients,
            },
        )?;
        if let Some(declaration) = declaration {
            declaration.install()?;
        }
        writeln!(
            output,
            "Imported encrypted file to {}",
            ciphertext.display()
        )?;
        Ok(())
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
