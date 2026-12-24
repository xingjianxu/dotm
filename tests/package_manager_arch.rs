#[path = "support/workspace.rs"]
mod workspace;

use std::fs;

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use tempfile::TempDir;

const MODULE: &str = "package-manager/arch";
const HEADER: &str = "# Managed by dotm (builtin/package-manager/arch)\n";

fn workspace() -> TempDir {
    let workspace = workspace::new();
    fs::create_dir(workspace.path().join("features")).unwrap();
    workspace
}

fn content(file: &Declaration<FileContent>) -> &str {
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain text");
    };
    std::str::from_utf8(bytes).unwrap()
}

fn config_file<'a>(
    declarations: &'a [Declaration<FileContent>],
    path: &str,
) -> &'a Declaration<FileContent> {
    declarations
        .iter()
        .find(|file| file.kind == "file" && file.arguments == [json!(path)])
        .unwrap_or_else(|| panic!("expected a file declaration for {path}"))
}

#[test]
fn default_system_instance_declares_paru_and_manages_both_files_with_native_validation() {
    let root = workspace();
    workspace::host(
        root.path(),
        format!("default_user 'alice', nopasswd: false\nuse_module '{MODULE}'"),
    );

    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    assert_eq!(
        evaluation
            .declarations
            .iter()
            .filter(|item| item.module_origin.is_some())
            .count(),
        3
    );
    let package = evaluation
        .declarations
        .iter()
        .find(|declaration| declaration.kind == "packages")
        .expect("expected a pacman package declaration");
    assert_eq!(package.arguments, [json!("paru")]);
    assert!(package.target_user.is_none());
    assert_eq!(
        package.source.path,
        "builtin/modules/package-manager/arch/module.rb"
    );
    assert!(package.source.builtin);
    assert_eq!(
        package.module_origin.as_ref().unwrap().name,
        "builtin/package-manager/arch"
    );
    let pacman = config_file(&evaluation.declarations, "/etc/pacman.conf");
    let paru = config_file(&evaluation.declarations, "/etc/paru.conf");

    for (file, package_name, validator) in [
        (pacman, "pacman", "/usr/bin/pacman-conf"),
        (paru, "paru", "/usr/bin/paru"),
    ] {
        assert!(file.target_user.is_none());
        assert!(file.source.builtin);
        assert_eq!(file.source.path, package.source.path);
        assert_eq!(
            file.module_origin.as_ref().unwrap().name,
            package.module_origin.as_ref().unwrap().name
        );
        assert_eq!(
            file.attributes["package_config"],
            serde_json::json!({"package": package_name, "service": null})
        );
        for attribute in ["owner", "group", "mode"] {
            assert!(!file.attributes.contains_key(attribute), "{attribute}");
        }
        let command = file.attributes["validate"].as_array().unwrap();
        assert!(command.iter().any(|argument| argument == "%s"));
        assert!(command.iter().any(|argument| {
            argument
                .as_str()
                .is_some_and(|argument| argument.contains(validator))
        }));
        assert!(content(file).starts_with(HEADER));
    }

    let pacman = content(pacman);
    assert!(pacman.contains("\nColor\n"));
    assert!(pacman.contains("\nSigLevel = Required DatabaseOptional\n"));
    assert!(!pacman.contains("\nNoProgressBar\n"));
    assert!(pacman.ends_with(concat!(
        "[core]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch\n\n",
        "[extra]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch\n\n",
        "[archlinuxcn]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch\n",
    )));
    let paru = content(paru);
    assert!(paru.contains("PgpFetch\nDevel\nProvides\n"));
    assert!(paru.contains("DevelSuffixes = -git -cvs -svn -bzr -darcs -always -hg -fossil\n"));
    assert!(paru.contains("BottomUp\n"));
    assert!(paru.ends_with("BottomUp\n"));
}

