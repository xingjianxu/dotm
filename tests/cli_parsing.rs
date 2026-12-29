#[path = "support/workspace.rs"]
mod test_workspace;

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

fn dotm(root: &Path) -> Command {
    let mut command = test_workspace::dotm(root);
    command
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .stdin(Stdio::null());
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    dotm(root).args(args).output().unwrap()
}

fn successful_stdout(output: &Output) -> &str {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    std::str::from_utf8(&output.stdout).unwrap()
}

#[test]
fn root_help_and_version_keep_their_streams() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for flag in ["-h", "--help"] {
        let output = run(root, &[flag]);
        let help = successful_stdout(&output);
        for public in [
            "build",
            "ports",
            "plan",
            "apply",
            "sync",
            "secret",
            "installer",
            "update",
            "env",
        ] {
            assert!(
                help.split_ascii_whitespace().any(|word| word == public),
                "{public}: {help}"
            );
        }
        for group in [
            "日常部署与巡检",
            "实机采集与双向同步",
            "工作区、设置与查询",
            "敏感配置与密钥",
            "磁盘与装机",
            "软件包更新",
        ] {
            assert!(help.contains(group), "{group}: {help}");
        }
        for removed in ["install", "age", "key", "diff", "pull"] {
            assert!(
                !help
                    .lines()
                    .any(|line| line.split_ascii_whitespace().next() == Some(removed)),
                "{removed}: {help}"
            );
        }
        for hidden in [
            "__complete",
            "__inspect",
            "__daemon",
            "__build-image",
            "__disk-provision",
            "__reload-daemon",
            "__sync-read",
            "__initialize-state",
            "__install-apply",
            "__target",
            "__action-env-exec",
        ] {
            assert!(!help.contains(hidden), "{help}");
        }
    }
    for flag in ["-V", "--version"] {
        let output = run(root, &[flag]);
        assert_eq!(
            successful_stdout(&output),
            concat!(
                "dotm ",
                env!("CARGO_PKG_VERSION"),
                " (",
                env!("DOTM_GIT_COMMIT"),
                ")\n"
            )
        );
    }
    for args in [&[][..], &["unknown-command"]] {
        let output = run(root, args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(!output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn subcommand_help_lists_only_its_public_arguments() {
    let workspace = tempfile::tempdir().unwrap();
    let plan = run(workspace.path(), &["plan", "--help"]);
    let help = successful_stdout(&plan);
    for option in ["--host", "--bundle", "--strict-bundle"] {
        assert!(help.contains(option), "{help}");
    }
    assert!(!help.contains("--local-"), "{help}");
    assert!(!help.contains("--confirm"), "{help}");

    let apply = run(workspace.path(), &["apply", "--help"]);
    let help = successful_stdout(&apply);
    assert!(
        help.contains("--confirm") && help.contains("--no-confirm"),
        "{help}"
    );
    let syntax = run(workspace.path(), &["__complete", "syntax"]);
    assert!(
        !successful_stdout(&syntax).contains("__target"),
        "{syntax:?}"
    );

    let get = run(workspace.path(), &["ports", "get", "-h"]);
    let help = successful_stdout(&get);
    assert!(help.contains("用法: dotm ports get"), "{help}");
    assert!(help.contains("--host") && help.contains("--json"), "{help}");
    for global in ["--workspace", "--color", "--icons"] {
        assert!(help.contains(global), "{help}");
    }
    assert!(!help.contains("--all"), "{help}");

    let set = run(workspace.path(), &["config", "set", "--help"]);
    let help = successful_stdout(&set);
    assert!(help.contains("用法: dotm config set"), "{help}");
}

#[test]
fn reverse_sync_help_lists_target_selection_and_pull_permissions() {
    let workspace = tempfile::tempdir().unwrap();
    for command in ["diff", "pull"] {
        let help = run(workspace.path(), &["sync", command, "--help"]);
        let help = successful_stdout(&help);
        assert!(help.contains("[PATH]"), "{help}");
        for option in ["--host", "--json"] {
            assert!(help.contains(option), "{help}");
        }
        for option in ["--dry-run", "--delete", "--allow-shared", "--secret"] {
            assert_eq!(help.contains(option), command == "pull", "{help}");
        }
        for args in [
            vec![command, "/one", "/two"],
            vec![command, "relative/path"],
            vec![command, "/one/../two"],
            vec![command, "--host", "one", "--host", "two"],
        ] {
            let args = [&["sync"][..], &args[..]].concat();
            let output = run(workspace.path(), &args);
            assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
            assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        }
    }
}

#[test]
fn commands_using_socket_privileges_reject_the_old_sudo_option() {
    let workspace = tempfile::tempdir().unwrap();
    for command in [
        &["plan"][..],
        &["apply"],
        &["sync", "diff"],
        &["sync", "pull"],
        &["import"],
    ] {
        let output = run(workspace.path(), &[command, &["--help"]].concat());
        let help = successful_stdout(&output);
        assert!(!help.contains("--sudo"), "{help}");

        let mut arguments = [command, &["--sudo"]].concat();
        if command == ["import"] {
            arguments.extend(["source", "hosts/lab.rb"]);
        }
        let output = run(workspace.path(), &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.is_empty(), "{arguments:?}: {output:?}");
    }
}

#[test]
fn installer_help_lists_commands_and_their_options() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let installer = run(root, &["installer", "--help"]);
    let help = successful_stdout(&installer);
    assert!(help.contains("用法: dotm installer"), "{help}");
    let entries: Vec<_> = help
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().next())
        .collect();
    assert!(entries.contains(&"script"), "{help}");
    assert!(entries.contains(&"image"), "{help}");
    for removed in ["build", "build-image", "write-image"] {
        assert!(!entries.contains(&removed), "{help}");
    }
    assert!(!entries.contains(&"generate"), "{help}");

    let build = run(root, &["installer", "script", "--help"]);
    let help = successful_stdout(&build);
    assert!(help.contains("用法: dotm installer script"), "{help}");
    for option in [
        "-H",
        "-o",
        "-i",
        "--host",
        "--output",
        "--offline",
        "--no-identities",
    ] {
        assert!(help.contains(option), "{help}");
    }

    let build_image = run(root, &["installer", "image", "build", "--help"]);
    let help = successful_stdout(&build_image);
    assert!(help.contains("用法: dotm installer image build"), "{help}");
    for option in [
        "--host",
        "--output",
        "--mirror",
        "--identity",
        "--no-identities",
    ] {
        assert!(help.contains(option), "{help}");
    }
    assert!(!help.contains("--offline"), "{help}");

    let write_image = run(root, &["installer", "image", "write", "--help"]);
    let help = successful_stdout(&write_image);
    assert!(help.contains("用法: dotm installer image write"), "{help}");
    for option in [
        "<IMAGE>",
        "--ssh",
        "--device",
        "--compression",
        "--dry-run",
        "--yes",
    ] {
        assert!(help.contains(option), "{help}");
    }
    for mode in ["zstd", "openssh", "none"] {
        assert!(help.contains(mode), "{help}");
    }
    let base = [
        "installer",
        "image",
        "write",
        "system.raw",
        "--ssh",
        "root@rescue",
        "--device",
        "/dev/vda",
    ];
    for invalid in [
        &["--dry-run", "--yes"][..],
        &["--compression", "gzip"],
        &["--plan"],
        &["--image", "system.raw"],
    ] {
        let mut arguments = base.to_vec();
        arguments.extend_from_slice(invalid);
        let output = run(root, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
    }
}

#[test]
fn config_values_that_look_like_flags_reach_config_validation() {
    let workspace = tempfile::tempdir().unwrap();
    for value in ["--help", "--help=example", "--", "-h"] {
        let output = run(workspace.path(), &["config", "set", "jobs", value]);
        assert_eq!(output.status.code(), Some(2), "{value}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let diagnostic = std::str::from_utf8(&output.stderr).unwrap();
        assert!(diagnostic.contains("jobs: 需要正整数"), "{diagnostic}");
    }
    assert!(!workspace.path().join("config/dotm/config.toml").exists());
}

#[test]
fn help_and_version_follow_claps_early_return_behavior() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for (args, canonical) in [
        (&["--vers", "bogus"][..], &["--version"][..]),
        (&["--version", "--version"], &["--version"]),
        (
            &["po", "g", "--he", "--unknown"],
            &["ports", "get", "--help"],
        ),
        (&["pl", "--str", "--he"], &["plan", "--help"]),
    ] {
        assert_eq!(
            successful_stdout(&run(root, args)),
            successful_stdout(&run(root, canonical)),
            "{args:?}"
        );
    }
}

#[test]
fn unique_prefixes_resolve_commands_and_long_options_at_each_level() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), "port :sshd, fixed: 2222").unwrap();

    let abbreviated = run(root, &["po", "g", "sshd", "--ho=lab", "--j"]);
    let canonical = run(root, &["ports", "get", "sshd", "--host", "lab", "--json"]);
    assert_eq!(
        successful_stdout(&abbreviated),
        successful_stdout(&canonical)
    );
    let report: Value = serde_json::from_str(successful_stdout(&abbreviated)).unwrap();
    assert_eq!(report["command"], "ports_get");
    assert_eq!(report["host"], "lab");
    assert_eq!(report["name"], "sshd");
    assert_eq!(report["status"], "ok");

    let with_global = run(
        root,
        &[
            "ports", "--color", "never", "get", "sshd", "-H", "lab", "--json",
        ],
    );
    assert_eq!(
        successful_stdout(&with_global),
        successful_stdout(&canonical)
    );

    let abbreviated = run(root, &["pl", "--he"]);
    let canonical = run(root, &["plan", "--help"]);
    assert_eq!(
        successful_stdout(&abbreviated),
        successful_stdout(&canonical)
    );

    let abbreviated = run(root, &["__comp", "hosts"]);
    assert_eq!(successful_stdout(&abbreviated), "lab\n");

    let init_help = run(root, &["ini", "--he"]);
    assert!(
        successful_stdout(&init_help).contains("--aur-user"),
        "{init_help:?}"
    );

    for (repo, abbreviation, command) in [("r", "pus", "push"), ("re", "pul", "pull")] {
        let abbreviated = run(root, &[repo, abbreviation, "--he"]);
        let canonical = run(root, &["repo", command, "--help"]);
        assert_eq!(
            successful_stdout(&abbreviated),
            successful_stdout(&canonical),
            "{abbreviation}"
        );
    }

    let build = run(root, &["ins", "sc", "--he"]);
    assert!(successful_stdout(&build).contains("--offline"), "{build:?}");

    for args in [
        &["p"][..],
        &["in"],
        &["pl", "--h"],
        &["ins", "bu", "--help"],
        &["repo", "p", "--help"],
        &["repo", "pu", "--help"],
    ] {
        let output = run(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        assert!(!output.stderr.is_empty(), "{args:?}: {output:?}");
    }
}

