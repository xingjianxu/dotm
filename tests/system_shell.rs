use dotm::build::evaluate;
use std::fs;
use tempfile::tempdir;

#[test]
fn system_shell_declares_only_selected_official_packages() {
    let root = tempdir().unwrap();
    fs::create_dir(root.path().join("hosts")).unwrap();
    let host = root.path().join("hosts/lab.rb");
    for (options, expected) in [
        (
            "",
            &[
                "bind",
                "btop",
                "inetutils",
                "iperf3",
                "nmap",
                "usbutils",
                "wget",
            ][..],
        ),
        (", package: %w[wget bind wget]", &["bind", "wget"][..]),
        (", package: 'nmap'", &["nmap"][..]),
        (", package: nil", &[][..]),
    ] {
        fs::write(&host, format!("use_module 'system/shell'{options}")).unwrap();
        let result = evaluate(root.path(), "lab").unwrap();
        assert!(result.inputs.reusable);
        let mut packages = Vec::new();
        for item in &result.declarations {
            assert_eq!(item.kind, "packages");
            assert!(item.target_user.is_none());
            packages.extend(item.arguments.iter().map(|name| name.as_str().unwrap()));
        }
        assert_eq!(packages, expected);
    }
    for options in ["package: 'mmap'", "package: []", "extra_config: 'text'"] {
        fs::write(&host, format!("use_module 'system/shell', {options}")).unwrap();
        assert!(evaluate(root.path(), "lab").is_err(), "{options}");
    }
}
