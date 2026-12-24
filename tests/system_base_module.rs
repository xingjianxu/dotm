#[path = "support/workspace.rs"]
mod workspace;

use workspace::put;

use dotm::build::{Declaration, FileContent, FileData, evaluate};
use serde_json::json;
use tempfile::TempDir;

const SYSCTL: &str = "/etc/sysctl.d/60-dotm-system.conf";
const HEADER: &str = "# Managed by dotm (builtin/system/base)\n";

fn find<'a>(
    declarations: &'a [Declaration<FileContent>],
    kind: &str,
    first: &str,
) -> &'a Declaration<FileContent> {
    declarations
        .iter()
        .find(|d| d.kind == kind && d.arguments.first() == Some(&json!(first)))
        .unwrap_or_else(|| panic!("missing {kind} {first}"))
}

fn rendered<'a>(declarations: &'a [Declaration<FileContent>], path: &str) -> &'a str {
    let file = find(declarations, "file", path);
    if let Some(package_name) = match path {
        "/etc/locale.gen" => Some("glibc"),
        "/etc/hosts" => Some("filesystem"),
        _ => None,
    } {
        assert_eq!(
            file.attributes["package_config"],
            serde_json::json!({"package": package_name, "service": null})
        );
        for attribute in ["owner", "group", "mode"] {
            assert!(!file.attributes.contains_key(attribute), "{attribute}");
        }
    } else {
        assert_eq!(file.attributes["mode"], 0o644);
        assert_eq!(file.attributes["owner"], "root");
        assert_eq!(file.attributes["group"], "root");
    }
    let FileData::Plain { bytes } = &file.content.as_ref().unwrap().data else {
        panic!("expected plain content");
    };
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn builds_system_resources_from_host_and_feature_with_deterministic_output() {
    let root = TempDir::new().unwrap();
    let path = root.path();
    put(
        path,
        "features/baseline.rb",
        r#"use_module "system/base", hostname: "from-feature",
          sysctl: {"vm.swappiness" => 20, "fs.inotify.max_user_watches" => 4096}"#,
    );
    for sysctl in [
        r#""vm.swappiness" => 10, "fs.inotify.max_user_watches" => nil,
           "net.ipv4.conf.Eth0/200.forwarding" => false, "net.ipv4.ip_forward" => true"#,
        r#""net.ipv4.ip_forward" => true, "net.ipv4.conf.Eth0/200.forwarding" => false,
           "fs.inotify.max_user_watches" => nil, "vm.swappiness" => 10"#,
    ] {
        put(
            path,
            "hosts/lab.rb",
            format!(
                r##"default_user "someone"
use_feature "baseline"
use_module "system/base", hostname: "arch-lab.example", timezone: "Asia/Shanghai",
  sysctl: {{{sysctl}}}, extra_config: ["# tuning", "; optional setting", "-vm.dotm_optional_key = 1"]
"##,
            ),
        );
        let evaluated = evaluate(path, "lab").unwrap();
        assert!(evaluated.inputs.reusable);
        let ds = &evaluated.declarations;
        let module_resources: Vec<_> = ds
            .iter()
            .filter(|item| item.module_origin.is_some())
            .collect();
        assert_eq!(module_resources.len(), 6);
        assert!(module_resources.iter().all(|d| d.target_user.is_none()));
        assert_eq!(
            rendered(ds, "/etc/hostname"),
            format!("{HEADER}arch-lab.example\n")
        );
        assert_eq!(
            rendered(ds, SYSCTL),
            format!(
                "{HEADER}net.ipv4.ip_forward = 1\nnet.ipv4.conf.Eth0/200.forwarding = 0\nnet.ipv4.conf.all.send_redirects = 0\nvm.swappiness = 10\n# tuning\n# optional setting\n-vm.dotm_optional_key = 1\n"
            )
        );
        let link = find(ds, "symlink", "/etc/localtime");
        assert_eq!(link.attributes["to"], "/usr/share/zoneinfo/Asia/Shanghai");
        assert_eq!(link.attributes["owner"], "root");
        assert_eq!(link.attributes["group"], "root");
        assert!(
            link.attributes["validate"]
                .as_array()
                .unwrap()
                .contains(&json!("%s"))
        );
        let load = ds
            .iter()
            .find(|d| d.attributes.get("watch") == Some(&json!([SYSCTL])))
            .unwrap();
        let args = load.attributes["command"].as_array().unwrap();
        for flag in [
            "--strict",
            "--prefix=/net/ipv4/ip_forward",
            "--prefix=/net/ipv4/conf/all/forwarding",
            "--prefix=/net/ipv4/conf/Eth0.200/forwarding",
            "--prefix=/net/ipv4/conf/all/send_redirects",
            "--prefix=/vm/swappiness",
            "--prefix=/vm/dotm_optional_key",
        ] {
            assert!(args.contains(&json!(flag)), "{args:?}");
        }
    }
}

