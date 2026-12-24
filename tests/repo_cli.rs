#[path = "support/workspace.rs"]
mod test_workspace;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use age::secrecy::ExposeSecret;

fn dotm(xdg: &Path) -> Command {
    let mut cmd = test_workspace::dotm(xdg.parent().unwrap());
    cmd.env("XDG_CONFIG_HOME", xdg)
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: stdout={}, stderr={}",
        cwd.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct Fixture {
    _temp: tempfile::TempDir,
    xdg: PathBuf,
    bare: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let xdg = temp.path().join("xdg");
        fs::create_dir_all(&xdg).unwrap();
        let seed = temp.path().join("seed");
        let bare = temp.path().join("remote.git");
        let repo = temp.path().join("workspace");

        fs::create_dir_all(seed.join("hosts")).unwrap();
        fs::write(seed.join("hosts/lab.rb"), "# initial\n").unwrap();
        git(&seed, &["init", "-b", "main"]);
        git(&seed, &["add", "."]);
        git(&seed, &["commit", "-m", "init"]);

        let status = Command::new("git")
            .args(["clone", "--bare"])
            .arg(&seed)
            .arg(&bare)
            .status()
            .unwrap();
        assert!(status.success());

        let status = Command::new("git")
            .args(["clone"])
            .arg(&bare)
            .arg(&repo)
            .status()
            .unwrap();
        assert!(status.success());

        Self {
            _temp: temp,
            xdg,
            bare,
            repo,
        }
    }

    fn root(&self) -> &Path {
        self._temp.path()
    }
}

#[test]
fn commits_and_pushes_single_and_multiple_files_with_default_messages() {
    let fx = Fixture::new();

    fs::write(fx.repo.join("hosts/lab.rb"), "# updated 1\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "--color", "never"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        git(&fx.bare, &["log", "-1", "--format=%s"]),
        "dotm: update hosts/lab.rb"
    );
    assert_eq!(
        git(&fx.repo, &["rev-parse", "HEAD"]),
        git(&fx.bare, &["rev-parse", "main"])
    );

    fs::write(fx.repo.join("hosts/a.rb"), "# a\n").unwrap();
    fs::write(fx.repo.join("hosts/b.rb"), "# b\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        git(&fx.bare, &["log", "-1", "--format=%s"]),
        "dotm: update hosts/a.rb (+1 file)"
    );

    fs::write(fx.repo.join("hosts/c.rb"), "# c\n").unwrap();
    fs::write(fx.repo.join("hosts/d.rb"), "# d\n").unwrap();
    fs::write(fx.repo.join("hosts/e.rb"), "# e\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        git(&fx.bare, &["log", "-1", "--format=%s"]),
        "dotm: update hosts/c.rb (+2 files)"
    );
}

#[test]
fn supports_custom_message_with_short_and_long_flags() {
    let fx = Fixture::new();

    fs::write(fx.repo.join("hosts/lab.rb"), "# m1\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "-m", "chore: first custom message"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        git(&fx.bare, &["log", "-1", "--format=%s"]),
        "chore: first custom message"
    );

    fs::write(fx.repo.join("hosts/lab.rb"), "# m2\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "--message", "chore: second custom message"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        git(&fx.bare, &["log", "-1", "--format=%s"]),
        "chore: second custom message"
    );
}

