#[path = "support/workspace.rs"]
mod workspace;

#[path = "support/fish.rs"]
mod fish;

use fish::{DROPIN, HEADER, config, file};

use std::fs;

use dotm::build::evaluate;
use dotm::bundle::Cache;
use serde_json::json;

#[test]
fn defaults_to_the_fish_package_and_shortcuts_with_plugins_disabled() {
    let root = workspace::new();
    workspace::host(root.path(), "default_user 'alice'\nuse_module 'shell/fish'");
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        evaluation
            .declarations
            .iter()
            .filter(|item| item
                .module_origin
                .as_ref()
                .is_some_and(|origin| origin.name == "builtin/shell/fish"))
            .count(),
        3
    );
    let package = evaluation
        .declarations
        .iter()
        .find(|item| {
            item.kind == "packages"
                && item
                    .module_origin
                    .as_ref()
                    .is_some_and(|origin| origin.name == "builtin/shell/fish")
        })
        .unwrap();
    assert_eq!(package.arguments, [json!("fish")]);
    let startup = config(&evaluation, "alice", DROPIN);
    assert!(startup.contains("fish_add_path --path --move --prepend -- ~/'.local/bin'\n"));
    assert!(startup.contains("if status is-interactive\n"));
    assert_eq!(startup.matches("builtin abbr --add").count(), 4);
    for (name, expansion) in [
        ("..", "cd .."),
        ("...", "cd ../.."),
        ("md", "mkdir -p"),
        ("se", "sudoedit"),
    ] {
        assert!(startup.contains(&format!("builtin abbr --add -- '{name}' '{expansion}'")));
    }
    assert!(
        config(&evaluation, "alice", "~/.config/fish/functions/take.fish")
            .contains("function take")
    );
    assert!(!startup.contains("autopair"));
    assert!(evaluation.inputs.reusable);
}

#[test]
fn disabling_shortcuts_skips_empty_settings() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        "default_user 'alice'\nuse_module 'shell/fish', package: nil, shortcuts: false, path_prepend: nil, functions: {old: nil}, extra_config: ['   ']",
    );
    assert!(
        evaluate(root.path(), "lab")
            .unwrap()
            .declarations
            .iter()
            .all(|item| item.module_origin.is_none())
    );
}

#[test]
fn bundled_shortcuts_and_plugins_honor_per_user_overrides() {
    let root = workspace::new();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/bundled.rb"),
        r#"use_module 'shell/fish', package: nil, plugins: {autopair: true}
use_module 'shell/fish', plugins: {systemd: true}, abbreviations: {jr: 'journalctl -n 20'}
"#,
    )
    .unwrap();
    workspace::host(
        root.path(),
        r#"default_user 'alice'
use_feature 'bundled'
use_module 'shell/fish', plugins: {autopair: nil},
  abbreviations: {'md' => 'mkdir -pv', '...' => nil, jr: nil}, functions: {'take' => 'echo override'}
for_user 'bob' do
  use_feature 'builtin/shell', login_shell: nil, package: nil,
    fish: {package: nil, shortcuts: false, plugins: {autopair: true, systemd: true}}
  use_module 'shell/fish', config_dir: '~/other/fish', plugins: {systemd: false}
end
for_user 'carol' do
  use_feature 'bundled'
  use_module 'shell/fish', functions: {take: nil}, aliases: {systemctl: 'echo custom-systemctl'}
end
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let alice = config(&evaluation, "alice", DROPIN);
    assert!(alice.contains("'md' 'mkdir -pv'"));
    assert!(alice.contains("'scu' 'systemctl --user'"));
    assert!(!alice.contains("'...'"));
    assert!(!alice.contains("'jr'"));
    assert!(!alice.contains("_autopair_"));
    assert!(
        file(
            &evaluation,
            "alice",
            "~/.config/fish/functions/_autopair_tab.fish"
        )
        .is_none()
    );
    assert!(
        config(&evaluation, "alice", "~/.config/fish/functions/take.fish")
            .contains("echo override")
    );
    assert!(
        config(
            &evaluation,
            "alice",
            "~/.config/fish/functions/systemctl.fish"
        )
        .contains("command sudo systemctl")
    );

    let bob = config(&evaluation, "bob", "~/other/fish/conf.d/50-dotm.fish");
    assert!(bob.contains("_autopair_fish_key_bindings"));
    assert!(!bob.contains("'scu'"));
    assert!(!bob.contains("'md'"));
    assert!(file(&evaluation, "bob", "~/other/fish/functions/take.fish").is_none());
    assert!(file(&evaluation, "bob", "~/other/fish/functions/systemctl.fish").is_none());
    assert!(
        config(
            &evaluation,
            "bob",
            "~/other/fish/functions/_autopair_tab.fish"
        )
        .contains("function _autopair_tab")
    );

    let carol = config(&evaluation, "carol", DROPIN);
    assert!(carol.contains("function systemctl"));
    assert!(carol.contains("echo custom-systemctl $argv"));
    assert!(carol.contains("'jr' 'journalctl -n 20'"));
    assert!(
        file(
            &evaluation,
            "carol",
            "~/.config/fish/functions/systemctl.fish"
        )
        .is_none()
    );
    assert!(file(&evaluation, "carol", "~/.config/fish/functions/take.fish").is_none());
    assert!(evaluation.inputs.reusable);
}