#[test]
fn unknown_commands_do_not_suggest_internal_entry_points() {
    let workspace = tempfile::tempdir().unwrap();
    let output = run(workspace.path(), &["__initialize-statz"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let diagnostic = std::str::from_utf8(&output.stderr).unwrap();
    assert!(!diagnostic.is_empty());
    assert!(!diagnostic.contains("__initialize-state"), "{diagnostic}");
}

#[test]
fn unexpected_secret_argument_is_not_echoed() {
    let workspace = tempfile::tempdir().unwrap();
    let private_value = "EXAMPLE_PRIVATE_VALUE";
    for (command, action) in [
        ("secret", "encrypt"),
        ("se", "en"),
        ("secret", "edit"),
        ("secret", "decrypt"),
    ] {
        let output = run(
            workspace.path(),
            &[command, action, "nested/name.age", private_value],
        );
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let diagnostic = std::str::from_utf8(&output.stderr).unwrap();
        assert!(diagnostic.contains("用法"), "{diagnostic}");
        assert!(!diagnostic.contains(private_value), "{diagnostic}");
    }
}

#[test]
fn secret_cli_groups_file_and_key_operations() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let help = run(root, &["se", "--help"]);
    assert!(help.status.success(), "{help:?}");
    let help = std::str::from_utf8(&help.stdout).unwrap();
    let mut actions: Vec<_> = help
        .split_once("命令")
        .unwrap()
        .1
        .lines()
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .map(|line| line.split_whitespace().next().unwrap())
        .collect();
    actions.sort_unstable();
    assert_eq!(actions, ["decrypt", "edit", "encrypt", "key"]);

    let key = run(root, &["secret", "key", "rotate", "--help"]);
    let help = successful_stdout(&key);
    assert!(help.contains("用法: dotm secret key rotate"), "{help}");
    for option in ["--identity", "-i", "--dry-run"] {
        assert!(help.contains(option), "{help}");
    }

    for args in [
        &["decrypt", "--help"][..],
        &["secret", "list", "--help"],
        &["secret", "remove", "--help"],
        &["age", "--help"],
        &["key", "--help"],
        &["diff", "--help"],
        &["pull", "--help"],
        &["disk", "generate", "--help"],
        &["installer", "build", "--help"],
        &["installer", "build-image", "--help"],
        &["installer", "write-image", "--help"],
    ] {
        let output = run(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    }
}

#[test]
fn local_host_values_take_precedence_over_option_syntax() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    for host in ["--help", "--host=lab", "--", "get", "g"] {
        fs::write(root.join("hosts").join(format!("{host}.rb")), "").unwrap();
    }

    let output = run(root, &["build", "--json", "--host", "--help"]);
    let report: Value = serde_json::from_str(successful_stdout(&output)).unwrap();
    assert_eq!(report["hosts"][0]["host"], "--help");

    let output = run(
        root,
        &[
            "po",
            "--ho",
            "--host=lab",
            "--ho",
            "--",
            "--ho",
            "get",
            "--ho",
            "g",
            "--j",
        ],
    );
    let report: Value = serde_json::from_str(successful_stdout(&output)).unwrap();
    let names: Vec<_> = report["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|host| host["host"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["--host=lab", "--", "get", "g"]);
}

#[test]
fn argument_errors_keep_the_deployment_json_protocol() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for (args, canonical) in [
        (&["plan", "--json", "--strict-bundle"][..], "plan"),
        (&["plan", "--bundle", "--json"], "plan"),
        (&["plan", "--bundle", "-", "--json"], "plan"),
        (&["apply", "--bundle=-", "--json"], "apply"),
        (&["apply", "--confirm", "--json"], "apply"),
        (&["apply", "--json", "--unsupported"], "apply"),
        (&["pl", "--unknown", "--j"], "plan"),
        (&["pl", "--j", "--str"], "plan"),
        (
            &["apply", "--json", "--bundle", "-", "--host", "lab"],
            "apply",
        ),
        (&["ap", "--j", "--bu=-", "--ho=lab"], "apply"),
    ] {
        let output = run(root, args);
        let report = argument_error_report(&output, canonical);
        assert!(!report["errors"][0]["message"].as_str().unwrap().is_empty());
        assert!(!output.stderr.is_empty(), "{output:?}");
    }

    let output = run(root, &["pl", "--", "--j"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(!output.stderr.is_empty(), "{output:?}");

    for args in [
        &["__install-apply", "--bundle", "-"][..],
        &["__install-apply", "--json"],
        &["__install-a", "--j", "--bu=invalid"],
    ] {
        let output = run(root, args);
        let report = argument_error_report(&output, "install-apply");
        assert_eq!(
            report["errors"][0]["message"],
            "Usage: dotm __install-apply --bundle - --json"
        );
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

fn argument_error_report(output: &Output, command: &str) -> Value {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.ends_with('\n'), "{stdout}");
    let report: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], command);
    assert_eq!(report["hosts"], json!([]));
    assert_eq!(report["errors"].as_array().unwrap().len(), 1);
    assert!(report.get("install_id").is_none(), "{report}");
    report
}

#[test]
fn attached_short_options_and_separators_use_clap_syntax() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(
        root.join("hosts/lab.rb"),
        "File.write('evaluated', 'yes')\nport :sshd, fixed: 2222",
    )
    .unwrap();

    let attached = run(root, &["secret", "decrypt", "-ooutput", "missing-input"]);
    let separate = run(
        root,
        &["secret", "decrypt", "-o", "output", "missing-input"],
    );
    assert_eq!(attached.status, separate.status);
    assert_ne!(attached.status.code(), Some(2), "{attached:?}");
    assert_eq!(attached.stderr, separate.stderr);
    assert!(!root.join("output").exists());

    for args in [
        &["secret", "decrypt", "missing-input", "-o", "-"][..],
        &["ports", "--host", "lab", "get", "sshd"],
        &["networks", "--host", "lab", "get", "lan.interface"],
    ] {
        let output = run(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        assert!(!output.stderr.is_empty(), "{args:?}: {output:?}");
    }
    assert!(!root.join("evaluated").exists());

    let output = run(root, &["ports", "get", "--host", "lab", "--", "sshd"]);
    assert_eq!(successful_stdout(&output), "2222\n");
    let output = run(root, &["ports", "--host", "lab", "--json", "--"]);
    let report: Value = serde_json::from_str(successful_stdout(&output)).unwrap();
    assert_eq!(report["hosts"][0]["host"], "lab");
    assert!(root.join("evaluated").exists());
}

#[test]
fn empty_import_operands_are_rejected_before_reading_the_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    fs::write(root.join("hosts/lab.rb"), "File.write('evaluated', 'yes')").unwrap();
    fs::write(root.join("source.txt"), "source contents").unwrap();

    for args in [["im", "", "hosts/lab.rb"], ["im", "source.txt", ""]] {
        let output = run(root, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        assert!(!output.stderr.is_empty(), "{args:?}: {output:?}");
    }
    assert!(!root.join("evaluated").exists());
    assert_eq!(
        fs::read_to_string(root.join("hosts/lab.rb")).unwrap(),
        "File.write('evaluated', 'yes')"
    );
}

#[test]
fn exec_requires_separator_and_a_nonempty_program() {
    let workspace = tempfile::tempdir().unwrap();
    for prefix in [&["env", "exec"][..], &["env"], &["__action-env-exec"]] {
        for rest in [&["/bin/sh", "-c", "true"][..], &["--"], &["--", ""]] {
            let output = dotm(workspace.path())
                .args(prefix)
                .args(rest)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(2),
                "{prefix:?} {rest:?}: {output:?}"
            );
            assert!(output.stdout.is_empty(), "{output:?}");
            assert!(!output.stderr.is_empty(), "{output:?}");
        }
    }
}

#[test]
fn env_default_json_conflicts_with_execution_and_export() {
    let workspace = tempfile::tempdir().unwrap();
    for (args, command) in [
        (&["env", "--json", "exec", "--", "true"][..], "env_exec"),
        (&["env", "--json", "export"], "env_export"),
    ] {
        let output = run(workspace.path(), args);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["command"], command);
        assert_eq!(report["exit_code"], 2);
    }
}