#[test]
fn no_push_works_without_upstream_and_on_unborn_branch() {
    let temp = tempfile::tempdir().unwrap();
    let xdg = temp.path().join("xdg");
    let repo = temp.path().join("unborn");
    fs::create_dir_all(repo.join("hosts")).unwrap();
    fs::write(repo.join("hosts/lab.rb"), "# first\n").unwrap();
    git(&repo, &["init", "-b", "main"]);

    let out = dotm(&xdg)
        .current_dir(&repo)
        .args(["repo", "push", "--no-push"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "dotm: update hosts/lab.rb"
    );

    let fx = Fixture::new();
    let remote_before = git(&fx.bare, &["rev-parse", "main"]);
    git(&fx.repo, &["branch", "--unset-upstream"]);
    fs::write(fx.repo.join("hosts/lab.rb"), "# local only\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "--no-push"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(git(&fx.bare, &["rev-parse", "main"]), remote_before);
    assert_eq!(git(&fx.repo, &["rev-list", "--count", "HEAD"]), "2");
}

#[test]
fn dry_run_does_not_modify_index_head_or_remote() {
    let fx = Fixture::new();
    fs::write(fx.repo.join("hosts/lab.rb"), "# pending\n").unwrap();
    fs::write(fx.repo.join("hosts/extra.rb"), "# extra\n").unwrap();
    let index_before = fs::read(fx.repo.join(".git/index")).unwrap();
    let head_before = git(&fx.repo, &["rev-parse", "HEAD"]);
    let remote_before = git(&fx.bare, &["rev-parse", "main"]);

    for extra_args in [&[][..], &["--no-push"][..]] {
        let mut args = vec!["repo", "push", "--dry-run", "--color", "never"];
        args.extend_from_slice(extra_args);
        let out = dotm(&fx.xdg)
            .current_dir(&fx.repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("预演提交"), "stdout: {stdout}");
        assert!(stdout.contains("hosts/extra.rb"), "stdout: {stdout}");
    }

    assert_eq!(fs::read(fx.repo.join(".git/index")).unwrap(), index_before);
    assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git(&fx.bare, &["rev-parse", "main"]), remote_before);
}

#[test]
fn clean_workspace_pushes_ahead_commits_or_reports_up_to_date() {
    let fx = Fixture::new();

    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "--color", "never"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("无需提交或推送"), "stdout: {stdout}");

    fs::write(fx.repo.join("hosts/lab.rb"), "# ahead\n").unwrap();
    git(&fx.repo, &["add", "hosts/lab.rb"]);
    git(&fx.repo, &["commit", "-m", "local ahead"]);
    let local_head = git(&fx.repo, &["rev-parse", "HEAD"]);

    let dry = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "--dry-run", "--color", "never"])
        .output()
        .unwrap();
    assert!(dry.status.success());
    assert!(String::from_utf8_lossy(&dry.stdout).contains("预演推送"));
    assert_ne!(git(&fx.bare, &["rev-parse", "main"]), local_head);

    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push", "--color", "never"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("已推送"));
    assert_eq!(git(&fx.bare, &["rev-parse", "main"]), local_head);
}

#[test]
fn locates_workspace_from_user_config_and_handles_spaces_and_utf8() {
    let fx = Fixture::new();
    let outside = fx.root().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let config_dir = fx.xdg.join("dotm");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.toml"),
        format!("repo = \"{}\"\n", fx.repo.display()),
    )
    .unwrap();

    let rel = "hosts/配置 主机.rb";
    fs::write(fx.repo.join(rel), "# utf8\n").unwrap();

    let out = dotm(&fx.xdg)
        .current_dir(&outside)
        .args(["repo", "push", "--color", "never"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        git(&fx.bare, &["log", "-1", "--format=%s"]),
        format!("dotm: update {rel}")
    );
    let tree = git(
        &fx.bare,
        &[
            "-c",
            "core.quotepath=false",
            "ls-tree",
            "-r",
            "--name-only",
            "main",
        ],
    );
    assert!(tree.lines().any(|line| line == rel), "tree: {tree}");
}

#[test]
fn excludes_untracked_current_dir_and_rejects_tracked_current_dir() {
    let fx = Fixture::new();
    fs::create_dir_all(fx.repo.join(".current")).unwrap();
    #[allow(deprecated)]
    let x25519 = age::x25519::Identity::generate();
    fs::write(
        fx.repo.join(".current/age.txt"),
        format!("{}\n", x25519.to_string().expose_secret()),
    )
    .unwrap();
    fs::write(fx.repo.join(".current/config.toml"), "host = \"lab\"\n").unwrap();
    fs::write(fx.repo.join("hosts/lab.rb"), "# safe change\n").unwrap();

    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let files = git(&fx.bare, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(!files.contains(".current"), "files: {files}");

    git(&fx.repo, &["add", "-f", ".current/config.toml"]);
    let head_before = git(&fx.repo, &["rev-parse", "HEAD"]);
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head_before);
}