#[test]
fn explicit_commands_shadow_only_bundled_abbreviations() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        r#"default_user 'alice'
use_module 'shell/fish', package: nil, plugins: {systemd: true},
  aliases: {md: 'echo alias', sc: 'echo systemctl'},
  functions: {se: 'echo function', jr: 'echo journalctl', jru: 'echo user journalctl'},
  abbreviations: {sc: 'systemctl status', jru: 'journalctl --user --follow'}
for_user 'bob' do
  use_module 'shell/fish', package: nil, plugins: {systemd: true},
    aliases: {md: nil, sc: nil}, functions: {se: nil, jr: nil}
end
"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    let alice = config(&evaluation, "alice", DROPIN);
    for name in ["md", "se", "jr"] {
        assert!(!alice.contains(&format!("builtin abbr --add -- '{name}'")));
    }
    assert!(alice.contains("'sc' 'systemctl status'"));
    assert!(alice.contains("'jru' 'journalctl --user --follow'"));
    assert!(alice.contains("function md"));
    assert!(
        config(&evaluation, "alice", "~/.config/fish/functions/se.fish").contains("echo function")
    );

    let bob = config(&evaluation, "bob", DROPIN);
    for (name, expansion) in [
        ("md", "mkdir -p"),
        ("se", "sudoedit"),
        ("sc", "systemctl"),
        ("jr", "journalctl"),
    ] {
        assert!(bob.contains(&format!("builtin abbr --add -- '{name}' '{expansion}'")));
    }
}

#[test]
fn bundled_plugin_resources_allow_build_cache_hits() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        r#"warn 'evaluated Fish plugins'
default_user 'alice'
use_module 'shell/fish', plugins: {autopair: true, systemd: true}
"#,
    );
    let cache = Cache::at(root.path().join("cache"));
    let first = cache.build(root.path(), "lab").unwrap();
    assert_eq!(first.logs, b"evaluated Fish plugins\n");

    let second = cache.build(root.path(), "lab").unwrap();
    assert!(second.logs.is_empty());
    assert_eq!(first.info.sha256, second.info.sha256);
}