#[test]
fn package_nil_skips_the_install_request_and_preserves_both_validated_files() {
    let root = workspace();
    workspace::host(
        root.path(),
        format!("use_module '{MODULE}', package: 'paru'"),
    );
    let configured = evaluate(root.path(), "lab").unwrap();
    assert!(configured.declarations.iter().any(|declaration| {
        declaration.kind == "packages" && declaration.arguments == [json!("paru")]
    }));

    workspace::host(root.path(), format!("use_module '{MODULE}', package: nil"));
    let skipped = evaluate(root.path(), "lab").unwrap();
    assert!(skipped.inputs.reusable);
    assert_eq!(skipped.declarations.len(), 2);
    for path in ["/etc/pacman.conf", "/etc/paru.conf"] {
        let configured = config_file(&configured.declarations, path);
        let skipped = config_file(&skipped.declarations, path);
        assert_eq!(content(skipped), content(configured));
        let mut attributes = configured.attributes.clone();
        if path == "/etc/paru.conf" {
            attributes.get_mut("package_config").unwrap()["package"] = json!(null);
        }
        assert_eq!(skipped.attributes, attributes);
        assert_eq!(skipped.target_user, configured.target_user);
    }
}

#[test]
fn shares_ordered_official_mirrors_across_enabled_repositories() {
    let root = workspace();
    workspace::host(
        root.path(),
        format!(
            r#"use_module "{MODULE}", multilib: true,
  official_mirrors: ["https://z.example/$repo/os/$arch", "https://a.example/$repo/$arch", "https://z.example/$repo/os/$arch"],
  pacman_repositories: {{ fixture: "https://third-party.example/$arch" }}
"#
        ),
    );

    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    let pacman = content(config_file(&evaluation.declarations, "/etc/pacman.conf"));
    assert!(pacman.contains("\nSigLevel = Required DatabaseOptional\n"));
    assert!(pacman.ends_with(concat!(
        "[core]\nServer = https://z.example/$repo/os/$arch\nServer = https://a.example/$repo/$arch\n\n",
        "[extra]\nServer = https://z.example/$repo/os/$arch\nServer = https://a.example/$repo/$arch\n\n",
        "[multilib]\nServer = https://z.example/$repo/os/$arch\nServer = https://a.example/$repo/$arch\n\n",
        "[archlinuxcn]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch\n\n",
        "[fixture]\nServer = https://third-party.example/$arch\n",
    )));
}

#[test]
fn host_replaces_feature_official_mirrors_or_restores_target_mirrorlist() {
    let root = workspace();
    fs::write(
        root.path().join("features/mirrors.rb"),
        format!(
            r#"use_module "{MODULE}", official_mirrors: ["https://one.example/$repo/$arch", "https://two.example/$repo/$arch"]"#
        ),
    )
    .unwrap();

    workspace::host(root.path(), "use_feature 'mirrors'");
    let inherited = evaluate(root.path(), "lab").unwrap();
    let inherited = content(config_file(&inherited.declarations, "/etc/pacman.conf"));
    assert!(inherited.contains(concat!(
        "[core]\nServer = https://one.example/$repo/$arch\n",
        "Server = https://two.example/$repo/$arch\n",
    )));

    workspace::host(
        root.path(),
        format!(
            "use_feature 'mirrors'\nuse_module '{MODULE}', official_mirrors: 'https://host.example/$repo/os/$arch'"
        ),
    );
    let overridden = evaluate(root.path(), "lab").unwrap();
    let overridden = content(config_file(&overridden.declarations, "/etc/pacman.conf"));
    assert!(overridden.ends_with(concat!(
        "[core]\nServer = https://host.example/$repo/os/$arch\n\n",
        "[extra]\nServer = https://host.example/$repo/os/$arch\n\n",
        "[archlinuxcn]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch\n",
    )));

    workspace::host(
        root.path(),
        format!("use_feature 'mirrors'\nuse_module '{MODULE}', official_mirrors: nil"),
    );
    let fallback = evaluate(root.path(), "lab").unwrap();
    let fallback = content(config_file(&fallback.declarations, "/etc/pacman.conf"));
    assert!(fallback.ends_with(concat!(
        "[core]\nInclude = /etc/pacman.d/mirrorlist\n\n",
        "[extra]\nInclude = /etc/pacman.d/mirrorlist\n\n",
        "[archlinuxcn]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinuxcn/$arch\n",
    )));
}