#[test]
fn rejects_plaintext_age_secret_keys_without_leaking_and_allows_ciphertext_and_docs() {
    let fx = Fixture::new();
    let head_before = git(&fx.repo, &["rev-parse", "HEAD"]);

    #[allow(deprecated)]
    let x_key = age::x25519::Identity::generate()
        .to_string()
        .expose_secret()
        .to_owned();
    let pq_key = age::pq::Identity::generate()
        .to_string()
        .expose_secret()
        .to_owned();

    fs::write(fx.repo.join("leaked.txt"), format!("{x_key}\n")).unwrap();
    fs::write(fx.repo.join("hosts/embed.rb"), format!("# {pq_key}\n")).unwrap();

    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("leaked.txt"), "stderr: {stderr}");
    assert!(stderr.contains("hosts/embed.rb"), "stderr: {stderr}");
    assert!(stderr.contains("请将私钥移出工作区"), "stderr: {stderr}");
    assert!(
        stderr.contains("dotm secret key export"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains(&x_key));
    assert!(!stderr.contains(&pq_key));
    assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git(&fx.repo, &["diff", "--cached", "--name-only"]), "");

    fs::remove_file(fx.repo.join("leaked.txt")).unwrap();
    fs::remove_file(fx.repo.join("hosts/embed.rb")).unwrap();
    fs::write(
        fx.repo.join("secret.age"),
        "-----BEGIN AGE ENCRYPTED FILE-----\nYWJj\n-----END AGE ENCRYPTED FILE-----\n",
    )
    .unwrap();
    fs::write(
        fx.repo.join("notes.md"),
        "请勿提交以 AGE-SECRET-KEY- 开头的明文私钥。\n",
    )
    .unwrap();

    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn rejects_unsafe_git_states_with_exit_4() {
    let fx = Fixture::new();
    let head_before = git(&fx.repo, &["rev-parse", "HEAD"]);

    git(&fx.repo, &["checkout", "--detach", "HEAD"]);
    fs::write(fx.repo.join("hosts/lab.rb"), "# detached\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head_before);
    git(&fx.repo, &["checkout", "main"]);

    git(&fx.repo, &["branch", "--unset-upstream"]);
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    git(
        &fx.repo,
        &["branch", "--set-upstream-to=origin/main", "main"],
    );

    fs::write(fx.repo.join(".git/MERGE_HEAD"), format!("{head_before}\n")).unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    fs::remove_file(fx.repo.join(".git/MERGE_HEAD")).unwrap();

    let other = fx.root().join("other");
    let status = Command::new("git")
        .args(["clone"])
        .arg(&fx.bare)
        .arg(&other)
        .status()
        .unwrap();
    assert!(status.success());
    fs::write(other.join("hosts/lab.rb"), "# remote commit\n").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-m", "remote change"]);
    git(&other, &["push", "origin", "main"]);

    fs::write(fx.repo.join("hosts/local.rb"), "# local commit\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert_ne!(git(&fx.repo, &["rev-parse", "HEAD"]), head_before);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("已保留"), "stderr: {stderr}");

    let head_after_local = git(&fx.repo, &["rev-parse", "HEAD"]);
    git(&fx.repo, &["fetch", "origin"]);
    fs::write(fx.repo.join("hosts/local2.rb"), "# second\n").unwrap();
    let out = dotm(&fx.xdg)
        .current_dir(&fx.repo)
        .args(["repo", "push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head_after_local);
}

#[test]
fn rejects_nested_workspace_non_git_workspace_and_invalid_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let xdg = temp.path().join("xdg");

    let parent = temp.path().join("parent");
    let nested = parent.join("sub");
    fs::create_dir_all(nested.join("hosts")).unwrap();
    fs::write(nested.join("hosts/lab.rb"), "# nested\n").unwrap();
    git(&parent, &["init", "-b", "main"]);
    git(&parent, &["add", "."]);
    git(&parent, &["commit", "-m", "parent init"]);

    let out = dotm(&xdg)
        .current_dir(&nested)
        .args(["repo", "push", "--no-push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));

    let non_git = temp.path().join("plain");
    fs::create_dir_all(non_git.join("hosts")).unwrap();
    fs::write(non_git.join("hosts/lab.rb"), "# plain\n").unwrap();
    let out = dotm(&xdg)
        .current_dir(&non_git)
        .args(["repo", "push", "--no-push"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    for args in [
        &["repo", "push", "-m", ""][..],
        &["repo", "push", "-m", "   "][..],
        &["repo", "push", "--unknown"][..],
    ] {
        let out = dotm(&xdg)
            .current_dir(&non_git)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn default_repo_status_and_json_push_use_the_explicit_workspace() {
    let fx = Fixture::new();
    fs::write(fx.repo.join("hosts/lab.rb"), "# pending\n").unwrap();
    let dotm = || {
        let mut dotm = dotm(&fx.xdg);
        dotm.current_dir(fx.root()).arg("--workspace").arg(&fx.repo);
        dotm
    };
    let status = dotm().args(["repo", "--json"]).output().unwrap();
    let explicit = dotm()
        .args(["repo", "--color", "never", "status", "--json"])
        .output()
        .unwrap();
    assert!(explicit.status.success(), "{explicit:?}");
    assert!(status.status.success(), "{status:?}");
    assert_eq!(status.stdout, explicit.stdout);
    let report: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(report["command"], "repo_status");
    assert_eq!(report["exit_code"], 0);

    let head_before = git(&fx.repo, &["rev-parse", "HEAD"]);
    let index_before = fs::read(fx.repo.join(".git/index")).unwrap();
    let output = dotm()
        .args([
            "repo",
            "push",
            "--dry-run",
            "--no-push",
            "--json",
            "--color",
            "always",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.ends_with(b"\n"), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], "repo_push");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["workspace"], fx.repo.to_str().unwrap());
    assert_eq!(report["branch"], "main");
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["no_push"], true);
    assert_eq!(report["pushed"], false);
    assert!(report["commit_sha"].is_null());
    assert!(report["error"].is_null());
    assert!(
        report["changes"].to_string().contains("hosts/lab.rb"),
        "{report}"
    );
    assert_eq!(fs::read(fx.repo.join(".git/index")).unwrap(), index_before);
    assert_eq!(git(&fx.repo, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git(&fx.bare, &["rev-parse", "main"]), head_before);
}

fn repo_sync(fixture: &Fixture, args: &[&str], command: &str, code: i32) -> serde_json::Value {
    let output = dotm(&fixture.xdg)
        .current_dir(&fixture.repo)
        .arg("repo")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], command);
    assert_eq!(report["exit_code"], code);
    report
}

fn push_upstream(fixture: &Fixture) -> String {
    let seed = fixture.root().join("seed");
    fs::write(seed.join("hosts/lab.rb"), "# upstream change\n").unwrap();
    git(&seed, &["add", "hosts/lab.rb"]);
    git(&seed, &["commit", "-m", "upstream change"]);
    git(&seed, &["push", fixture.bare.to_str().unwrap(), "main"]);
    git(&seed, &["rev-parse", "HEAD"])
}

#[test]
fn status_fetch_and_pull_dry_run_leave_the_checkout_untouched_before_fast_forward() {
    let fixture = Fixture::new();
    let initial = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let incoming = push_upstream(&fixture);
    let index = fixture.repo.join(".git/index");
    let index_before = fs::read(&index).unwrap();

    let cached = repo_sync(&fixture, &["status"], "repo_status", 0);
    assert_eq!(cached["behind"], 0);
    let fetched = repo_sync(&fixture, &["status", "--fetch"], "repo_status", 0);
    assert_eq!(fetched["behind"], 1);
    assert_eq!(fetched["ahead"], 0);
    assert_eq!(fetched["head"], initial);
    assert_eq!(git(&fixture.repo, &["rev-parse", "origin/main"]), incoming);
    assert_eq!(fs::read(&index).unwrap(), index_before);

    let preview = repo_sync(&fixture, &["pull", "--dry-run"], "repo_pull", 0);
    assert_eq!(preview["new_sha"], incoming);
    assert_eq!(preview["old_sha"], initial);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["updated"], false);
    assert_eq!(preview["affected_hosts"], serde_json::json!(["lab"]));
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), initial);
    assert_eq!(fs::read(&index).unwrap(), index_before);
    let host = fixture.repo.join("hosts/lab.rb");
    assert_eq!(fs::read_to_string(&host).unwrap(), "# initial\n");

    let pulled = repo_sync(&fixture, &["pull"], "repo_pull", 0);
    assert_eq!(pulled["new_sha"], incoming);
    assert_eq!(pulled["can_fast_forward"], true);
    assert_eq!(pulled["updated"], true);
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), incoming);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(host).unwrap(), "# upstream change\n");
}

