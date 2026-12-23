use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Output};

fn config(home: &Path, xdg: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dotm"))
        .args(["config"])
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg)
        .env_remove("DOTM_WORKSPACE")
        .output()
        .unwrap()
}

#[test]
fn user_settings_use_xdg_or_home_and_preserve_other_keys() {
    let area = tempfile::tempdir().unwrap();
    let home = area.path().join("home");
    let xdg = area.path().join("config");
    let xdg_file = xdg.join("dotm/config.toml");

    for args in [["set", "repo", "/path with spaces"], ["set", "jobs", "1"]] {
        let output = config(&home, &xdg, &args);
        assert!(output.status.success(), "{:?}", output);
    }
    let contents = fs::read_to_string(&xdg_file).unwrap();
    assert!(contents.contains("repo = \"/path with spaces\""));
    assert!(contents.contains("jobs = 1"));

    let output = config(&home, &xdg, &["unset", "repo"]);
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(fs::read_to_string(&xdg_file).unwrap().trim(), "jobs = 1");

    let output = config(&home, Path::new(""), &["set", "jobs", "2"]);
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(
        fs::read_to_string(home.join(".config/dotm/config.toml"))
            .unwrap()
            .trim(),
        "jobs = 2"
    );
    assert_eq!(fs::read_to_string(&xdg_file).unwrap().trim(), "jobs = 1");
}

#[test]
fn invalid_user_settings_report_key_and_file_without_writing() {
    let area = tempfile::tempdir().unwrap();
    let xdg = area.path();
    let file = xdg.join("dotm/config.toml");
    fs::create_dir(file.parent().unwrap()).unwrap();

    for (contents, bad_key) in [("host = 'lab'\n", "host"), ("extra = 1\n", "extra")] {
        fs::write(&file, contents).unwrap();
        let output = config(xdg, xdg, &["set", "jobs", "2"]);
        assert_eq!(output.status.code(), Some(2));
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(file.to_str().unwrap()), "{diagnostic}");
        assert!(diagnostic.contains(bad_key), "{diagnostic}");
        assert_eq!(fs::read_to_string(&file).unwrap(), contents);
    }

    fs::write(&file, "jobs = 1\n").unwrap();
    for (key, value) in [("repo", "relative"), ("jobs", "0"), ("jobs", "1.0")] {
        let output = config(xdg, xdg, &["set", key, value]);
        assert_eq!(output.status.code(), Some(2));
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains(file.to_str().unwrap()), "{diagnostic}");
        assert!(diagnostic.contains(key), "{diagnostic}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "jobs = 1\n");
    }
}

#[test]
fn supports_user_output_defaults_and_single_key_queries() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let xdg = root.join("config");
    let user_config = xdg.join("dotm/config.toml");
    for (key, input, value) in [
        ("color", "never", serde_json::json!("never")),
        ("icons", "ascii", serde_json::json!("ascii")),
        ("confirm", "true", serde_json::json!(true)),
    ] {
        let set = config(root, &xdg, &["set", key, input]);
        assert!(set.status.success(), "{set:?}");

        let text = config(root, &xdg, &["get", key]);
        assert!(text.status.success(), "{text:?}");
        assert_eq!(text.stdout, format!("{input}\n").as_bytes());

        let output = config(root, &xdg, &["--icons", "never", "get", key, "--json"]);
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["command"], "config_get");
        assert_eq!(report["exit_code"], 0);
        assert_eq!(report["key"], key);
        assert_eq!(report["value"], value);
        assert!(report.get("source").is_some());
    }

    let output = config(root, &xdg, &["--json"]);
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], "config");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["files"]["user"], user_config.to_str().unwrap());
    assert_eq!(report["settings"]["color"]["value"], "never");
    assert_eq!(report["settings"]["icons"]["value"], "ascii");
    assert_eq!(report["settings"]["confirm"]["value"], true);

    let before = fs::read(&user_config).unwrap();
    for (key, value) in [("color", "rainbow"), ("icons", "dots"), ("confirm", "yes")] {
        let rejected = config(root, &xdg, &["set", key, value]);
        assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
        assert_eq!(fs::read(&user_config).unwrap(), before);
    }

    let unset = config(root, &xdg, &["unset", "confirm"]);
    assert!(unset.status.success(), "{unset:?}");
    let text = config(root, &xdg, &["get", "confirm"]);
    assert!(text.status.success(), "{text:?}");
    assert_eq!(text.stdout, b"false\n");

    let unknown = config(root, &xdg, &["get", "unknown"]);
    assert_eq!(unknown.status.code(), Some(2), "{unknown:?}");
    assert!(unknown.stdout.is_empty(), "{unknown:?}");
}

#[test]
fn config_reports_a_non_utf8_config_directory() {
    let area = tempfile::tempdir().unwrap();
    let root = area.path();
    let xdg = root.join(OsStr::from_bytes(b"config-\xff"));
    let output = config(root, &xdg, &["--json"]);
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["command"], "config");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(
        report["files"]["user"],
        xdg.join("dotm/config.toml").to_string_lossy().as_ref()
    );
}