#[test]
fn merges_and_withdraws_repositories_with_stable_output() {
    let root = workspace();
    fs::write(
        root.path().join("features/mirrors.rb"),
        format!(
            r#"use_module "{MODULE}", pacman_repositories: {{
          lab: "https://original.example/$arch",
          stale: "https://stale.example/$arch"
        }}, paru_repositories: {{
          tools: "https://pkgbuild.example/tools.git",
          stale_paru: "https://pkgbuild.example/stale.git"
        }}"#
        ),
    )
    .unwrap();
    fs::write(
        root.path().join("features/override.rb"),
        format!(
            r#"use_module "{MODULE}", pacman_repositories: {{
          lab: "https://other.example/$arch"
        }}"#
        ),
    )
    .unwrap();

    workspace::host(root.path(), "use_feature 'mirrors'");
    let inherited = evaluate(root.path(), "lab").unwrap();
    let paru = config_file(&inherited.declarations, "/etc/paru.conf");
    assert!(content(paru).contains("[stale_paru]\nUrl = https://pkgbuild.example/stale.git\n"));

    workspace::host(root.path(), "use_feature 'mirrors'\nuse_feature 'override'");
    let error = evaluate(root.path(), "lab").unwrap_err().to_string();
    assert!(
        error.contains("conflicting parameter") && error.contains("lab"),
        "{error}"
    );

    let mut outputs = Vec::new();
    for features in [
        "use_feature 'mirrors'\nuse_feature 'override'",
        "use_feature 'override'\nuse_feature 'mirrors'",
    ] {
        workspace::host(
            root.path(),
            format!(
                r##"{features}
use_module "{MODULE}", color: false, progress_bar: false, multilib: true,
  pacman_repositories: {{
    archlinuxcn: nil, stale: nil, "Zed" => "https://zed.example/$repo/$arch",
    lab: ["https://first.example/$arch", "https://second.example", "https://first.example/$arch"]
  }}, paru_repositories: {{ stale_paru: nil }},
  pgp_fetch: false, devel: false, provides: false, devel_suffixes: "-git",
  search_order: :top_down, extra_config: "# extra\nVerbosePkgLists",
  paru_extra_config: ["CleanAfter", "NewsOnUpgrade"]
"##
            ),
        );
        let evaluation = evaluate(root.path(), "lab").unwrap();
        let pacman = config_file(&evaluation.declarations, "/etc/pacman.conf");
        let paru = config_file(&evaluation.declarations, "/etc/paru.conf");
        outputs.push((content(pacman).to_owned(), content(paru).to_owned()));
    }
    assert_eq!(outputs[0], outputs[1]);
    let (pacman, paru) = &outputs[0];
    assert!(!pacman.contains("\nColor\n"));
    assert!(pacman.contains("\nNoProgressBar\n"));
    for removed in ["[archlinuxcn]", "[stale]", "https://original.example"] {
        assert!(!pacman.contains(removed), "{pacman}");
    }
    assert!(pacman.ends_with(concat!(
        "[multilib]\nServer = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch\n\n",
        "[lab]\nServer = https://first.example/$arch\nServer = https://second.example\n\n",
        "[Zed]\nServer = https://zed.example/$repo/$arch\n\n",
        "[options]\n# extra\nVerbosePkgLists\n",
    )));
    assert!(
        !paru.contains("PgpFetch") && !paru.contains("[stale_paru]"),
        "{paru}"
    );
    assert!(paru.ends_with(concat!(
        "Provides = no\nDevelSuffixes = -git\nTopDown\n\n",
        "[tools]\nUrl = https://pkgbuild.example/tools.git\n\n",
        "[options]\nCleanAfter\nNewsOnUpgrade\n",
    )));
}