#[test]
fn exec_passes_program_arguments_as_raw_bytes() {
    let workspace = tempfile::tempdir().unwrap();
    for prefix in [
        &["env", "exec"][..],
        &["en", "exe"],
        &["env"],
        &["__action-env-exec"],
        &["__action-env"],
    ] {
        let output = dotm(workspace.path())
            .args(prefix)
            .args(["--", "/bin/sh", "-c", "printf '%s\\0' \"$@\"", "probe"])
            .args(["", "two words", "-h", "--", "--host=lab"])
            .arg(OsString::from_vec(vec![0xff]))
            .output()
            .unwrap();
        assert!(output.status.success(), "{prefix:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(output.stdout, b"\0two words\0-h\0--\0--host=lab\0\xff\0");
    }
}

#[test]
fn explicit_workspace_overrides_environment_current_directory_and_configured_repo() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    for host in ["from-cli", "from-env", "from-cwd", "from-config"] {
        let hosts = root.join(host).join("hosts");
        fs::create_dir_all(&hosts).unwrap();
        fs::write(hosts.join(format!("{host}.rb")), "").unwrap();
    }
    let cwd = root.join("from-cwd/subdir");
    fs::create_dir(&cwd).unwrap();
    let config = root.join("config/dotm");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!("repo = {:?}\n", root.join("from-config").to_str().unwrap()),
    )
    .unwrap();
    let command = || {
        let mut command = dotm(root);
        command
            .env("DOTM_WORKSPACE", root.join("from-env"))
            .current_dir(&cwd);
        command
    };
    let explicit = root.join("from-cli");
    let explicit = explicit.to_str().unwrap();
    for (command, args, expected) in [
        (
            command(),
            &["-C", explicit, "check", "--json", "--all"][..],
            "from-cli",
        ),
        (
            command(),
            &["check", "--workspace", explicit, "--json"],
            "from-cli",
        ),
        (command(), &["check", "--json"], "from-env"),
        (
            {
                let mut command = command();
                command.env("DOTM_WORKSPACE", "");
                command
            },
            &["check", "--json"],
            "from-cwd",
        ),
        (
            {
                let mut command = command();
                command.env_remove("DOTM_WORKSPACE").current_dir(root);
                command
            },
            &["check", "--json"],
            "from-config",
        ),
    ] {
        let output = { command }.args(args).output().unwrap();
        let report: Value = serde_json::from_str(successful_stdout(&output)).unwrap();
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["command"], "check");
        assert_eq!(report["exit_code"], 0);
        assert_eq!(report["hosts"].as_array().unwrap().len(), 1);
        assert_eq!(report["hosts"][0]["host"], expected, "{report}");
    }
    for mut invalid in [
        {
            let mut command = command();
            command.args(["--workspace", "missing", "check", "--json"]);
            command
        },
        {
            let mut command = command();
            command
                .args(["check", "--json"])
                .env("DOTM_WORKSPACE", "missing");
            command
        },
    ] {
        let output = invalid.output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["command"], "check");
        assert_eq!(report["exit_code"], 2);
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("missing"),
            "{output:?}"
        );
    }

    // A valid explicit path wins even when the environment names an invalid one.
    let output = command()
        .args(["-C", explicit, "check", "--json"])
        .env("DOTM_WORKSPACE", "missing")
        .output()
        .unwrap();
    let report: Value = serde_json::from_str(successful_stdout(&output)).unwrap();
    assert_eq!(report["hosts"][0]["host"], "from-cli");
}

