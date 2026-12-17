use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Component, Path, PathBuf};

use dotm::build::{self, FileData, ModuleOrigin};

mod git;

pub(super) struct AdapterEdit {
    pub path: PathBuf,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    pub normalizes: bool,
}

pub(super) fn edit(
    workspace: &Path,
    host: &str,
    origin: &ModuleOrigin,
    before_config: &[u8],
    observed_config: &[u8],
) -> Result<AdapterEdit, String> {
    let (target, rewrite, equivalent) = match origin.name.as_str() {
        "builtin/dev/git" => (
            "~/.gitconfig",
            git::rewrite as Rewrite,
            git::equivalent as Equivalent,
        ),
        _ => return Err("this built-in module has no reverse adapter".into()),
    };
    let [call] = origin.calls.as_slice() else {
        return Err("reverse sync requires a single direct built-in module call".into());
    };
    if call.site.builtin || call.parent.is_some() || !call.feature_calls.is_empty() {
        return Err("reverse sync requires a single direct workspace module call".into());
    }

    let path = Path::new(&call.site.path);
    let workspace = fs::canonicalize(workspace)
        .map_err(|error| format!("cannot locate the workspace: {error}"))?;
    let before = read_source(&workspace, path)
        .map_err(|error| format!("{}:{}: {error}", call.site.path, call.site.line))?;
    let after = rewrite(
        &workspace,
        &before,
        call.site.line,
        origin.user.as_deref(),
        before_config,
        observed_config,
    )
    .map_err(|error| format!("{}:{}: {error}", call.site.path, call.site.line))?;

    let draft = tempfile::Builder::new()
        .prefix("dotm-pull-render-")
        .tempdir()
        .map_err(|error| format!("cannot prepare an isolated workspace: {error}"))?;
    let staged = fs::canonicalize(draft.path())
        .map_err(|error| format!("cannot locate the isolated workspace: {error}"))?;
    copy_directory(&workspace, &staged, &staged, true)
        .map_err(|error| format!("cannot copy the workspace for render verification: {error}"))?;
    if read_source(&staged, path).ok().as_deref() != Some(before.as_slice()) {
        return Err("the module call changed while preparing the render verification".into());
    }
    let candidate_path = staged.join(path);
    fs::remove_file(&candidate_path)
        .and_then(|()| fs::write(&candidate_path, &after))
        .map_err(|error| format!("cannot write the render candidate: {error}"))?;

    let evaluation = build::evaluate(&staged, host)
        .map_err(|_| "the candidate module call failed to render in the isolated workspace")?;
    let mut rendered = evaluation.declarations.iter().filter(|declaration| {
        declaration.kind == "file"
            && declaration.source.builtin
            && declaration.target_user == origin.user
            && declaration.arguments.first().and_then(|path| path.as_str()) == Some(target)
            && declaration.module_origin.as_ref().is_some_and(|candidate| {
                candidate.name == origin.name
                    && candidate.calls.len() == 1
                    && candidate.calls[0].site == call.site
                    && candidate.calls[0].parent.is_none()
                    && candidate.calls[0].feature_calls.is_empty()
            })
    });
    let candidate = rendered
        .next()
        .and_then(|declaration| declaration.content.as_ref());
    let Some(FileData::Plain { bytes }) = candidate.map(|content| &content.data) else {
        return Err("the candidate did not re-render the built-in module's file".into());
    };
    if rendered.next().is_some() || !equivalent(bytes, observed_config) {
        return Err("the re-rendered module file differs from the observed configuration".into());
    }

    Ok(AdapterEdit {
        path: path.to_owned(),
        before,
        after,
        normalizes: bytes != observed_config,
    })
}

type Rewrite = fn(&Path, &[u8], u64, Option<&str>, &[u8], &[u8]) -> Result<Vec<u8>, String>;
type Equivalent = fn(&[u8], &[u8]) -> bool;

fn read_source(workspace: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::other("expected a regular Ruby source inside the workspace");
    if path.extension() != Some(OsStr::new("rb")) {
        return Err(invalid());
    }
    let mut directory = workspace.to_owned();
    let mut components = path.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        directory.push(name);
        let metadata = fs::symlink_metadata(&directory)?;
        if components.peek().is_some() {
            if !metadata.is_dir() {
                return Err(invalid());
            }
        } else if metadata.is_file() {
            return fs::read(directory);
        }
    }
    Err(invalid())
}

fn copy_directory(source: &Path, destination: &Path, staged: &Path, root: bool) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        if path == staged || (root && entry.file_name() == ".git") {
            continue;
        }
        let output = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&output)?;
            copy_directory(&path, &output, staged, false)?;
        } else if kind.is_file() {
            fs::copy(&path, &output)?;
        } else if kind.is_symlink() {
            symlink(fs::read_link(path)?, output)?;
        }
    }
    Ok(())
}