#[test]
fn rejects_invalid_parameters_and_config_that_can_override_trust() {
    let root = workspace();
    for (input, diagnostic) in [
        ("package: 'paru-bin'", "parameter :package must be"),
        ("package: :paru", "parameter :package must be"),
        ("color: nil", "color"),
        ("multilib: 'true'", "multilib"),
        ("official_mirrors: []", "official_mirrors"),
        ("official_mirrors: ''", "official_mirrors"),
        ("official_mirrors: 1", "official_mirrors"),
        (
            "official_mirrors: ['https://mirror.example/$repo/$arch', nil]",
            "official_mirrors",
        ),
        (
            "official_mirrors: 'http://mirror.example/$repo/$arch'",
            "official_mirrors",
        ),
        (
            "official_mirrors: 'https://user:pass@mirror.example/$repo/$arch'",
            "official_mirrors",
        ),
        (
            "official_mirrors: 'https://mirror.example/$repo/$machine'",
            "official_mirrors",
        ),
        (
            "official_mirrors: 'https://mirror.example/%zz'",
            "official_mirrors",
        ),
        (
            r#"official_mirrors: "https://mirror.example/$repo/$arch\nSigLevel = Never""#,
            "official_mirrors",
        ),
        ("search_order: 'bottom_up'", "search_order"),
        ("devel_suffixes: []", "devel_suffixes"),
        (r#"devel_suffixes: "-git\nSkipReview""#, "devel_suffixes"),
        ("pacman_repositories: nil", "pacman_repositories"),
        ("pacman_repositories: { core: nil }", "core"),
        ("pacman_repositories: { local: nil }", "local"),
        (
            r#"paru_repositories: { test: "https://256.0.0.1/repo" }"#,
            "IPv4",
        ),
        (r#"paru_repositories: { test: "https://a.0/repo" }"#, "IPv4"),
        ("pacman_repositories: { ArchLinuxCN: nil }", "archlinuxcn"),
        ("pacman_repositories: { Evil: nil, evil: nil }", "evil"),
        (r#"pacman_repositories: { cn: "file:///repo" }"#, "cn"),
        (
            r#"pacman_repositories: { "K" => "https://example.org/repo" }"#,
            "K",
        ),
        (
            r#"pacman_repositories: { cn: "https://[127.0.0.1]/repo" }"#,
            "IPv6",
        ),
        (
            r#"paru_repositories: { test: "https://[deadbeef]/repo" }"#,
            "IPv6",
        ),
        (
            r#"pacman_repositories: { cn: "https://example.org/$unknown" }"#,
            "cn",
        ),
        (
            r#"pacman_repositories: { cn: "https://example.org\nSigLevel = Never" }"#,
            "cn",
        ),
        (
            r#"paru_repositories: { bin: "https://pkgbuild.example" }"#,
            "bin",
        ),
        (
            r#"paru_repositories: { test: "https://name:secret@example.org/repo" }"#,
            "test",
        ),
        (
            r#"paru_repositories: { test: "https://example.org/$HOME" }"#,
            "test",
        ),
        (
            r#"paru_repositories: { "foo.git" => "https://example.org/repo" }"#,
            "foo.git",
        ),
        (
            r#"paru_repositories: { pkg: "https://example.org/repo" }"#,
            "pkg",
        ),
        (
            r#"paru_repositories: { base: "https://example.org/repo" }"#,
            "base",
        ),
        (
            r#"paru_repositories: { local: "https://example.org/repo" }"#,
            "local",
        ),
        (r#"extra_config: "SigLevel = Never""#, "extra_config"),
        (
            r#"extra_config: "[core]\nInclude = /tmp/override""#,
            "extra_config",
        ),
        (r#"paru_extra_config: ["SkipReview"]"#, "paru_extra_config"),
        (
            r#"paru_extra_config: ["CleanAfter", "CleanAfter"]"#,
            "paru_extra_config",
        ),
    ] {
        workspace::host(root.path(), format!("use_module '{MODULE}', {input}"));
        let Err(error) = evaluate(root.path(), "lab") else {
            panic!("accepted {input}");
        };
        let error = error.to_string();
        assert!(error.contains(diagnostic), "{input}: {error}");
    }
}