#[test]
fn all_and_host_conflicts_are_rejected_before_evaluation_or_ssh() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::create_dir(root.join("hosts")).unwrap();
    for host in ["lab", "-invalid-ssh-alias"] {
        fs::write(
            root.join(format!("hosts/{host}.rb")),
            "File.write('evaluated', 'yes')\nraise 'invalid arguments must stop before evaluation'",
        )
        .unwrap();
    }
    let mock = root.join("ssh");
    fs::write(&mock, "#!/bin/sh\n: > ssh-called\nexit 90\n").unwrap();
    fs::set_permissions(mock, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(root.to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    for command in [
        "plan", "apply", "status", "doctor", "check", "build", "ports",
    ] {
        for args in [
            &[command, "-H", "lab", "--all"][..],
            &[command, "-H", "lab,,other"],
            &[command, "-H", ",lab"],
            &[command, "-H", "lab,"],
        ] {
            let output = dotm(root).env("PATH", &path).args(args).output().unwrap();
            assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let output = dotm(root)
                .env("PATH", &path)
                .args(args.iter().chain(std::iter::once(&"--json")))
                .output()
                .unwrap();
            assert_json_argument_error(command, &output);
        }
    }
    for args in [
        &["apply", "-H", "lab", "-H", "--json"][..],
        &["apply", "--all", "--json"],
    ] {
        let output = dotm(root).env("PATH", &path).args(args).output().unwrap();
        assert_json_argument_error("apply", &output);
    }
    assert!(!root.join("evaluated").exists());
    assert!(!root.join("ssh-called").exists());
    assert!(!root.join("cache/dotm/bundles").exists());
}

fn assert_json_argument_error(command: &str, output: &Output) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.ends_with(b"\n"), "{output:?}");
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap().lines().count(),
        1,
        "{output:?}"
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1, "{report}");
    assert_eq!(report["command"], command, "{report}");
    assert_eq!(report["exit_code"], 2, "{report}");
}