#[test]
fn pull_preserves_dirty_or_diverged_checkouts_until_explicit_rebase() {
    let fixture = Fixture::new();
    let incoming = push_upstream(&fixture);
    let initial = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let local = fixture.repo.join("hosts/local.rb");
    fs::write(&local, "# local change\n").unwrap();
    git(&fixture.repo, &["add", "hosts/local.rb"]);
    let index = fixture.repo.join(".git/index");
    let staged = fs::read(&index).unwrap();

    let dirty = repo_sync(&fixture, &["pull"], "repo_pull", 4);
    assert!(dirty["error"].as_str().unwrap().contains("未提交改动"));
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), initial);
    assert_eq!(fs::read(&index).unwrap(), staged);

    git(&fixture.repo, &["commit", "-m", "local change"]);
    let before = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let diverged = repo_sync(&fixture, &["pull"], "repo_pull", 4);
    assert!(diverged["error"].as_str().unwrap().contains("--rebase"));
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("hosts/lab.rb")).unwrap(),
        "# initial\n"
    );

    let preview = repo_sync(&fixture, &["pull", "--rebase", "--dry-run"], "repo_pull", 0);
    assert!(preview["new_sha"].is_null(), "{preview}");
    assert_eq!(preview["ahead"], 1);
    assert_eq!(preview["behind"], 1);
    assert_eq!(preview["updated"], false);
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), before);

    let rebased = repo_sync(&fixture, &["pull", "--rebase"], "repo_pull", 0);
    let head = git(&fixture.repo, &["rev-parse", "HEAD"]);
    assert_eq!(rebased["new_sha"], head);
    assert_eq!(rebased["updated"], true);
    assert_eq!(rebased["rebase"], true);
    assert_ne!(head, before);
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD^"]), incoming);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");
    assert_eq!(fs::read_to_string(local).unwrap(), "# local change\n");
}
