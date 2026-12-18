use std::collections::HashSet;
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
    } else {
        watch_ref_chain(common_dir)?;
    }

    git(&["rev-parse", "--verify", "HEAD^{commit}"])
}

fn watch_ref_chain(common_dir: &Path) -> Option<()> {
    let mut reference = String::from("HEAD");
    let mut seen = HashSet::new();
    // Every symbolic ref can be redirected independently of its target.
    while let Some(target) = git(&["symbolic-ref", "--quiet", "--no-recurse", &reference]) {
        if !seen.insert(reference) {
            break;
        }
        let path = git(&["rev-parse", "--path-format=absolute", "--git-path", &target])?;
        let loose_ref = Path::new(&path);
        if loose_ref.is_file() {
            watch(loose_ref);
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
            break;
        }
        reference = target;
    }
    Some(())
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
