#[path = "support/workspace.rs"]
mod test_workspace;

#[path = "support/build_report.rs"]
mod build_report;

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use nix::errno::Errno;
use nix::pty::{Winsize, openpty};
use serde_json::{Value, json};

fn workspace() -> tempfile::TempDir {
    let workspace = tempfile::tempdir().unwrap();
    let hosts = workspace.path().join("hosts");
    fs::create_dir(&hosts).unwrap();
    fs::write(
        hosts.join("lab.rb"),
        "warn 'workspace diagnostic'\nport :sshd, fixed: 2222\n",
    )
    .unwrap();
    fs::write(hosts.join("idle.rb"), "# No changes\n").unwrap();
    fs::write(hosts.join("broken.rb"), "raise 'broken configuration'\n").unwrap();
    workspace
}

fn dotm(workspace: &Path, args: &[&str]) -> Command {
    let path = std::env::join_paths(
        std::iter::once(workspace.to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut command = test_workspace::dotm(workspace);
    command
        .args(args)
        .env("PATH", path)
        .env("TERM", "xterm")
        .env_remove("NO_COLOR")
        .env("XDG_CACHE_HOME", workspace.join("配置"))
        .env("XDG_CONFIG_HOME", workspace.join("config"));
    command
}

fn run(workspace: &Path, args: &[&str]) -> Output {
    dotm(workspace, args).output().unwrap()
}

// Give only stdout a terminal. Diagnostics remain independently observable.
fn run_with_terminal(mut command: Command, width: u16) -> Output {
    let pty = openpty(
        Some(&Winsize {
            ws_row: 24,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }),
        None,
    )
    .unwrap();
    let mut master = File::from(pty.master);
    let child = command
        .stdin(Stdio::null())
        .stdout(File::from(pty.slave))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(command);
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Err(error) = master.read_to_end(&mut bytes) {
            // Linux reports EIO after the final slave descriptor is closed.
            assert_eq!(error.raw_os_error(), Some(Errno::EIO as i32));
        }
        bytes
    });
    let mut output = child.wait_with_output().unwrap();
    output.stdout = reader.join().unwrap();
    output
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn has_color(output: &Output) -> bool {
    output.stdout.windows(2).any(|bytes| bytes == b"\x1b[")
}

fn json_lines(output: &Output) -> Vec<Value> {
    stdout(output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn build_uses_explicit_json_and_renders_text_when_redirected_or_in_a_terminal() {
    let workspace = workspace();
    let root = workspace.path();
    let redirected = run(
        root,
        &["build", "--json", "-H", "idle,broken", "--host", "idle,lab"],
    );
    assert_eq!(redirected.status.code(), Some(2), "{redirected:?}");
    let report = build_report::report(&redirected);
    let hosts = report["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 3);
    assert_eq!(hosts[0]["host"], "idle");
    assert_eq!(hosts[0]["status"], "ok");
    assert_eq!(hosts[1]["host"], "broken");
    assert_eq!(hosts[1]["exit_code"], 2);
    assert!(!hosts[1]["errors"].as_array().unwrap().is_empty());
    let lab = &hosts[2];
    assert_eq!(lab["host"], "lab");
    assert_eq!(lab["status"], "ok");
    let stderr = String::from_utf8_lossy(&redirected.stderr);
    assert!(stderr.contains("broken configuration"), "{stderr}");
    assert!(stderr.contains("workspace diagnostic"), "{stderr}");

    let all = run(root, &["build", "--all", "--json"]);
    let all = build_report::report(&all);
    assert_eq!(
        all["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["host"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["broken", "idle", "lab"]
    );

    let redirected_path = root.join("build.txt");
    let output = dotm(root, &["build", "-H", "lab"])
        .stdout(File::create(&redirected_path).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let file_output = fs::read_to_string(redirected_path).unwrap();
    assert!(!file_output.contains('\x1b'), "{file_output}");
    assert!(file_output.ends_with('\n'), "{file_output}");
    assert!(file_output.contains("主机 lab"), "{file_output}");
    assert!(
        file_output.contains(lab["sha256"].as_str().unwrap()),
        "{file_output}"
    );
    assert!(
        file_output.contains(lab["path"].as_str().unwrap()),
        "{file_output}"
    );

    let args = ["build", "-H", "lab"];
    for width in [40, 80, 120] {
        let output = run_with_terminal(dotm(root, &args), width);
        assert!(output.status.success(), "{output:?}");
        assert!(has_color(&output), "{output:?}");
        let plain = console::strip_ansi_codes(stdout(&output));
        assert!(plain.contains("▪ 主机 lab"), "{plain}");
        assert!(stdout(&output).contains("\x1b[1m▪ 主机 lab"), "{output:?}");
        assert!(stdout(&output).contains(lab["sha256"].as_str().unwrap()));
        assert!(stdout(&output).contains(lab["path"].as_str().unwrap()));
    }

    let output = run_with_terminal(
        dotm(
            root,
            &[
                "--color", "always", "build", "--json", "--icons", "emoji", "-H", "lab",
            ],
        ),
        80,
    );
    assert!(output.status.success(), "{output:?}");
    assert!(!has_color(&output), "{output:?}");
    assert_eq!(build_report::report(&output)["hosts"], json!([lab]));
}

#[test]
fn terminal_icons_are_independent_of_ansi_styling() {
    let workspace = workspace();
    let root = workspace.path();
    let args = ["build", "--host", "lab"];

    let mut no_color = dotm(root, &args);
    no_color.env("NO_COLOR", "1");
    let output = run_with_terminal(no_color, 80);
    assert!(output.status.success(), "{output:?}");
    assert!(!has_color(&output), "{output:?}");
    assert!(stdout(&output).contains("▪ 主机 lab"), "{output:?}");

    let mut dumb = dotm(root, &args);
    dumb.env("TERM", "dumb");
    let output = run_with_terminal(dumb, 40);
    assert!(output.status.success(), "{output:?}");
    assert!(!has_color(&output), "{output:?}");
    assert!(stdout(&output).contains("✓ 主机 lab"), "{output:?}");

    for (mode, expected) in [
        ("emoji", "✓ 📦 主机 lab"),
        ("unicode", "✓ ▪ 主机 lab"),
        ("ascii", "✓ [BUILD] 主机 lab"),
        ("never", "✓ 主机 lab"),
    ] {
        let output = run_with_terminal(
            dotm(
                root,
                &[
                    "build", "--host", "lab", "--color", "never", "--icons", mode,
                ],
            ),
            40,
        );
        assert!(output.status.success(), "{mode}: {output:?}");
        assert!(!has_color(&output), "{mode}: {output:?}");
        assert!(stdout(&output).starts_with(expected), "{mode}: {output:?}");
    }
}

#[test]
fn inspection_and_workspace_check_apply_icons_only_to_text() {
    let workspace = workspace();
    let root = workspace.path();
    let ssh = root.join("ssh");
    fs::write(&ssh, "#!/bin/sh\ncat > /dev/null\nexit 255\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();

    for (command, title, marker) in [
        ("check", "工作区检查", "🔍"),
        ("doctor", "发起端", "🩺"),
        ("status", "主机 lab", "🖥️"),
    ] {
        let output = run(root, &[command, "--host", "lab"]);
        assert!(stdout(&output).contains(title), "{command}: {output:?}");
        assert!(!stdout(&output).contains(marker), "{command}: {output:?}");

        let styled = run(root, &[command, "--host", "lab", "--icons", "emoji"]);
        assert_eq!(styled.status, output.status, "{command}: {styled:?}");
        let heading = format!("{marker} {title}");
        assert!(stdout(&styled).contains(&heading), "{command}: {styled:?}");
        assert!(!has_color(&styled), "{command}: {styled:?}");

        let json = run(
            root,
            &[
                command, "--host", "lab", "--json", "--icons", "emoji", "--color", "always",
            ],
        );
        assert_eq!(json.status, output.status, "{command}: {json:?}");
        assert_eq!(json_lines(&json)[0]["command"], command);
        assert!(!stdout(&json).contains(marker), "{command}: {json:?}");
        assert!(!has_color(&json), "{command}: {json:?}");
    }
}

#[test]
fn ports_uses_color_policy_and_adapts_columns_to_the_terminal() {
    let workspace = workspace();
    let root = workspace.path();
    let name = "moderately_long_test_port";
    fs::write(
        root.join("hosts/lab.rb"),
        format!("warn 'workspace diagnostic'\nport :{name}, reserve: 15888..15899\n"),
    )
    .unwrap();
    let args = ["ports", "--host", "lab"];

    let narrow = run_with_terminal(dotm(root, &args), 40);
    assert!(narrow.status.success(), "{narrow:?}");
    let wide = run_with_terminal(dotm(root, &args), 120);
    assert!(wide.status.success(), "{wide:?}");
    assert!(has_color(&wide), "{wide:?}");
    let wide_text = stdout(&wide);
    assert!(
        wide_text
            .lines()
            .any(|line| line.contains("名称") && line.contains("来源")),
        "{wide_text}"
    );
    assert!(
        wide_text
            .lines()
            .any(|line| line.contains(name) && line.contains("hosts/lab.rb:2")),
        "{wide_text}"
    );
    let narrow_text = stdout(&narrow);
    assert!(
        narrow_text.contains(name) && narrow_text.contains("15888..15899"),
        "{narrow_text}"
    );
    assert!(
        narrow_text
            .lines()
            .any(|line| line.contains("hosts/lab.rb:2") && !line.contains(name)),
        "{narrow_text}"
    );
    assert_eq!(narrow.stderr, b"workspace diagnostic\n");

    let mut no_color = dotm(root, &args);
    no_color.env("NO_COLOR", "1");
    let mut empty_no_color = dotm(root, &args);
    empty_no_color.env("NO_COLOR", "");
    let mut dumb = dotm(root, &args);
    dumb.env("TERM", "dumb");
    let never = dotm(root, &["ports", "--color", "never", "--host", "lab"]);
    for command in [no_color, dumb, never] {
        let output = run_with_terminal(command, 80);
        assert!(output.status.success(), "{output:?}");
        assert!(!has_color(&output), "{output:?}");
    }
    let output = run_with_terminal(empty_no_color, 80);
    assert!(has_color(&output), "{output:?}");
    assert!(!has_color(&run(root, &args)));

    let mut always = dotm(root, &["ports", "--color", "always", "--host", "lab"]);
    let output = always
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(has_color(&output), "{output:?}");
    assert_eq!(output.stderr, b"workspace diagnostic\n");

    let output = run_with_terminal(
        dotm(
            root,
            &["ports", "--host", "lab", "--color", "always", "--json"],
        ),
        80,
    );
    assert!(output.status.success(), "{output:?}");
    assert!(!has_color(&output), "{output:?}");
    assert_eq!(json_lines(&output)[0]["hosts"][0]["ports"][0]["name"], name);

    let output = run_with_terminal(dotm(root, &["ports", "get", name, "--host", "lab"]), 80);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        stdout(&output).lines().collect::<Vec<_>>(),
        ["15888..15899"]
    );
}

#[test]
fn configured_output_preferences_apply_until_overridden_globally() {
    let workspace = workspace();
    let root = workspace.path();
    let config = root.join("config/dotm");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "color = 'always'\nicons = 'ascii'\n",
    )
    .unwrap();
    let mut command = dotm(root, &["build", "-H", "lab"]);
    command.env("NO_COLOR", "1");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let plain = console::strip_ansi_codes(stdout(&output));
    assert!(plain.contains("[BUILD] 主机 lab"), "{plain}");
    assert!(has_color(&output), "{output:?}");

    let cli = run(
        root,
        &["--color", "never", "build", "-H", "lab", "--icons", "never"],
    );
    assert!(cli.status.success(), "{cli:?}");
    assert!(stdout(&cli).contains("✓ 主机 lab"), "{cli:?}");
    assert!(!stdout(&cli).contains("[BUILD]"), "{cli:?}");
    assert!(!has_color(&cli), "{cli:?}");
}

#[test]
fn malformed_output_options_stop_before_building_or_connecting() {
    let workspace = workspace();
    let root = workspace.path();
    fs::write(root.join("hosts/lab.rb"), "File.write('evaluated', 'yes')").unwrap();
    for command in ["build", "ports", "plan", "apply"] {
        for flags in [
            &["--color"][..],
            &["--color", "rainbow"],
            &["--color", "always", "--color", "never"],
            &["--color=rainbow"],
        ] {
            let args = [command, "--host", "lab"]
                .into_iter()
                .chain(flags.iter().copied())
                .collect::<Vec<_>>();
            let output = run(root, &args);
            assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
            assert!(output.stdout.is_empty(), "{args:?} {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("用法"),
                "{args:?} {output:?}"
            );
        }
    }

    let ssh = root.join("ssh");
    fs::write(&ssh, "#!/bin/sh\n: > ssh-called\nexit 90\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    for command in ["plan", "apply", "build", "check", "doctor", "status"] {
        for flags in [
            &["--icons"][..],
            &["--icons", "rainbow"],
            &["--icons", "ascii", "--icons", "never"],
        ] {
            let args = [command, "--host", "lab"]
                .into_iter()
                .chain(flags.iter().copied())
                .collect::<Vec<_>>();
            let output = run(root, &args);
            assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
            assert!(output.stdout.is_empty(), "{args:?} {output:?}");
        }
    }
    assert!(!root.join("ssh-called").exists());

    for args in [
        &["plan", "--host", "lab", "--verbose", "--verbose"][..],
        &["apply", "--host", "lab", "--verbose", "--verbose"],
    ] {
        let output = run(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
        assert!(output.stdout.is_empty(), "{args:?} {output:?}");
    }
    assert!(!root.join("evaluated").exists());
}

#[test]
fn plan_groups_hosts_and_keeps_attention_items_and_verbose_details_readable() {
    let workspace = workspace();
    let root = workspace.path();
    let very_long_path = format!("/etc/示例/{}-a.conf", "配置".repeat(30));
    let controlled_path = "/etc/escaped\x1b[2J\nconfig";
    let unchanged_path = "/etc/unchanged-file";
    let build = run(root, &["build", "--json", "-H", "lab,idle"]);
    let report = build_report::report(&build);
    for bundle in report["hosts"].as_array().unwrap() {
        let host = bundle["host"].as_str().unwrap();
        let (changes, candidates, actions) = if host == "lab" {
            (
                json!([
                    {"path": very_long_path, "kind": "file", "change": "add", "diff": [], "sources": {}},
                    {"path": controlled_path, "kind": "file", "change": "update", "diff": [
                        {"attribute": "mode", "before": 420, "after": 384}
                    ], "sources": {"mode": [{"path": "features/source.rb", "line": 4}]}, "backup_path": "/etc/old.bak"},
                    {"path": unchanged_path, "kind": "file", "change": "unchanged", "diff": [], "sources": {}}
                ]),
                json!([{"path": "/etc/withdrawn", "kind": "file", "fingerprint": "test", "pending": true, "locally_modified": true}]),
                json!([{"name": "reload-profile", "status": "pending", "paths": [very_long_path], "account": null}]),
            )
        } else {
            (json!([]), json!([]), json!([]))
        };
        let report = json!({
            "schema_version": 1, "command": "plan", "exit_code": 0,
            "hosts": [{
                "host": host, "status": "complete", "exit_code": 0,
                "bundle_sha256": bundle["sha256"], "workspace_fingerprint": bundle["workspace_fingerprint"],
                "changes": changes, "actions": actions, "delete_candidates": candidates,
                "errors": [], "incomplete_reasons": []
            }],
        });
        fs::write(root.join(format!("{host}.reply")), report.to_string()).unwrap();
    }
    let ssh = root.join("ssh");
    fs::write(
        &ssh,
        r##"#!/usr/bin/env ruby
host = ARGV[ARGV.index('--') + 1]
STDIN.read
puts File.read("#{host}.reply")
"##,
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();

    // The first build established the mock target's bundle digest. Evaluate
    // the same workspace again to exercise the initiator's diagnostic stream.
    fs::remove_dir_all(root.join("配置/dotm/bundles")).unwrap();

    let args = [
        "plan", "--host", "lab", "--host", "broken", "--host", "idle",
    ];
    let output = run(root, &args);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = stdout(&output);
    for part in [
        very_long_path.as_str(),
        "/etc/escaped",
        "mode: 0644 → 0600",
        "/etc/old.bak",
        "/etc/withdrawn",
        "本地已修改",
        "reload-profile",
        "无变更",
        "预览汇总",
        "broken configuration",
    ] {
        assert!(text.contains(part), "missing {part:?} in {text}");
    }
    assert!(!text.contains("workspace diagnostic"), "{text}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("workspace diagnostic"),
        "{output:?}"
    );
    assert!(!text.contains(unchanged_path), "{text}");
    assert!(!text.contains("features/source.rb"), "{text}");
    assert!(
        !text.contains('\x1b') && !text.contains("\nconfig"),
        "{text}"
    );
    let summary = text.split("预览汇总").nth(1).unwrap();
    assert!(summary.find("lab").unwrap() < summary.find("broken").unwrap());
    assert!(summary.find("broken").unwrap() < summary.find("idle").unwrap());
    assert!(String::from_utf8_lossy(&output.stderr).contains("broken configuration"));

    let verbose = run(root, &["plan", "--host", "lab", "--verbose"]);
    assert!(verbose.status.success(), "{verbose:?}");
    let text = stdout(&verbose);
    assert!(text.contains(unchanged_path), "{text}");
    assert!(text.contains("features/source.rb:4"), "{text}");
    assert!(!text.contains("无变更"), "{text}");

    let decorated = run(
        root,
        &[
            "plan", "--host", "lab", "--color", "never", "--icons", "ascii",
        ],
    );
    assert!(decorated.status.success(), "{decorated:?}");
    let text = stdout(&decorated);
    assert!(text.contains("[HOST] 主机 lab"), "{text}");
    assert!(text.contains("[FILE] 资源"), "{text}");
    assert!(text.contains(&format!("+ {very_long_path}")), "{text}");
    assert!(!has_color(&decorated), "{text}");

    for width in [40, 120] {
        let output = run_with_terminal(dotm(root, &["plan", "--host", "lab"]), width);
        assert!(output.status.success(), "{output:?}");
        let text = console::strip_ansi_codes(stdout(&output));
        assert!(text.contains("◇ 主机 lab"), "{text}");
        assert!(text.contains(&format!("+ {very_long_path}")), "{text}");
    }

    let output = run(root, &["plan", "--host", "lab", "--json"]);
    let decorated = run(
        root,
        &[
            "plan",
            "--host",
            "lab",
            "--json",
            "--verbose",
            "--color",
            "always",
            "--icons",
            "emoji",
        ],
    );
    assert_eq!(decorated.status, output.status);
    assert_eq!(decorated.stdout, output.stdout);
    assert!(!has_color(&decorated), "{decorated:?}");
}

#[test]
fn plan_distinguishes_service_changes_from_unchanged_environment_and_incomplete_checks() {
    let workspace = workspace();
    let root = workspace.path();
    let output = run(root, &["build", "--json", "-H", "lab"]);
    assert!(output.status.success(), "{output:?}");
    let report = build_report::report(&output);
    let bundle = &report["hosts"][0];
    let response = json!({
        "schema_version": 1, "command": "plan", "exit_code": 0, "hosts": [{
            "host": "lab", "status": "complete", "exit_code": 0,
            "bundle_sha256": bundle["sha256"], "workspace_fingerprint": bundle["workspace_fingerprint"],
            "changes": [], "actions": [], "delete_candidates": [],
            "errors": [], "incomplete_reasons": [],
            "systemd_units": [{
                "name": "demo.service", "account": null,
                "enabled": {"before": false, "after": true, "sources": []},
                "running": {"before": true, "after": true, "sources": []}
            }]
        }]
    });
    let ssh = root.join("ssh");
    fs::write(&ssh, "#!/bin/sh\ncat > /dev/null\ncat response.json\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(root.join("response.json"), response.to_string()).unwrap();

    let output = run(root, &["plan", "--host", "lab", "--verbose"]);
    assert!(output.status.success(), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("demo.service"), "{text}");
    assert!(text.contains("enabled: false → true"), "{text}");
    assert!(text.contains("running: true → true"), "{text}");
    assert!(!text.contains("无变更"), "{text}");

    let mut unchanged = response.clone();
    let report = &mut unchanged["hosts"][0];
    let values_path = "/etc/systemd/system/demo.service.d/60-dotm-environment.conf";
    report["systemd_units"] = json!([]);
    report["changes"] = json!([
        {"path": values_path, "kind": "file", "change": "unchanged", "diff": [], "sources": {}}
    ]);
    report["environment"] = json!([{
        "path": values_path,
        "account": null,
        "entry": "the next systemd service start",
        "variables": [{"name": "DOTM_CONFIG", "before": null, "after": "configured", "sources": []}]
    }]);
    fs::write(root.join("response.json"), unchanged.to_string()).unwrap();
    for args in [
        &["plan", "--host", "lab"][..],
        &["plan", "--host", "lab", "--verbose"],
    ] {
        let output = run(root, args);
        assert!(output.status.success(), "{output:?}");
        let text = stdout(&output);
        assert!(text.contains("无变更"), "{args:?}: {text}");
        assert_eq!(
            text.contains("DOTM_CONFIG: \"configured\"（已声明）"),
            args.contains(&"--verbose"),
            "{args:?}: {text}"
        );
    }

    let mut incomplete = response;
    incomplete["exit_code"] = json!(3);
    let report = &mut incomplete["hosts"][0];
    report["systemd_units"] = json!([]);
    report["exit_code"] = json!(3);
    report["status"] = json!("incomplete");
    report["incomplete_reasons"] = json!([{"message": "permission denied"}]);
    fs::write(root.join("response.json"), incomplete.to_string()).unwrap();
    fs::write(
        &ssh,
        "#!/bin/sh\ncat > /dev/null\ncat response.json\nprintf '%s\\n' 'permission denied' >&2\nexit 3\n",
    )
    .unwrap();
    let output = run(root, &["plan", "--host", "lab"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let text = stdout(&output);
    assert!(text.contains("预览不完整"), "{text}");
    assert!(text.contains("permission denied"), "{text}");
    assert!(!text.contains("无变更"), "{text}");
    let stderr_text = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr_text.contains("SSH lab 诊断:") && stderr_text.contains("permission denied"),
        "{stderr_text}"
    );
}

#[test]
fn config_and_error_output_are_concise_chinese_and_respect_color_policy() {
    let workspace = workspace();
    let root = workspace.path();

    let cfg = run(root, &["config"]);
    assert!(cfg.status.success(), "{cfg:?}");
    let cfg_text = stdout(&cfg);
    assert!(
        cfg_text.contains("当前设置") && cfg_text.contains("配置文件"),
        "{cfg_text}"
    );
    assert!(cfg_text.contains("当前工作区"), "{cfg_text}");
    assert!(!cfg_text.contains('\x1b'), "{cfg_text}");

    let err_plain = run(root, &["build", "--host", "broken"]);
    assert_eq!(err_plain.status.code(), Some(2), "{err_plain:?}");
    let err_text = String::from_utf8_lossy(&err_plain.stderr);
    assert!(err_text.starts_with("错误: "), "{err_text}");
    assert!(err_text.contains("broken configuration"), "{err_text}");
    assert!(!err_text.contains('\x1b'), "{err_text}");

    let err_colored = run(root, &["build", "--color", "always", "--host", "broken"]);
    assert_eq!(err_colored.status.code(), Some(2), "{err_colored:?}");
    assert!(
        err_colored.stderr.windows(2).any(|bytes| bytes == b"\x1b["),
        "{:?}",
        String::from_utf8_lossy(&err_colored.stderr)
    );
}