#[test]
fn fish_module_sets_or_releases_the_login_shell() {
    let root = workspace::new();
    for (switch, setting) in [
        (
            true,
            json!({"path": "/usr/bin/fish", "on_withdrawal": "/usr/bin/bash"}),
        ),
        (false, json!(null)),
    ] {
        workspace::host(
            root.path(),
            format!(
                "default_user 'alice'\nuse_module 'shell/fish', package: nil, shortcuts: false, path_prepend: nil, as_login_shell: {switch}"
            ),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        let rendered: Vec<_> = evaluation
            .declarations
            .iter()
            .filter(|item| item.module_origin.is_some())
            .collect();
        let [shell] = rendered.as_slice() else {
            panic!("expected one login shell declaration for as_login_shell: {switch}");
        };
        assert_eq!(shell.kind, "login_shell");
        assert_eq!(shell.target_user.as_deref(), Some("alice"));
        assert_eq!(
            shell.attributes["shell"],
            json!({"$dotm": "default", "value": setting})
        );
    }
}

#[test]
fn selects_user_files_merges_maps_and_preserves_literal_values() {
    let root = workspace::new();
    fs::create_dir(root.path().join("features")).unwrap();
    fs::write(
        root.path().join("features/defaults.rb"),
        r#"
use_module 'shell/fish', package: nil, env: { proxy: 'original', PROXY: '$HOME' },
  aliases: { gs: 'git status' }, abbreviations: { co: 'git checkout' },
  functions: { gone: 'true', passthru: 'printf "%s\n" $argv' },
  completions: { deploy: 'complete -c deploy -a start' }
"#,
    )
    .unwrap();
    let mut previous = None;
    for env in [
        r#"{ proxy: "override", EMPTY: "" }"#,
        r#"{ EMPTY: "", proxy: "override" }"#,
    ] {
        workspace::host(
            root.path(),
            format!(
                r#"default_user 'alice'
use_feature 'defaults'
use_module 'shell/fish', env: {env}, path_prepend: [ '~/my bin', "/literal/'back\\slash", '~/my bin' ],
  aliases: {{ gs: nil, ll: 'ls -lh' }}, abbreviations: {{ '..' => 'cd ..' }},
  greeting: '', extra_config: ['# last', 'true'],
  functions: {{ gone: nil, Greet: {{ script: "function Greet\n echo hi\nend\n" }} }}
for_user 'bob' do
  use_module 'shell/fish', package: nil, config_dir: '~/other/fish', env: {{ HOME_TEST: 'bob' }}
end"#
            ),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        assert!(evaluation.inputs.reusable);
        assert_eq!(
            evaluation
                .declarations
                .iter()
                .filter(|item| item
                    .module_origin
                    .as_ref()
                    .is_some_and(|origin| origin.name == "builtin/shell/fish"))
                .count(),
            7
        );
        let snippet = config(&evaluation, "alice", DROPIN);
        assert!(snippet.contains("set -gx proxy 'override'"));
        assert!(snippet.contains("set -gx PROXY '$HOME'"));
        assert!(snippet.contains("set -gx EMPTY ''"));

        assert_eq!(snippet.matches("my bin").count(), 1);
        assert!(snippet.contains(
            r"fish_add_path --path --move --prepend -- ~/'my bin' '/literal/\'back\\slash'"
        ));
        assert!(snippet.contains("if status is-interactive"));
        assert!(snippet.contains("fish_greeting"));
        assert!(snippet.contains("ls -lh"));
        assert!(!snippet.contains("git status"));
        assert!(snippet.contains("git checkout"));
        assert!(snippet.ends_with("# last\ntrue\n"));
        if let Some(last) = previous.replace(snippet.to_owned()) {
            assert_eq!(last, snippet);
        }
        assert!(
            config(
                &evaluation,
                "alice",
                "~/.config/fish/functions/passthru.fish"
            )
            .contains("printf \"%s\\n\" $argv")
        );
        assert_eq!(
            config(&evaluation, "alice", "~/.config/fish/functions/Greet.fish"),
            format!("{HEADER}function Greet\n echo hi\nend\n")
        );
        assert_eq!(
            config(
                &evaluation,
                "alice",
                "~/.config/fish/completions/deploy.fish"
            ),
            format!("{HEADER}complete -c deploy -a start\n")
        );
        let bob = config(&evaluation, "bob", "~/other/fish/conf.d/50-dotm.fish");
        assert!(bob.contains("HOME_TEST"));
        assert!(!bob.contains("git checkout"));
    }
}

#[test]
fn only_autoload_scripts_do_not_take_over_the_startup_snippet() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        "default_user 'alice'\nuse_module 'shell/fish', package: nil, shortcuts: false, path_prepend: nil, functions: {foo: 'true', Foo: 'false'}, completions: {'g++' => 'complete -c g++ -l help'}",
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        evaluation
            .declarations
            .iter()
            .filter(|item| item
                .module_origin
                .as_ref()
                .is_some_and(|origin| origin.name == "builtin/shell/fish"))
            .count(),
        3
    );
    for (path, text) in [
        ("functions/foo.fish", "true"),
        ("functions/Foo.fish", "false"),
        ("completions/g++.fish", "complete -c g++"),
    ] {
        assert!(config(&evaluation, "alice", &format!("~/.config/fish/{path}")).contains(text));
    }
}

