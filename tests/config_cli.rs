use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn config(home: &Path, xdg: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dotm"))
        .args(["config"])
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg)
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
