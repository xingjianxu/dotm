use std::process::Output;

use serde_json::Value;

pub fn report(output: &Output) -> Value {
    assert!(output.stdout.ends_with(b"\n"), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).expect("build emits one JSON object");
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["command"], "build");
    assert_eq!(
        value["exit_code"].as_i64(),
        output.status.code().map(i64::from)
    );
    assert!(value["hosts"].is_array(), "{value}");
    value
}

#[allow(dead_code)]
pub fn single_bundle(output: &Output) -> dotm::bundle::BundleInfo {
    assert!(output.status.success(), "{output:?}");
    let report = report(output);
    let hosts = report["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 1, "{report}");
    assert_eq!(hosts[0]["status"], "ok", "{report}");
    assert_eq!(hosts[0]["exit_code"], 0, "{report}");
    serde_json::from_value(hosts[0].clone()).expect("configured host has bundle information")
}