#[test]
fn rejects_invalid_declarations_and_conflicting_function_names() {
    let root = workspace::new();
    for (args, reason) in [
        ("package: 'fish-git'", "package"),
        ("shortcuts: nil", "shortcuts"),
        ("shortcuts: 'true'", "shortcuts"),
        ("plugins: nil", "plugins"),
        ("plugins: [:autopair]", "plugins"),
        ("plugins: {other: true}", "unknown keys"),
        ("plugins: {autopair: 'true'}", "plugins"),
        (
            "plugins: {'systemd' => false, systemd: true}",
            "duplicate key",
        ),
        ("as_login_shell: nil", "as_login_shell"),
        ("as_login_shell: :fish", "as_login_shell"),
        ("login_shell: :fish", "unknown module parameter"),
        ("config_dir: 'fish'", "config_dir"),
        ("config_dir: '~/.config/../fish'", "config_dir"),
        ("env: {'bad-name' => 'abc'}", "env"),
        ("env: {key: false}", "env"),
        ("env: {PWD: '/tmp'}", "env"),
        ("env: {status: '0'}", "env"),
        ("env: {umask: '077'}", "env"),
        ("env: {'KEY' => 'x', KEY: nil}", "duplicate key"),
        ("path_prepend: []", "path_prepend"),
        ("path_prepend: 'relative'", "path_prepend"),
        ("path_prepend: '/bin:/sbin'", "path_prepend"),
        ("greeting: false", "greeting"),
        (r#"greeting: "hello\nworld""#, "greeting"),
        ("aliases: { hi: '  ' }", "aliases"),
        ("aliases: { if: 'echo invalid' }", "aliases"),
        ("aliases: { foo: 'foo' }, functions: { foo: 'true' }", "foo"),
        ("abbreviations: {'two words' => 'ls'}", "abbreviations"),
        (r#"abbreviations: {a: "x\ny"}"#, "abbreviations"),
        ("functions: {'../foo' => nil}", "functions"),
        ("functions: {a: {source: 'a.fish'}}", "functions"),
        ("functions: {a: {script: nil}}", "functions"),
        ("functions: {a: false}", "functions"),
        (r#"functions: {a: "echo a\recho b"}"#, "functions"),
        ("completions: {'../cmd' => 'true'}", "completions"),
        ("completions: {cmd: []}", "completions"),
        (r#"extra_config: ["a\nb"]"#, "extra_config"),
    ] {
        workspace::host(
            root.path(),
            format!("default_user 'user'\nuse_module 'shell/fish', {args}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(error.contains(reason), "{args}: {error}");
    }
    workspace::host(root.path(), "use_module 'shell/fish'");
    assert!(
        evaluate(root.path(), "lab")
            .unwrap_err()
            .to_string()
            .contains("scope :user")
    );
}

#[test]
fn script_files_keep_crlf_content_and_strip_the_initial_bom() {
    let root = workspace::new();
    workspace::host(
        root.path(),
        r#"default_user 'alice'
use_module 'shell/fish', package: nil,
  functions: {g: {script: "\uFEFFfunction g\r\n  printf '%s' hi\r\nend\r\n"}, f: "\uFEFFecho a\r\necho b"},
  completions: {g: "\uFEFFcomplete -c g -a hi\r\n"}"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        config(&evaluation, "alice", "~/.config/fish/functions/g.fish"),
        format!("{HEADER}function g\r\n  printf '%s' hi\r\nend\r\n")
    );
    assert_eq!(
        config(&evaluation, "alice", "~/.config/fish/functions/f.fish"),
        format!("{HEADER}function f\necho a\r\necho b\nend\n")
    );
    assert_eq!(
        config(&evaluation, "alice", "~/.config/fish/completions/g.fish"),
        format!("{HEADER}complete -c g -a hi\r\n")
    );
}

#[test]
fn aliases_are_checked_before_startup_and_preserve_fish_wrapping_behavior() {
    use std::io::ErrorKind;
    use std::process::Command;

    let root = workspace::new();
    let run = |options: &[&str]| {
        Command::new("fish")
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("TERM", "xterm")
            .current_dir(root.path())
            .arg("--no-config")
            .args(options)
            .output()
    };
    // The initiator can build without Fish. Arch E2E always runs the target validator.
    if matches!(run(&["--version"]), Err(error) if error.kind() == ErrorKind::NotFound) {
        eprintln!("未找到 fish，跳过宿主启动片段验证");
        return;
    }
    let snippet = root.path().join("startup.fish");
    let render = |declaration: &str| {
        workspace::host(
            root.path(),
            format!("default_user 'alice'\nuse_module 'shell/fish', package: nil, {declaration}"),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        fs::write(&snippet, config(&evaluation, "alice", DROPIN)).unwrap();
    };
    render("aliases: {bad: 'if true'}");
    assert!(
        !run(&["--no-execute", "startup.fish"])
            .unwrap()
            .status
            .success()
    );

    render("aliases: {dsort: 'sort -r', sort: 'sort -r', cd: 'cd --'}");
    let probe = run(&[
        "--interactive",
        "--command",
        r#"
        source startup.fish; or exit 1
        alias | string match -q -- "alias dsort *"; or exit 2
        complete -c sort -xa DOTM_TEST_COMPLETION
        complete -C 'dsort DOTM_TEST_' | string match -q -- DOTM_TEST_COMPLETION; or exit 3
        cd /; and test "$PWD" = /; or exit 4
        printf '%s\n' one two | sort
    "#,
    ])
    .unwrap();
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    assert_eq!(probe.stdout, b"two\none\n");

    render(
        "aliases: {alias: 'false', abbr: 'false', zzz: 'echo ok'}, abbreviations: {g: 'git status'}",
    );
    let probe = run(&[
        "--interactive",
        "--command",
        "source startup.fish; and builtin abbr --query g; and zzz tail",
    ])
    .unwrap();
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    assert_eq!(probe.stdout, b"ok tail\n");
}
