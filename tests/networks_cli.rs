#[path = "support/workspace.rs"]
mod test_workspace;

use serde_json::Value;
use tempfile::TempDir;

use test_workspace::put;

fn router_workspace() -> TempDir {
    let workspace = TempDir::new().unwrap();
    put(
        workspace.path(),
        "hosts/ros.rb",
        r#"
networks do
  router

  ddns :router, token_secret: "@/secrets/SUPER_SECRET_DDNS.age",
    ipv4: {domains: "router.example.net"},
    ipv6: {domains: "router.example.net", interface: :wan}

  endpoint :onu, "192.168.1.1", via: :wan

  lan :lan, interface: "enp2s0" do
    address "192.168.10.1/24", name: :main, primary: true
    address "10.20.30.1/24", name: :vpro
    dhcp 50..220, lease: "24h"
    ra :stateless
  end

  wan :wan, interface: "enp1s0" do
    ipv4 :manual
    address "192.168.1.2/24"
    ipv6 :disabled
  end

  pppoe :isp, over: :wan do
    username_secret "SUPER_SECRET_USER.age"
    password_secret "SUPER_SECRET_PASS.age"
    delegate :lan, subnet_id: 0
  end

  easytier :pnet do
    interface "et0"
    address "10.144.144.1/24"
    network_name "home-mesh"
    network_key_secret "SUPER_SECRET_ET.age"
    peer "tcp://peer.example:11010"
    remote_subnet "10.200.0.0/16"
  end

  dns do
    nameservers "127.0.0.1"
    upstream :isp
    domain "home.arpa"
  end

  firewall do
    masquerade :lan, to: :isp
    masquerade :lan, to: :onu
    masquerade :lan, to: :pnet
    forward :lan, to: :isp, ipv6: true
  end

  proxy :dae do
    lan :lan
    wan :auto, :isp
    direct :pnet
    dns :local
    node_secrets "SUPER_SECRET_DAE.age"
  end
end
"#,
    );
    put(
        workspace.path(),
        "hosts/plain.rb",
        "default_user \"alice\", nopasswd: false\n",
    );
    workspace
}

#[test]
fn networks_cli_prints_summary_explain_and_redacted_json() {
    let workspace = router_workspace();

    let text = test_workspace::dotm(workspace.path())
        .args(["networks", "--host", "ros", "--explain"])
        .output()
        .unwrap();
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains("主机 ros"), "{stdout}");
    assert!(stdout.contains("角色: router"), "{stdout}");
    assert!(stdout.contains("lan (lan)  接口=enp2s0"), "{stdout}");
    assert!(stdout.contains("pnet  接口=et0"), "{stdout}");
    assert!(stdout.contains("生成模块与推导:"), "{stdout}");
    assert!(stdout.contains("network/networkmanager"), "{stdout}");
    assert!(stdout.contains("network/dae"), "{stdout}");
    assert!(stdout.contains("network/ddns-go"), "{stdout}");
    assert!(stdout.contains("IPv4  公网查询"), "{stdout}");
    assert!(stdout.contains("IPv6  接口=ppp0  网络=wan"), "{stdout}");
    assert!(!stdout.contains("SUPER_SECRET"), "secret leaked:\n{stdout}");

    let json_out = test_workspace::dotm(workspace.path())
        .args(["networks", "--all", "--json"])
        .output()
        .unwrap();
    assert!(
        json_out.status.success(),
        "{}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let raw_json = String::from_utf8_lossy(&json_out.stdout);
    assert!(
        !raw_json.contains("SUPER_SECRET"),
        "secret leaked in JSON:\n{raw_json}"
    );
    let parsed: Value = serde_json::from_str(&raw_json).unwrap();
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["command"], "networks");
    assert_eq!(parsed["exit_code"], 0);
    let hosts = parsed["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 2);
    let ros = hosts.iter().find(|h| h["host"] == "ros").unwrap();
    assert_eq!(ros["networks"]["router"], true);
    let ddns = &ros["networks"]["ddns"][0];
    assert_eq!(ddns["name"], "router");
    assert_eq!(ddns["site"], "hosts/ros.rb:5");
    assert_eq!(ddns["ipv4"]["source"], "url");
    assert_eq!(ddns["ipv6"]["source"], "interface");
    assert_eq!(ddns["ipv6"]["network"], "wan");
    assert_eq!(ddns["ipv6"]["interface"], "ppp0");
    assert!(!raw_json.contains("token_secret"), "{raw_json}");
    let plain = hosts.iter().find(|h| h["host"] == "plain").unwrap();
    assert!(plain["networks"].is_null());
}