#[test]
fn each_system_setting_is_opt_in_except_default_sysctl() {
    let root = TempDir::new().unwrap();
    for (args, count) in [
        ("", 2),
        (
            ", sysctl: {'net.ipv4.ip_forward' => nil, 'net.ipv4.conf.all.send_redirects' => nil}",
            0,
        ),
        (", hostname: 'lab'", 4),
        (", timezone: 'Etc/GMT+5'", 3),
        (", locale: {lang: 'C.utf8'}", 3),
        (", sysctl: {'vm.swappiness' => 10}", 2),
        (", extra_config: 'vm.swappiness = 10'", 2),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'system/base'{args}"),
        );
        let evaluated = evaluate(root.path(), "lab").unwrap();
        assert!(evaluated.inputs.reusable);
        let settings = evaluated
            .declarations
            .iter()
            .filter(|item| item.kind != "packages")
            .count();
        assert_eq!(settings, count, "{args}");
    }
}

#[test]
fn system_tools_default_to_official_packages_and_can_be_replaced() {
    let root = TempDir::new().unwrap();
    for (options, expected) in [
        (
            "",
            &[
                "bind",
                "btop",
                "inetutils",
                "iperf3",
                "lm_sensors",
                "nmap",
                "smartmontools",
                "usbutils",
                "wget",
            ][..],
        ),
        (", package: 'lm_sensors'", &["lm_sensors"]),
        (
            ", package: ['smartmontools', 'btop', 'smartmontools']",
            &["btop", "smartmontools"],
        ),
        (", package: nil", &[]),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'system/base'{options}"),
        );
        let evaluated = evaluate(root.path(), "lab").unwrap();
        assert!(evaluated.inputs.reusable);
        let mut packages = Vec::new();
        for item in &evaluated.declarations {
            assert!(
                matches!(item.kind.as_str(), "packages" | "file" | "action"),
                "{item:?}"
            );
            if item.kind == "packages" {
                assert!(item.target_user.is_none());
                assert_eq!(item.source.path, "builtin/modules/system/base/module.rb");
                packages.extend(item.arguments.iter().map(|arg| arg.as_str().unwrap()));
            }
        }
        assert_eq!(packages, expected, "{options}");
    }

    for (value, diagnostic) in [
        ("[]", "requires a nonempty list"),
        ("'ripgrep'", "package"),
        (":btop", "package"),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'system/base', package: {value}"),
        );
        let error = evaluate(root.path(), "lab").unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
}

#[test]
fn system_module_calls_agree_on_equivalent_package_sets() {
    let root = TempDir::new().unwrap();
    let path = root.path();
    put(
        path,
        "hosts/lab.rb",
        "use_feature 'first'\nuse_feature 'second'",
    );

    let set_packages = |first, second| {
        for (feature, packages) in [("first", first), ("second", second)] {
            put(
                path,
                &format!("features/{feature}.rb"),
                format!("use_module 'system/base', package: {packages}"),
            );
        }
    };
    for (first, second, expected) in [
        (
            "['smartmontools', 'lm_sensors', 'smartmontools']",
            "['lm_sensors', 'smartmontools']",
            json!(["lm_sensors", "smartmontools"]),
        ),
        ("'btop'", "['btop']", json!(["btop"])),
    ] {
        set_packages(first, second);
        let evaluated = evaluate(path, "lab").unwrap();
        let declarations: Vec<_> = evaluated
            .declarations
            .iter()
            .filter(|item| item.kind == "packages")
            .collect();
        let [package] = declarations.as_slice() else {
            panic!("expected one package declaration, got {declarations:?}");
        };
        assert_eq!(json!(package.arguments), expected);
    }

    set_packages("['btop']", "['btop', 'lm_sensors']");
    let error = evaluate(path, "lab").unwrap_err();
    assert!(
        error.to_string().contains("conflicting parameter :package"),
        "{error}"
    );
}

