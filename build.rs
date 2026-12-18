use std::path::Path;
use std::process::Command;

fn main() {
    let commit = git_commit().unwrap_or_else(|| "unknown".into());
    println!("cargo::rustc-env=DOTM_GIT_COMMIT={commit}");
}

fn git_commit() -> Option<String> {
    let dot_git = Path::new(".git");
    if !dot_git.is_dir() {
        // Linked worktrees have a .git pointer file.
        watch(dot_git);
    }
    if !dot_git.exists() {
        return None;
    }

    let directories = git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-dir",
        "--git-common-dir",
    ])?;
    let (git_dir, common_dir) = directories.split_once('\n')?;
    let git_dir = Path::new(git_dir);
    let common_dir = Path::new(common_dir);
    watch(&git_dir.join("HEAD"));

    let common_tables = common_dir.join("reftable/tables.list");
    if common_tables.is_file() {
        watch(&common_tables);
        if git_dir != common_dir {
            watch(&git_dir.join("reftable/tables.list"));
        }
    } else if let Some(branch) = git(&["symbolic-ref", "--quiet", "HEAD"]) {
        let loose_ref = common_dir.join(branch);
        if loose_ref.is_file() {
            watch(&loose_ref);
        } else {
            // Watch the parent of an absent ref so creating a loose ref after
            // a commit to a packed branch also invalidates the build.
            if let Some(directory) = loose_ref.ancestors().skip(1).find(|path| path.is_dir()) {
                watch(directory);
            }
            let packed_refs = common_dir.join("packed-refs");
            if packed_refs.is_file() {
                watch(&packed_refs);
            }
        }
    }

    git(&["rev-parse", "--verify", "HEAD^{commit}"])
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("--git-dir=.git")
        .env_remove("GIT_COMMON_DIR")
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8(output.stdout)
            .ok()?
            .trim_end_matches('\n')
            .into(),
    )
}

fn watch(path: &Path) {
    println!("cargo::rerun-if-changed={}", path.display());
}