#[test]
fn offline_get_rejects_list_options_before_the_subcommand_without_evaluating() {
    let workspace = test_workspace::new();
    let root = workspace.path();
    test_workspace::host(root, "File.write('evaluated', 'yes')");
    for (command, key) in [("networks", "lan.interface"), ("ports", "sshd")] {
        for options in [
            &["-H", "other"][..],
            &["--all"],
            &["--json"],
            &["--explain"],
        ] {
            if command == "ports" && options == ["--explain"] {
                continue;
            }
            let mut args = vec![command];
            args.extend_from_slice(options);
            args.extend(["get", key, "-H", "lab"]);
            if options != ["--json"] {
                args.push("--json");
            }
            let output = run(root, &args);
            assert_json_argument_error(&format!("{command}_get"), &output);
            assert!(!root.join("evaluated").exists(), "{args:?}");
        }
    }
}

#[test]
fn json_argument_errors_keep_the_leaf_command_name() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    for (args, command) in [
        (
            &["ports", "get", "sshd", "--json", "--all"][..],
            "ports_get",
        ),
        (&["repo", "push", "--json", "-m"][..], "repo_push"),
        (&["builtin", "info", "--json"][..], "builtin_info"),
        (&["config", "get", "--json"][..], "config_get"),
    ] {
        assert_json_argument_error(command, &run(root, args));
    }
}