#[test]
fn default_sysctl_can_be_overridden_or_withdrawn_by_equivalent_keys() {
    let root = TempDir::new().unwrap();
    put(root.path(), "hosts/lab.rb", r#"use_module "system/base""#);
    let evaluated = evaluate(root.path(), "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    assert_eq!(
        rendered(&evaluated.declarations, SYSCTL),
        format!("{HEADER}net.ipv4.ip_forward = 1\nnet.ipv4.conf.all.send_redirects = 0\n")
    );

    put(
        root.path(),
        "features/baseline.rb",
        r#"use_module "system/base", sysctl: {
          "net.ipv4.ip_forward" => true,
          "net.ipv4.conf.all.send_redirects" => false
        }"#,
    );
    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_feature "baseline"
use_module "system/base", sysctl: {
          "net.ipv4.ip_forward" => false,
          "net.ipv4.conf.all.send_redirects" => true
        }"#,
    );
    let overridden = evaluate(root.path(), "lab").unwrap();
    assert!(overridden.inputs.reusable);
    assert_eq!(
        rendered(&overridden.declarations, SYSCTL),
        format!("{HEADER}net.ipv4.ip_forward = 0\nnet.ipv4.conf.all.send_redirects = 1\n")
    );

    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_module "system/base", sysctl: {
          "net/ipv4/conf/all/forwarding" => false,
          "net/ipv4/conf/all/send_redirects" => nil
        }"#,
    );
    let slash_override = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        rendered(&slash_override.declarations, SYSCTL),
        format!("{HEADER}net.ipv4.conf.all.forwarding = 0\n")
    );

    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_module "system/base", sysctl: {
          "net.ipv4.conf.all.forwarding" => nil,
          "NET.IPV4.CONF.ALL.SEND_REDIRECTS" => nil
        }"#,
    );
    let withdrawn = evaluate(root.path(), "lab").unwrap();
    assert!(
        withdrawn
            .declarations
            .iter()
            .all(|item| item.kind == "packages")
    );

    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_module "system/base", sysctl: { "net.ipv4.ip_forward" => nil }"#,
    );
    let single_withdraw = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        rendered(&single_withdraw.declarations, SYSCTL),
        format!("{HEADER}net.ipv4.conf.all.send_redirects = 0\n")
    );
}

#[test]
fn forwarding_alias_is_applied_before_other_ipv4_settings() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_module "system/base", sysctl: {
          "net.ipv4.conf.all.accept_redirects" => true, "net.ipv4.conf.all.forwarding" => true
        }"#,
    );
    let evaluation = evaluate(root.path(), "lab").unwrap();
    assert_eq!(
        rendered(&evaluation.declarations, SYSCTL),
        format!(
            "{HEADER}net.ipv4.conf.all.forwarding = 1\nnet.ipv4.conf.all.accept_redirects = 1\nnet.ipv4.conf.all.send_redirects = 0\n"
        )
    );
}

#[test]
fn rejects_ambiguous_keys_and_invalid_system_values() {
    let root = TempDir::new().unwrap();
    for (args, reason) in [
        ("hostname: 'Invalid'", "hostname"),
        ("hostname: 'lab.'", "hostname"),
        ("hostname: 'a' * 64", "hostname"),
        ("timezone: '../UTC'", "timezone"),
        ("timezone: '/etc/passwd'", "timezone"),
        (
            "sysctl: {'vm.swappiness' => 0, 'vm/swappiness' => 1}",
            "duplicate",
        ),
        (
            "sysctl: {'vm.swappiness' => 0, :'vm.swappiness' => nil}",
            "duplicate",
        ),
        ("sysctl: {'net/ipv4/conf/../forwarding' => 1}", "sysctl"),
        (
            "sysctl: {'kernel/hostname' => 'unmanaged'}",
            "kernel.hostname",
        ),
        (
            r#"sysctl: {'vm.swappiness' => "1\nvm.overcommit_memory = 0"}"#,
            "sysctl",
        ),
        ("sysctl: {'vm.swappiness' => []}", "sysctl"),
        (
            "sysctl: {'vm.swappiness' => 1}, extra_config: '-vm/swappiness = 2'",
            "duplicate",
        ),
        (
            "extra_config: 'net.ipv4.conf.*.forwarding = 1'",
            "extra_config",
        ),
        (
            "extra_config: 'kernel/hostname = another-host'",
            "kernel.hostname",
        ),
        (
            "sysctl: {'net.ipv4.ip_forward' => 1, 'net/ipv4/conf/all/forwarding' => 0}",
            "duplicate",
        ),
        (
            "extra_config: 'net.ipv4.conf.all.forwarding = 1'",
            "sysctl:",
        ),
        (
            "extra_config: 'net.ipv4.conf.all.send_redirects = 1'",
            "duplicate",
        ),
        ("extra_config: ['not an assignment']", "extra_config"),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'system/base', {args}"),
        );
        let err = evaluate(root.path(), "lab").unwrap_err().to_string();
        assert!(
            err.contains(reason) && err.contains("builtin/modules/system/base/"),
            "{args}: {err}"
        );
    }
}

