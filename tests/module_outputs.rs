#[path = "support/workspace.rs"]
mod test_workspace;

use base64::Engine;
use dotm::build::{self, BuildErrorKind};
use serde_json::Value;
use tempfile::TempDir;

use test_workspace::put;

fn fixture(host: &str, files: &[(&str, &str)]) -> TempDir {
    let workspace = TempDir::new().unwrap();
    put(workspace.path(), "hosts/lab.rb", host);
    for (path, source) in files {
        put(workspace.path(), path, source);
    }
    workspace
}

fn evaluate(workspace: &TempDir) -> Value {
    let evaluation = build::evaluate(workspace.path(), "lab").unwrap();
    assert!(evaluation.inputs.reusable);
    serde_json::to_value(evaluation).unwrap()
}

fn rejects(host: &str, files: &[(&str, &str)], expected: &[&str]) {
    let workspace = fixture(host, files);
    let error = build::evaluate(workspace.path(), "lab").unwrap_err();
    assert_eq!(error.kind, BuildErrorKind::Ruby);
    for part in expected {
        assert!(
            error.to_string().contains(part),
            "{error}\nmissing {part:?}"
        );
    }
}

fn file_content(evaluation: &Value, path: &str) -> String {
    let encoded = evaluation["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "file" && item["arguments"][0] == path)
        .unwrap_or_else(|| panic!("missing file declaration for {path}"))["content"]["bytes"]
        .as_str()
        .unwrap();
    String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn resolves_module_output_regardless_of_call_order() {
    let workspace = fixture(
        r#"use_module "@/consumer", path: module_output("@/producer", :dns_file)
use_module "@/producer", name: "unicom"
"#,
        &[
            (
                "modules/producer.rb",
                r##"scope :system
param :name, default: "default"
output :dns_file, "/run/#{params[:name]}.conf"
"##,
            ),
            (
                "modules/consumer.rb",
                r##"scope :system
param :path, required: true
file "/etc/consumer.conf", content: "path=#{params[:path]}\n", owner: "root", group: "root", mode: 0o644
"##,
            ),
        ],
    );
    let value = evaluate(&workspace);
    assert_eq!(
        file_content(&value, "/etc/consumer.conf"),
        "path=/run/unicom.conf\n"
    );
}

#[test]
fn resolves_nested_outputs_and_feature_forwarding() {
    let workspace = fixture(
        r#"use_feature "wrap", consumer: { items: [module_output("@/producer", :dns_file)], nested: { target: module_output("@/producer", :dns_file) } }
use_module "@/producer", name: "line1"
"#,
        &[
            (
                "features/wrap.rb",
                r#"scope :system
param :consumer, default: {}
use_module "@/consumer", **params[:consumer]
"#,
            ),
            (
                "modules/producer.rb",
                r##"scope :system
param :name, required: true
output :dns_file, "/run/#{params[:name]}.conf"
"##,
            ),
            (
                "modules/consumer.rb",
                r##"scope :system
param :items, required: true
param :nested, required: true
file "/etc/consumer.conf", content: "#{params[:items].join(',')}|#{params[:nested][:target]}\n", owner: "root", group: "root", mode: 0o644
"##,
            ),
        ],
    );
    let value = evaluate(&workspace);
    assert_eq!(
        file_content(&value, "/etc/consumer.conf"),
        "/run/line1.conf|/run/line1.conf\n"
    );
}

#[test]
fn schedules_parent_passing_module_output_to_child() {
    let workspace = fixture(
        r#"use_module "@/parent"
use_module "@/producer", name: "gw"
"#,
        &[
            (
                "modules/producer.rb",
                r##"scope :system
param :name, required: true
output :dns_file, "/run/#{params[:name]}.conf"
"##,
            ),
            (
                "modules/parent.rb",
                r#"scope :system
use_module "@/child", path: module_output("@/producer", :dns_file)
"#,
            ),
            (
                "modules/child.rb",
                r##"scope :system
param :path, required: true
file "/etc/child.conf", content: "#{params[:path]}\n", owner: "root", group: "root", mode: 0o644
"##,
            ),
        ],
    );
    let value = evaluate(&workspace);
    assert_eq!(file_content(&value, "/etc/child.conf"), "/run/gw.conf\n");
}

#[test]
fn merges_resolved_outputs_with_literals_and_set_or_by_key() {
    let workspace = fixture(
        r#"use_module "@/producer", name: "isp"
use_feature "a"
use_feature "b"
"#,
        &[
            (
                "modules/producer.rb",
                r##"scope :system
param :name, required: true
output :dns_file, "/run/#{params[:name]}.conf"
output :tag, "isp"
"##,
            ),
            (
                "features/a.rb",
                r#"scope :system
use_module "@/consumer",
  path: "/run/isp.conf",
  tags: [module_output("@/producer", :tag), "base"],
  map: { primary: module_output("@/producer", :dns_file) }
"#,
            ),
            (
                "features/b.rb",
                r#"scope :system
use_module "@/consumer",
  path: module_output("@/producer", :dns_file),
  tags: ["base", "isp"],
  map: { backup: "/run/backup.conf" }
"#,
            ),
            (
                "modules/consumer.rb",
                r##"scope :system
param :path, required: true
param :tags, merge: :set, default: ["base"]
param :map, merge: :by_key, default: {}
file "/etc/merged.conf", content: "#{params[:path]}|#{params[:tags].join(',')}|#{params[:map][:primary]}|#{params[:map][:backup]}\n", owner: "root", group: "root", mode: 0o644
"##,
            ),
        ],
    );
    let value = evaluate(&workspace);
    assert_eq!(
        file_content(&value, "/etc/merged.conf"),
        "/run/isp.conf|base,isp|/run/isp.conf|/run/backup.conf\n"
    );
}

#[test]
fn isolates_user_and_system_module_output_scopes() {
    let workspace = fixture(
        r#"default_user "alice"
use_module "@/sys_producer"
for_user "alice" do
  use_module "@/user_producer", value: "from-alice"
  use_module "@/consumer",
    sys: module_output("@/sys_producer", :val),
    usr: module_output("@/user_producer", :val)
end
for_user "bob" do
  use_module "@/user_producer", value: "from-bob"
end
for_system do
  use_module "@/sys_consumer", bob: module_output("@/user_producer", :val, user: "bob")
end
"#,
        &[
            (
                "modules/sys_producer.rb",
                r#"scope :system
output :val, "sys"
"#,
            ),
            (
                "modules/user_producer.rb",
                r#"scope :user
param :value, required: true
output :val, params[:value]
"#,
            ),
            (
                "modules/consumer.rb",
                r##"scope :user
param :sys, required: true
param :usr, required: true
file "~/.consumer", content: "#{params[:sys]}:#{params[:usr]}\n", mode: 0o644
"##,
            ),
            (
                "modules/sys_consumer.rb",
                r##"scope :system
param :bob, required: true
file "/etc/bob.conf", content: "#{params[:bob]}\n", owner: "root", group: "root", mode: 0o644
"##,
            ),
        ],
    );
    let value = evaluate(&workspace);
    assert_eq!(file_content(&value, "~/.consumer"), "sys:from-alice\n");
    assert_eq!(file_content(&value, "/etc/bob.conf"), "from-bob\n");
}

#[test]
fn exports_builtin_network_module_outputs() {
    let workspace = fixture(
        r#"
use_module "network/networkmanager",
  connections: {
    lan: {type: :ethernet, interface: "enp2s0", ipv4: {method: :manual, addresses: ["192.168.10.1/24"]}},
    wan: {type: :ethernet, interface: "enp1s0", ipv4: {method: :disabled}}
  }
use_module "network/pppoe",
  name: "isp",
  interface: "enp1s0",
  ifname: "ppp9",
  mtu: 1480,
  username: "alice",
  password_secret: "@/secrets/pppoe.age"
use_module "network/dnsmasq",
  role: :router,
  domain: "home.arpa",
  pools: {
    lan: {
      interface: "enp2s0",
      ipv4: {subnet: "192.168.10.0/24", start: "192.168.10.50", end: "192.168.10.100"}
    }
  }
use_module "network/easytier",
  network_name: "pnet",
  network_key_secret: "@/secrets/et.age",
  interface: "et0",
  ipv4: "10.144.144.1/24",
  peers: "tcp://peer.test:11010"

use_module "@/sink",
  nm_ifaces: module_output("network/networkmanager", :interfaces),
  ppp_iface: module_output("network/pppoe", :interface),
  ppp_ifname: module_output("network/pppoe", :ifname),
  ppp_mtu: module_output("network/pppoe", :mtu),
  dns_ifaces: module_output("network/dnsmasq", :interfaces),
  dns_domain: module_output("network/dnsmasq", :domain),
  et_iface: module_output("network/easytier", :interface),
  et_ipv4: module_output("network/easytier", :ipv4),
  et_subnet: module_output("network/easytier", :subnet)
"#,
        &[(
            "modules/sink.rb",
            r##"scope :system
%i[nm_ifaces ppp_iface ppp_ifname ppp_mtu dns_ifaces dns_domain et_iface et_ipv4 et_subnet].each { |k| param k, required: true }
file "/etc/outputs.txt",
  owner: "root", group: "root", mode: 0o644,
  content: [
    params[:nm_ifaces].join(","),
    params[:ppp_iface],
    params[:ppp_ifname],
    params[:ppp_mtu],
    params[:dns_ifaces].join(","),
    params[:dns_domain],
    params[:et_iface],
    params[:et_ipv4],
    params[:et_subnet]
  ].join("|") + "\n"
"##,
        )],
    );
    let value = evaluate(&workspace);
    assert_eq!(
        file_content(&value, "/etc/outputs.txt"),
        "enp1s0,enp2s0|enp1s0|ppp9|1480|enp2s0|home.arpa|et0|10.144.144.1|10.144.144.0/24\n"
    );
}

#[test]
fn rejects_invalid_outputs_and_references() {
    rejects(
        r#"output :foo, "bar""#,
        &[],
        &["only available inside modules"],
    );
    rejects(
        r#"use_module "@/dup""#,
        &[(
            "modules/dup.rb",
            "scope :system\noutput :a, 1\noutput :a, 2\n",
        )],
        &["duplicate output :a"],
    );
    rejects(
        r#"use_module "@/sec""#,
        &[(
            "modules/sec.rb",
            "scope :system\noutput :s, secret(\"@/a.age\")\n",
        )],
        &["opaque secret content"],
    );
    rejects(
        r#"use_module "@/consumer", path: module_output("@/producer", :dns_file)"#,
        &[
            (
                "modules/producer.rb",
                "scope :system\noutput :dns_file, \"x\"\n",
            ),
            (
                "modules/consumer.rb",
                "scope :system\nparam :path, required: true\n",
            ),
        ],
        &["is not enabled on this host"],
    );
    rejects(
        r#"use_module "@/producer"
use_module "@/consumer", path: module_output("@/producer", :missing)
"#,
        &[
            ("modules/producer.rb", "scope :system\n"),
            (
                "modules/consumer.rb",
                "scope :system\nparam :path, required: true\n",
            ),
        ],
        &["did not output :missing"],
    );
    rejects(
        r#"use_module "@/self", value: module_output("@/self", :value)"#,
        &[(
            "modules/self.rb",
            "scope :system\nparam :value, required: true\noutput :value, params[:value]\n",
        )],
        &["module output cycle"],
    );
    rejects(
        r#"use_module "@/a", val: module_output("@/b", :val)
use_module "@/b", val: module_output("@/a", :val)
"#,
        &[
            (
                "modules/a.rb",
                "scope :system\nparam :val, required: true\noutput :val, params[:val]\n",
            ),
            (
                "modules/b.rb",
                "scope :system\nparam :val, required: true\noutput :val, params[:val]\n",
            ),
        ],
        &[
            "module dependency cycle",
            "hosts/lab.rb:1",
            "hosts/lab.rb:2",
            "module_output(\"a\", :val)",
            "module_output(\"b\", :val)",
        ],
    );
    rejects(
        r##"use_module "@/producer"
file "/etc/x", content: "#{module_output("@/producer", :val)}", owner: "root", group: "root", mode: 0o644
"##,
        &[(
            "modules/producer.rb",
            "scope :system\noutput :val, \"ok\"\n",
        )],
        &["can only be passed as a module parameter"],
    );
}

#[test]
fn links_pppoe_dns_resolv_file_output_into_dnsmasq() {
    let default_ws = fixture(
        r#"use_module "network/dnsmasq",
  role: :router,
  resolv_file: module_output("network/pppoe", :dns_resolv_file),
  pools: {
    lan: {
      interface: "eno3",
      ipv4: { subnet: "10.0.0.0/24", start: "10.0.0.50", end: "10.0.0.200", gateway: "10.0.0.1" }
    }
  }

use_module "network/pppoe",
  interface: "eno4",
  username: "isp-user",
  password_secret: "@/hosts/lab/pppoe.password.age",
  use_peer_dns: :file
"#,
        &[],
    );
    let default_eval = evaluate(&default_ws);
    assert!(
        file_content(&default_eval, "/etc/dnsmasq.conf")
            .contains("resolv-file=/run/dotm-pppoe-dns.conf\n")
    );

    let custom_ws = fixture(
        r#"use_module "network/pppoe",
  name: "unicom_pppoe",
  interface: "eno4",
  username: "isp-user",
  password_secret: "@/hosts/lab/pppoe.password.age",
  use_peer_dns: :file

use_module "network/dnsmasq",
  role: :router,
  resolv_file: module_output("network/pppoe", :dns_resolv_file),
  pools: {
    lan: {
      interface: "eno3",
      ipv4: { subnet: "10.0.0.0/24", start: "10.0.0.50", end: "10.0.0.200", gateway: "10.0.0.1" }
    }
  }
"#,
        &[],
    );
    let custom_eval = evaluate(&custom_ws);
    assert!(
        file_content(&custom_eval, "/etc/dnsmasq.conf")
            .contains("resolv-file=/run/dotm-unicom_pppoe-dns.conf\n")
    );

    rejects(
        r#"use_module "network/pppoe",
  interface: "eno4",
  username: "isp-user",
  password_secret: "@/hosts/lab/pppoe.password.age",
  use_peer_dns: :none

use_module "network/dnsmasq",
  role: :router,
  resolv_file: module_output("network/pppoe", :dns_resolv_file),
  pools: {
    lan: {
      interface: "eno3",
      ipv4: { subnet: "10.0.0.0/24", start: "10.0.0.50", end: "10.0.0.200", gateway: "10.0.0.1" }
    }
  }
"#,
        &[],
        &["did not output :dns_resolv_file"],
    );
}

#[test]
fn builtin_info_reports_pppoe_module_outputs() {
    let root = tempfile::tempdir().unwrap();
    let output = test_workspace::dotm(root.path())
        .args(["builtin", "info", "network/pppoe", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        json["unit"]["outputs"],
        serde_json::json!(["dns_resolv_file", "ifname", "interface", "mtu"])
    );

    let text = test_workspace::dotm(root.path())
        .args(["builtin", "info", "network/pppoe"])
        .output()
        .unwrap();
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    assert!(String::from_utf8_lossy(&text.stdout).contains("dns_resolv_file"));
}

#[test]
fn mixed_cycles_report_caller_and_output_sites_per_user() {
    rejects(
        r#"for_user "alice" do
  use_module "@/parent", value: module_output("@/child", :listener)
end"#,
        &[
            ("modules/parent.rb", "param :value\nuse_module '@/child'"),
            ("modules/child.rb", "output :listener, 2222"),
        ],
        &[
            "module dependency cycle",
            "hosts/lab.rb:2",
            "modules/parent.rb:2",
            ":listener",
            "target user \"alice\"",
        ],
    );
}

#[test]
fn scheduler_rechecks_priority_after_all_static_and_output_dependencies_arrive() {
    let root = fixture(
        r#"use_module "@/a"
use_module "@/m"
use_module "@/y"
use_module "@/z", items: [module_output("@/m", :n), module_output("@/m", :n)]"#,
        &[
            ("modules/a.rb", "packages 'a'"),
            ("modules/m.rb", "output :n, 42\npackages 'm'"),
            (
                "modules/y.rb",
                "packages 'y'\nuse_module '@/z', other: module_output('@/m', :n)",
            ),
            (
                "modules/z.rb",
                "param :items\nparam :other\nraise unless params[:items] == [42, 42] && params[:other] == 42\npackages 'z'",
            ),
        ],
    );
    let result = evaluate(&root);
    let order: Vec<_> = result["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["kind"] == "packages")
        .map(|d| d["arguments"][0].as_str().unwrap())
        .collect();
    assert_eq!(order, ["y", "m", "z", "a"]);
}