#[test]
fn confirmation_requires_a_terminal_and_explicit_json_override() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let hosts = root.join("hosts");
    let config = root.join("config/dotm");
    fs::create_dir_all(&hosts).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::write(
        hosts.join("lab.rb"),
        "File.write('evaluated', 'yes')\nraise 'confirmation must stop before evaluation'",
    )
    .unwrap();

    let without_terminal = |args: &[&str]| {
        let mut command = dotm(root);
        command.args(args);
        // Rust integration tests may themselves run under an interactive shell.
        // Detach the child from any controlling terminal for the CLI preflight.
        unsafe {
            command.pre_exec(|| {
                nix::unistd::setsid()
                    .map(|_| ())
                    .map_err(std::io::Error::from)
            });
        }
        command.output().unwrap()
    };
    let output = without_terminal(&["apply", "--confirm", "-H", "lab"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("交互终端"));
    let conflict = without_terminal(&["apply", "--confirm", "--no-confirm", "-H", "lab"]);
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");

    fs::write(config.join("config.toml"), "confirm = true\n").unwrap();
    let output = without_terminal(&["apply", "-H", "lab"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let output = without_terminal(&["apply", "--json", "-H", "lab"]);
    assert_json_argument_error("apply", &output);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--no-confirm"),
        "{output:?}"
    );
    assert!(!root.join("evaluated").exists());
    assert!(!root.join("cache/dotm/bundles").exists());
}

#[test]
fn update_runs_the_packaged_installer_without_loading_workspace_settings() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let mock_bash = root.join("bash");
    fs::write(&mock_bash, "#!/bin/sh\nprintf '%s\\n' \"$@\"\nexit 19\n").unwrap();
    fs::set_permissions(&mock_bash, fs::Permissions::from_mode(0o755)).unwrap();
    test_workspace::put(root, "config/dotm/config.toml", "invalid settings\n");

    let update = |args: &[&str]| {
        dotm(root)
            .env("PATH", root)
            .env("DOTM_WORKSPACE", root.join("missing-workspace"))
            .arg("update")
            .args(args)
            .output()
            .unwrap()
    };
    let help = update(&["--help"]);
    assert!(successful_stdout(&help).contains("用法: dotm update"));
    let invalid = update(&["--unknown"]);
    assert_eq!(invalid.status.code(), Some(2), "{invalid:?}");
    assert!(invalid.stdout.is_empty(), "{invalid:?}");
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("--unknown"));

    let executed = update(&[]);
    assert_eq!(executed.status.code(), Some(19), "{executed:?}");
    assert_eq!(
        String::from_utf8(executed.stdout).unwrap(),
        format!(
            "{}\ninstall-latest\n",
            dotm::resources::root()
                .join("scripts/release/channel.sh")
                .display()
        )
    );
    assert!(executed.stderr.is_empty());
}