#[test]
fn renders_locale_console_hosts_and_boot_modules() {
    let root = TempDir::new().unwrap();
    put(
        root.path(),
        "features/base.rb",
        r#"use_module "system/base", locale: {lang: "C.UTF-8", lc_time: "en_US.UTF-8"},
  vconsole: {font: "eurlatgr"}, hosts: {"192.0.2.8" => {name: "remove.lab"}}"#,
    );
    put(
        root.path(),
        "hosts/lab.rb",
        r#"use_feature "base"
use_module "system/base",
  locale: {lc_messages: "de_DE.UTF-8", lc_time: nil},
  locale_gen: ["en_US.UTF-8", "de_DE.UTF-8"],
  vconsole: {keymap: "de-latin1"},
  hosts: {"2001:0db8::2" => {name: "repo.lab", aliases: "repo"},
          "192.0.2.8" => nil, "192.0.2.2" => {name: "repo.lab", aliases: ["repo"]}},
  kernel_modules: ["i2c-dev", "dummy", "i2c_dev"]
"#,
    );
    let evaluated = evaluate(root.path(), "lab").unwrap();
    assert!(evaluated.inputs.reusable);
    let ds = &evaluated.declarations;
    assert_eq!(
        rendered(ds, "/etc/locale.conf"),
        format!("{HEADER}LANG=C.UTF-8\nLC_MESSAGES=de_DE.UTF-8\n")
    );
    assert_eq!(
        rendered(ds, "/etc/locale.gen"),
        format!("{HEADER}de_DE.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n")
    );
    assert_eq!(
        rendered(ds, "/etc/vconsole.conf"),
        format!("{HEADER}KEYMAP=de-latin1\nFONT=eurlatgr\n")
    );
    assert_eq!(
        rendered(ds, "/etc/hosts"),
        format!(
            "{HEADER}127.0.0.1 localhost\n::1 localhost\n192.0.2.2 repo.lab repo\n2001:db8::2 repo.lab repo\n"
        )
    );
    assert_eq!(
        rendered(ds, "/etc/modules-load.d/60-dotm-system.conf"),
        format!("{HEADER}i2c_dev\ndummy\n")
    );
    for path in ["/etc/locale.conf", "/etc/locale.gen", "/etc/vconsole.conf"] {
        assert!(
            find(ds, "file", path).attributes["validate"]
                .as_array()
                .unwrap()
                .contains(&json!("%s"))
        );
    }
    assert_eq!(
        find(ds, "action", "generate-system-locales").attributes["watch"],
        json!(["/etc/locale.gen", "/etc/locale.conf"])
    );
    assert_eq!(
        find(ds, "action", "apply-system-vconsole").attributes["watch"],
        json!(["/etc/vconsole.conf"])
    );
}

#[test]
fn rejects_unsafe_host_entries_and_invalid_baseline_settings() {
    let root = TempDir::new().unwrap();
    for (args, reason) in [
        ("locale: {lc_all: 'C'}", "locale"),
        (
            "locale: {lang: 'de_DE.UTF-8'}, locale_gen: 'en_US.UTF-8'",
            "locale_gen",
        ),
        ("locale_gen: []", "locale_gen"),
        ("locale_gen: 'en_US.ISO-8859-1'", "locale_gen"),
        ("vconsole: {font: '../bad'}", "vconsole"),
        ("vconsole: {x11: 'us'}", "vconsole"),
        ("hosts: {'127.0.0.1' => {name: 'repo'}}", "hosts"),
        ("hosts: {'::ffff:127.0.0.1' => {name: 'repo'}}", "hosts"),
        ("hosts: {'192.0.2.1' => {name: 'localhost'}}", "hosts"),
        (
            "hosts: {'192.0.2.1' => {name: 'LOCALHOST.localdomain'}}",
            "hosts",
        ),
        (
            "hosts: {'192.0.2.1' => {name: 'repo'}, '192.0.2.2' => {name: 'Repo'}}",
            "hosts",
        ),
        (
            "hosts: {'2001:db8::1' => {name: 'repo'}, '2001:0db8::1' => {name: 'other'}}",
            "hosts",
        ),
        ("kernel_modules: ['-dummy']", "kernel_modules"),
    ] {
        put(
            root.path(),
            "hosts/lab.rb",
            format!("use_module 'system/base', {args}"),
        );
        let Err(error) = evaluate(root.path(), "lab") else {
            panic!("expected rejection for {args}");
        };
        assert!(error.to_string().contains(reason), "{args}: {error}");
    }
}