#[test]
fn networks_cli_redacts_invalid_ddns_token_paths() {
    let workspace = test_workspace::new();
    test_workspace::host(
        workspace.path(),
        r#"
networks do
  ddns :home, token_secret: "../../SUPER_SECRET_DDNS.age",
    ipv4: {domains: "home.example.net"}
end
"#,
    );
    for format in ["--explain", "--json"] {
        let output = test_workspace::dotm(workspace.path())
            .args(["networks", "--host", "lab", format])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stdout.contains("SUPER_SECRET"), "{stdout}");
        assert!(!stderr.contains("SUPER_SECRET"), "{stderr}");
        assert!(
            stdout.contains("ddns :home token_secret")
                || stderr.contains("ddns :home token_secret"),
            "{stdout}\n{stderr}"
        );
    }
}

#[test]
fn networks_get_accepts_the_longest_named_address_in_the_snapshot() {
    let workspace = test_workspace::new();
    let network = "n".repeat(64);
    let address = "a".repeat(64);
    let key = format!("{network}.addresses.{address}.address");
    test_workspace::host(
        workspace.path(),
        format!(
            r#"dsl 2
networks do
  lan :{network}, interface: "eth0" do
    address "192.168.50.1/24", name: :{address}
  end
end
"#
        ),
    );
    let list = test_workspace::dotm(workspace.path())
        .args(["networks", "-H", "lab", "--json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&list.stdout).unwrap();
    let expected = &report["hosts"][0]["networks"]["properties"][&key];
    assert_eq!(expected, "192.168.50.1");
    let get = test_workspace::dotm(workspace.path())
        .args([
            "networks", "--color", "never", "get", &key, "-H", "lab", "--json",
        ])
        .output()
        .unwrap();
    assert!(get.status.success(), "{get:?}");
    let result: Value = serde_json::from_slice(&get.stdout).unwrap();
    assert_eq!(result["value"], *expected);
}

#[test]
fn network_list_keeps_host_order_and_logs_when_one_host_fails() {
    let workspace = test_workspace::new();
    put(
        workspace.path(),
        "hosts/bad.rb",
        "warn 'checking bad'\nraise 'invalid network'",
    );
    put(
        workspace.path(),
        "hosts/good.rb",
        "dsl 2\nnetworks { lan :home, interface: 'eth1' }",
    );
    let output = test_workspace::dotm(workspace.path())
        .args(["networks", "-H", "bad,good,bad", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(output.stderr, b"checking bad\n");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let hosts = report["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[0]["host"], "bad");
    assert_eq!(hosts[0].get("networks"), Some(&Value::Null));
    assert!(
        hosts[0]["errors"][0]
            .as_str()
            .unwrap()
            .contains("invalid network")
    );
    assert_eq!(hosts[1]["host"], "good");
    assert_eq!(hosts[1]["networks"]["properties"]["home.interface"], "eth1");
}

#[test]
fn networks_get_reads_scalar_and_array_properties_and_handles_errors() {
    let workspace = router_workspace();

    for (path, expected) in [
        ("lan.interface", "enp2s0\n"),
        ("lan.ipv4.subnet", "192.168.10.0/24\n"),
        ("lan.addresses.vpro.cidr", "10.20.30.1/24\n"),
        ("onu.address", "192.168.1.1\n"),
        ("pnet.subnets", "10.144.144.0/24\n10.200.0.0/16\n"),
    ] {
        let out = test_workspace::dotm(workspace.path())
            .args(["networks", "get", path, "-H", "ros"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{path}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{path}");
    }

    let json_get = test_workspace::dotm(workspace.path())
        .args(["networks", "get", "pnet.subnets", "-H", "ros", "--json"])
        .output()
        .unwrap();
    assert!(json_get.status.success());
    let parsed: Value = serde_json::from_slice(&json_get.stdout).unwrap();
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["command"], "networks_get");
    assert_eq!(
        parsed["value"],
        serde_json::json!(["10.144.144.0/24", "10.200.0.0/16"])
    );

    // missing property -> exit code 1
    let missing = test_workspace::dotm(workspace.path())
        .args(["networks", "get", "missing.interface", "-H", "ros"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));

    // invalid path -> exit code 2
    let invalid = test_workspace::dotm(workspace.path())
        .args(["networks", "get", "..bad", "-H", "ros", "--json"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    let err_json: Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(err_json["command"], "networks_get");
    assert_eq!(err_json["status"], "error");
}
