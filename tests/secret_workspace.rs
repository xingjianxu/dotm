#[path = "support/build_report.rs"]
mod build_report;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use dotm::build::SecretFormat;
use dotm::bundle::{BlobData, BlobFragment, VerifiedBundle};
use serde_json::Value;
use tempfile::TempDir;

#[allow(dead_code)]
#[path = "support/age_fixture.rs"]
mod age_fixture;
use age_fixture::{native_identity, set_secret, workspace_identity};

const SECRET: &[u8] = b"synthetic-private-content\0\xff\n";
const HOST_ENTRY: &str = "hosts/lab.rb";
const META: &str = "secrets/metadata.json";
const KEY: &str = "keys/dotm.pub";
const SEALED: &str = "secrets/token.age";
const IDENTITY: &str = "../active.id";

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let workspace = Self(TempDir::new().unwrap());
        workspace.put(HOST_ENTRY, "# lab test fixture\n");
        workspace
    }

    fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.path().join("repo").join(name)
    }

    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dotm"));
        cmd.current_dir(self.path(""))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_DATA_HOME", self.0.path().join("data"))
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    fn key(&self) {
        workspace_identity(&self.path(""), &self.path("host.id"));
    }

    fn import_key(&self) {
        self.ok(&["secret", "key", "import", "host.id", "--identity", IDENTITY]);
    }

    fn set(&self) -> Output {
        set_secret(&mut self.command(&[]), SEALED, SECRET)
    }

    fn snapshot(&self) -> [Vec<u8>; 2] {
        [KEY, SEALED].map(|path| fs::read(self.path(path)).unwrap())
    }

    fn build(&self) -> Output {
        self.run(&["build", "--host", "lab"])
    }

    fn bundle_for(&self, host: &str) -> VerifiedBundle {
        let output = self.ok(&["build", "--json", "--host", host]);
        let info: dotm::bundle::BundleInfo = build_report::single_bundle(&output);
        let bytes = fs::read(info.path).unwrap();
        dotm::bundle::read_verified(&bytes, &info.sha256).unwrap()
    }

    fn verified_bundle(&self) -> VerifiedBundle {
        self.bundle_for("lab")
    }

    fn seal(&self, path: &str, bytes: &[u8]) -> Vec<u8> {
        age_fixture::seal_path(&self.path(""), path, bytes)
    }
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(
        !output
            .stderr
            .windows(SECRET.len())
            .any(|bytes| bytes == SECRET)
    );
}

fn failure(output: Output, exit: i32, diagnostics: &[&str]) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(exit), "{stderr}");
    for part in diagnostics {
        assert!(stderr.contains(part), "missing {part:?}: {stderr}");
    }
    for stream in [&output.stdout, &output.stderr] {
        assert!(!stream.windows(SECRET.len()).any(|bytes| bytes == SECRET));
    }
}

fn file_data<'a>(bundle: &'a VerifiedBundle, target: &str) -> &'a BlobData {
    &bundle
        .manifest
        .declarations
        .iter()
        .find(|entry| entry.kind == "file" && entry.arguments[0] == target)
        .unwrap_or_else(|| panic!("missing file {target}"))
        .content
        .as_ref()
        .unwrap()
        .data
}

fn assert_bundled_secrets(
    bundle: &VerifiedBundle,
    target: &str,
    expected_format: SecretFormat,
    expected: &[(&str, &[u8])],
) {
    let BlobData::Sensitive { secret_parts } = file_data(bundle, target) else {
        panic!("expected sensitive file {target}");
    };
    let actual: Vec<_> = secret_parts
        .iter()
        .filter_map(|part| match part {
            BlobFragment::Secret { blob, item, format } => {
                assert_eq!(*format, expected_format);
                Some((item.name.as_str(), blob))
            }
            BlobFragment::Literal { .. } => None,
        })
        .collect();
    assert_eq!(
        actual.iter().map(|(path, _)| *path).collect::<Vec<_>>(),
        expected.iter().map(|(path, _)| *path).collect::<Vec<_>>()
    );
    for ((path, blob), (_, ciphertext)) in actual.into_iter().zip(expected) {
        assert!(
            bundle.blobs[blob] == *ciphertext,
            "incorrect ciphertext for {path}"
        );
    }
}

#[test]
fn livecd_k1_contract_shares_only_referenced_ciphertext() {
    let site = Workspace::new();
    let public = age::pq::Identity::generate().to_public();
    site.put("keys/dotm.pub", format!("{public}\n"));
    site.put("fixture-input", SECRET);
    for name in ["secrets/wifi-password.age", "secrets/unused.age"] {
        site.ok(&["secret", "encrypt", name, "--from-file", "fixture-input"]);
    }
    let selected = fs::read(site.path("secrets/wifi-password.age")).unwrap();
    let unused = fs::read(site.path("secrets/unused.age")).unwrap();
    assert_ne!(selected, unused);
    for (host, declaration) in [
        (
            "lab",
            "file '/tmp/site', content: secret('@/secrets/wifi-password.age')\n",
        ),
        (
            "desk",
            "for_user('alice') { file '~/site', content: secret('@/secrets/wifi-password.age') }\n",
        ),
    ] {
        site.put(&format!("hosts/{host}.rb"), declaration);
        let bundle = site.bundle_for(host);
        assert_eq!(bundle.blobs.len(), 1);
        assert!(bundle.blobs.values().any(|blob| blob == &selected));
        assert!(bundle.blobs.values().all(|blob| blob != &unused));
        assert!(
            bundle
                .blobs
                .values()
                .all(|blob| !blob.windows(SECRET.len()).any(|window| window == SECRET))
        );
    }
}

#[test]
fn builds_without_catalog_and_invalidates_the_cache_for_ciphertext_and_key_changes() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        "file '/tmp/site', content: secret('../secrets/token.age')\n",
    );
    success(site.set());
    assert!(!site.path(META).exists());
    let first = site.verified_bundle();
    assert_eq!(first.sha256(), site.verified_bundle().sha256());

    site.put(META, "obsolete, invalid JSON");
    assert_eq!(first.sha256(), site.verified_bundle().sha256());
    assert_eq!(
        site.ok(&["__complete", "secrets"]).stdout,
        b"secrets/token.age\n"
    );

    let [public, before] = site.snapshot();
    let other = native_identity(&site.path("other.id"));
    site.put(KEY, format!("{other}\n"));
    let with_new_key = site.verified_bundle();
    assert_ne!(first.sha256(), with_new_key.sha256());
    assert_eq!(
        with_new_key.manifest.age_recipient.as_deref(),
        Some(other.as_str())
    );
    site.put(KEY, &public);

    let replacement = age_fixture::seal_path(&site.path(""), SEALED, b"replacement");
    let replaced = site.verified_bundle();
    assert_ne!(first.sha256(), replaced.sha256());
    assert!(replaced.blobs.values().any(|blob| blob == &replacement));

    site.put(SEALED, b"not an age file");
    failure(site.build(), 4, &["token.age", "age 密文无效"]);
    site.put(SEALED, before);
    assert_eq!(first.sha256(), site.verified_bundle().sha256());
    success(site.set());
    assert_eq!(
        fs::read(site.path(META)).unwrap(),
        b"obsolete, invalid JSON"
    );
}

#[test]
fn recovers_an_older_journal_without_republishing_its_catalog() {
    use sha2::{Digest, Sha256};

    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        "file '/tmp/site', content: secret('../secrets/token.age')",
    );
    let updated = age_fixture::seal_path(&site.path(""), SEALED, b"updated");
    let previous = age_fixture::seal_path(&site.path(""), SEALED, b"previous");
    site.put(META, "old catalog on disk");
    let journal = site.path(".dotm-secrets-transaction");
    fs::create_dir(&journal).unwrap();
    let entries = [
        (SEALED, updated.as_slice()),
        (META, b"staged legacy catalog"),
    ]
    .map(|(path, bytes)| {
        let digest = format!("{:x}", Sha256::digest(bytes));
        fs::write(journal.join(&digest), bytes).unwrap();
        (path, digest)
    });
    fs::write(
        journal.join("operations.json"),
        serde_json::to_vec(&std::collections::BTreeMap::from(entries)).unwrap(),
    )
    .unwrap();
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), previous);

    let bundle = site.verified_bundle();
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), updated);
    assert!(bundle.blobs.values().any(|blob| blob == &updated));
    assert_eq!(fs::read(site.path(META)).unwrap(), b"old catalog on disk");
    assert!(!journal.exists());
}

#[test]
fn resolves_secret_paths_at_the_call_site_and_distinguishes_same_named_files() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        r#"
include_file "hosts/lab/split/settings.rb"
file "/tmp/host-item", content: secret("same.age")
file "/tmp/host-alias", content: secret("@/hosts/./same.age")
file "/tmp/erb-item", content: template("secret.erb")
use_module "@/local"
"#,
    );
    site.put(
        "hosts/lab/split/settings.rb",
        r#"file "/tmp/split-item", content: secret("same.age")"#,
    );
    site.put("hosts/lab/secret.erb", r#"<%= secret("same.age") %>"#);
    site.put(
        "modules/local.rb",
        r#"file "/tmp/module-item", content: secret("nested/same.age")"#,
    );
    let ciphertexts = [
        "hosts/same.age",
        "hosts/lab/split/same.age",
        "hosts/lab/same.age",
        "modules/nested/same.age",
        "unused/same.age",
    ]
    .map(|path| {
        (
            path,
            age_fixture::seal_path(&site.path(""), path, path.as_bytes()),
        )
    });
    let bundle = site.verified_bundle();
    assert_eq!(bundle.blobs.len(), 4);
    assert!(!bundle.blobs.values().any(|blob| blob == &ciphertexts[4].1));
    let manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let files = manifest["declarations"].as_array().unwrap();
    let expected = [
        ("/tmp/host-item", &ciphertexts[0]),
        ("/tmp/host-alias", &ciphertexts[0]),
        ("/tmp/split-item", &ciphertexts[1]),
        ("/tmp/erb-item", &ciphertexts[2]),
        ("/tmp/module-item", &ciphertexts[3]),
    ];
    for (target, (path, ciphertext)) in expected {
        let file = files
            .iter()
            .find(|file| file["arguments"][0] == target)
            .unwrap();
        let part = &file["content"]["secret_parts"][0];
        assert_eq!(&part["item"]["name"], path);
        assert_eq!(&bundle.blobs[part["blob"].as_str().unwrap()], ciphertext);
    }
}

#[test]
fn pppoe_resolves_credentials_beside_a_directory_host_and_merges_path_aliases() {
    let site = Workspace::new();
    site.key();
    let host = "hosts/ros/host.rb";
    let login_path = "hosts/ros/pppoe.username.age";
    let password_path = "hosts/ros/pppoe.password.age";
    let login = site.seal(login_path, b"synthetic-user");
    let password = site.seal(password_path, SECRET);
    let decoy = site.seal("pppoe.password.age", b"wrong directory");
    let direct = r#"use_module "network/pppoe", interface: "enp1s0",
  username_secret: "./pppoe.username.age", password_secret: "./pppoe.password.age"
"#;
    let verify = |bundle: &VerifiedBundle, expected_password: &[u8]| {
        assert_bundled_secrets(
            bundle,
            "/etc/ppp/peers/pppoe",
            SecretFormat::PppWord,
            &[(login_path, &login), (password_path, expected_password)],
        );
        assert!(bundle.blobs.values().all(|blob| blob != &decoy));
    };

    site.put(host, direct);
    verify(&site.bundle_for("ros"), &password);

    site.put(
        host,
        format!(
            r#"{direct}use_module "network/pppoe", username_secret: "@/{login_path}",
  password_secret: "../ros/./pppoe.password.age"
"#
        ),
    );
    let first = site.bundle_for("ros");
    verify(&first, &password);
    assert_eq!(first.sha256(), site.bundle_for("ros").sha256());

    let replacement = site.seal(password_path, b"synthetic replacement");
    let rebuilt = site.bundle_for("ros");
    assert_ne!(rebuilt.sha256(), first.sha256());
    verify(&rebuilt, &replacement);
}

#[test]
fn preserves_nested_secret_paths_from_split_files_and_defaults_through_erb() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        r#"include_file "hosts/lab/wiring/credentials.rb""#,
    );
    site.put(
        "hosts/lab/wiring/credentials.rb",
        r#"use_feature "credentials", inputs: { accounts: [{ token: "./same.age" }] }"#,
    );
    site.put(
        "features/credentials/feature.rb",
        r#"param :inputs, required: true
param :fallback, default: "./same.age"
use_module "@/forward", inputs: params[:inputs], fallback: params[:fallback]
"#,
    );
    site.put(
        "modules/forward.rb",
        r#"param :inputs, required: true
param :fallback, required: true
use_module "@/render", **params, derived: params[:fallback].sub("same", "derived")
"#,
    );
    site.put(
        "modules/render/module.rb",
        r#"param :inputs, required: true
param :fallback, required: true
param :module_default, default: { token: "./same.age" }
param :derived, required: true
include_file "modules/render/pieces/files.rb"
"#,
    );
    site.put(
        "modules/render/pieces/files.rb",
        r#"file "/tmp/credentials", content: template("credentials.erb", inputs: params[:inputs],
  fallback: params[:fallback], module_default: params[:module_default],
  local_path: "./local.age", derived: params[:derived])"#,
    );
    site.put(
        "modules/render/pieces/credentials.erb",
        r#"<%= secret(inputs[:accounts].first[:token]) %>
<%= secret(fallback) %>
<%= secret(module_default[:token]) %>
<%= secret(local_path) %>
<%= secret("./same.age") %>
<%= secret(derived) %>
"#,
    );
    let paths = [
        "hosts/lab/wiring/same.age",
        "features/credentials/same.age",
        "modules/render/same.age",
        "modules/render/pieces/local.age",
        "modules/render/pieces/same.age",
        "modules/derived.age",
    ];
    site.seal("modules/render/pieces/derived.age", b"template decoy");
    let ciphertext = paths.map(|path| site.seal(path, path.as_bytes()));
    let expected: Vec<_> = paths
        .into_iter()
        .zip(ciphertext.iter().map(Vec::as_slice))
        .collect();
    let bundle = site.verified_bundle();
    assert_bundled_secrets(&bundle, "/tmp/credentials", SecretFormat::Raw, &expected);
}

#[test]
fn secret_paths_from_module_outputs_keep_the_source_of_each_exported_value() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        r#"use_module "@/consumer", paths: module_output("@/producer", :paths)
use_module "@/producer", path: "./same.age"
"#,
    );
    site.put(
        "modules/producer/module.rb",
        r#"param :path, required: true
output :paths, ["./same.age", params[:path]]
"#,
    );
    site.put(
        "modules/consumer/module.rb",
        r#"param :paths, required: true
file "/tmp/exported-paths", content: concat(secret(params[:paths][0]), secret(params[:paths][1]))
"#,
    );
    let producer = site.seal("modules/producer/same.age", b"producer");
    let host = site.seal("hosts/same.age", b"host");
    site.seal("modules/consumer/same.age", b"consumer decoy");
    assert_bundled_secrets(
        &site.verified_bundle(),
        "/tmp/exported-paths",
        SecretFormat::Raw,
        &[
            ("modules/producer/same.age", &producer),
            ("hosts/same.age", &host),
        ],
    );
}

#[test]
fn reports_ambiguous_relative_secret_sources_without_changing_plain_string_merging() {
    let site = Workspace::new();
    site.key();
    site.put(HOST_ENTRY, "use_feature 'east'\nuse_feature 'west'\n");
    for side in ["east", "west"] {
        site.put(
            &format!("features/{side}/feature.rb"),
            r#"use_module "@/consumer", paths: { primary: "./same.age" }"#,
        );
        site.seal(&format!("features/{side}/same.age"), side.as_bytes());
    }
    site.seal("modules/same.age", b"module decoy");
    let consumer = "modules/consumer.rb";
    let parameter = "param :paths, merge: :by_key, required: true\n";
    site.put(
        consumer,
        format!(
            r#"{parameter}value = params[:paths][:primary]
raise "expected ordinary String" unless value.instance_of?(String)
file "/tmp/plain", content: value
"#
        ),
    );
    let bundle = site.verified_bundle();
    let BlobData::Plain { blob } = file_data(&bundle, "/tmp/plain") else {
        panic!("expected plain file");
    };
    assert_eq!(bundle.blobs[blob], b"./same.age");

    site.put(
        consumer,
        format!(r#"{parameter}file "/tmp/ambiguous", content: secret(params[:paths][:primary])"#),
    );
    failure(
        site.build(),
        2,
        &["same.age", "features/east", "features/west"],
    );
}

#[test]
fn validate_list_keeps_all_origins_of_equal_secret_paths() {
    let site = Workspace::new();
    site.key();
    for side in ["east", "west"] {
        site.seal(&format!("modules/{side}/same.age"), side.as_bytes());
    }
    site.seal("modules/same.age", b"consumer decoy");
    let mut regressions = Vec::new();
    for (value, path) in [
        (r#""./same.age""#, "item"),
        (r#"{token: "./same.age"}"#, "item[:token]"),
        (r#"["./same.age"]"#, "item.first"),
    ] {
        for side in ["east", "west"] {
            site.put(
                &format!("modules/{side}/module.rb"),
                format!("output :path, {value}\n"),
            );
        }
        site.put(
            "modules/consumer.rb",
            format!(
                r#"param :paths, required: true
paths = validate.list(params[:paths], "paths") do |item, label|
  validate.secret_name({path}, label)
  item
end
file "/tmp/validated", content: concat(*paths.map {{ |item| secret({path}) }})
"#
            ),
        );

        let results = [["east", "west"], ["west", "east"]].map(|[first, second]| {
            site.put(
                HOST_ENTRY,
                format!(
                    r#"use_module "@/consumer", paths: [module_output("@/{first}", :path), module_output("@/{second}", :path)]
use_module "@/east"
use_module "@/west"
"#
                ),
            );
            let output = site.build();
            let diagnostic = if output.status.success() {
                let bundle = site.verified_bundle();
                let BlobData::Sensitive { secret_parts } = file_data(&bundle, "/tmp/validated")
                else {
                    panic!("expected a sensitive file");
                };
                let paths: Vec<_> = secret_parts
                    .iter()
                    .filter_map(|part| match part {
                        BlobFragment::Secret { item, .. } => Some(item.name.as_str()),
                        BlobFragment::Literal { .. } => None,
                    })
                    .collect();
                format!("unexpectedly bundled {paths:?}")
            } else {
                String::from_utf8(output.stderr).unwrap()
            };
            (output.status.code(), diagnostic)
        });
        if results[0] != results[1]
            || results[0].0 != Some(2)
            || ![
                "ambiguous secret",
                "modules/east/same.age",
                "modules/west/same.age",
            ]
            .iter()
            .all(|part| results[0].1.contains(part))
        {
            regressions.push((value, results));
        }
    }
    assert!(
        regressions.is_empty(),
        "expected the same ambiguity in east/west and west/east order: {regressions:#?}"
    );
}

#[test]
fn a_new_hash_string_key_takes_its_origin_from_the_forwarding_feature() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        r#"use_feature "forward", path: String.new("./same.age")"#,
    );
    site.put(
        "features/forward/feature.rb",
        r#"param :path, required: true
use_feature "consume", paths: { params[:path] => true }
"#,
    );
    site.put(
        "features/consume/feature.rb",
        r#"param :paths, required: true
file "/tmp/from-key", content: secret(params[:paths].keys.first)
"#,
    );
    site.seal("hosts/same.age", b"original path decoy");
    let expected = site.seal("features/forward/same.age", SECRET);
    site.seal("features/consume/same.age", b"consuming feature decoy");
    assert_bundled_secrets(
        &site.verified_bundle(),
        "/tmp/from-key",
        SecretFormat::Raw,
        &[("features/forward/same.age", &expected)],
    );
}

#[test]
fn forwarding_a_hash_preserves_the_origin_of_its_existing_string_key() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        r#"use_feature "forward", paths: { String.new("./same.age") => true }"#,
    );
    site.put(
        "features/forward/feature.rb",
        r#"param :paths, required: true
use_feature "consume", paths: params[:paths]
"#,
    );
    site.put(
        "features/consume/feature.rb",
        r#"param :paths, required: true
file "/tmp/from-key", content: secret(params[:paths].keys.first)
"#,
    );
    let expected = site.seal("hosts/same.age", SECRET);
    site.seal("features/forward/same.age", b"forwarding feature decoy");
    site.seal("features/consume/same.age", b"consuming feature decoy");
    assert_bundled_secrets(
        &site.verified_bundle(),
        "/tmp/from-key",
        SecretFormat::Raw,
        &[("hosts/same.age", &expected)],
    );
}

#[test]
fn identical_frozen_literals_keep_their_own_secret_origins() {
    let site = Workspace::new();
    site.key();
    site.put(
        HOST_ENTRY,
        "# frozen_string_literal: true\nuse_feature 'frozen', path: './same.age'\n",
    );
    site.put(
        "features/frozen/feature.rb",
        r#"# frozen_string_literal: true
param :path, required: true
file '/tmp/from-parameter', content: secret(params[:path])
file '/tmp/from-literal', content: secret('./same.age')
"#,
    );
    let bundle_paths = [
        ("/tmp/from-parameter", "hosts/same.age"),
        ("/tmp/from-literal", "features/frozen/same.age"),
    ];
    let ciphertext = bundle_paths.map(|(_, path)| site.seal(path, path.as_bytes()));
    let bundle = site.verified_bundle();
    for ((target, path), bytes) in bundle_paths.into_iter().zip(&ciphertext) {
        assert_bundled_secrets(&bundle, target, SecretFormat::Raw, &[(path, bytes)]);
    }
}

#[test]
fn restoring_a_mutated_secret_path_does_not_restore_its_previous_origin() {
    let site = Workspace::new();
    site.key();
    site.put(HOST_ENTRY, r#"use_feature "change", path: "./same.age""#);
    site.put(
        "features/change/feature.rb",
        r#"param :path, required: true
path = params[:path]
path.replace("./changed.age")
validate.secret_name(path, "path")
path.replace("./same.age")
file "/tmp/restored", content: secret(path)
"#,
    );
    site.seal("hosts/same.age", b"stale origin");
    let expected = site.seal("features/change/same.age", SECRET);
    assert_bundled_secrets(
        &site.verified_bundle(),
        "/tmp/restored",
        SecretFormat::Raw,
        &[("features/change/same.age", &expected)],
    );
}

#[test]
fn ordinary_feature_arguments_preserve_array_mutation_and_identity_keys() {
    let site = Workspace::new();
    site.put(
        HOST_ENTRY,
        r#"items = ["./ordinary.age", "@/log.age".freeze]
key = String.new("./key.age")
index = {}.compare_by_identity
index[key] = "first"
index[String.new(key)] = "second"
observed = []
use_feature "observe", items: items, index: index, key: key, observed: observed
file "/tmp/plain-ruby", content: (items + observed).join("|")
"#,
    );
    site.put(
        "features/observe.rb",
        r#"param :items, required: true
param :index, required: true
param :key, required: true
param :observed, required: true
params[:items].first << ".edited"
params[:items] << "added"
index = params[:index]
params[:observed].push(index.compare_by_identity?, index.keys.size, index[params[:key]])
"#,
    );
    let bundle = site.verified_bundle();
    let BlobData::Plain { blob } = file_data(&bundle, "/tmp/plain-ruby") else {
        panic!("expected plain file");
    };
    assert_eq!(
        std::str::from_utf8(&bundle.blobs[blob]).unwrap(),
        "./ordinary.age.edited|@/log.age|added|true|2|first"
    );
}

#[test]
fn forwarded_secret_paths_cannot_escape_fall_back_or_follow_symlinks() {
    use std::os::unix::fs::symlink;

    let site = Workspace::new();
    site.key();
    site.put(
        "modules/consumer/module.rb",
        r#"param :path, required: true
file "/tmp/credential", content: secret(params[:path])
"#,
    );
    site.seal("outside.age", b"inside module's old resolution");
    site.seal("modules/consumer/missing.age", b"wrong directory");
    let referent = "modules/consumer/link.age";
    site.seal(referent, b"symlink destination");
    symlink(site.path(referent), site.path("hosts/link.age")).unwrap();
    for (path, code, diagnostic) in [
        ("../../outside.age", 2, "outside.age"),
        ("/absolute.age", 2, "absolute.age"),
        ("../.git/private.age", 2, ".git"),
        ("./missing.age", 4, "hosts/missing.age"),
        ("./link.age", 4, "hosts/link.age"),
    ] {
        site.put(
            HOST_ENTRY,
            format!(r#"use_module "@/consumer", path: {path:?}"#),
        );
        failure(site.build(), code, &[diagnostic]);
    }
}

#[test]
fn refuses_paths_outside_the_workspace_and_symlinked_ciphertext() {
    use std::os::unix::fs::symlink;

    let site = Workspace::new();
    site.key();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.age"), b"outside").unwrap();
    symlink(outside.path(), site.path("link")).unwrap();
    symlink(outside.path().join("secret.age"), site.path("direct.age")).unwrap();
    for path in ["../link/secret.age", "../direct.age"] {
        site.put(
            HOST_ENTRY,
            format!("file '/tmp/secret', content: secret({path:?})"),
        );
        failure(site.build(), 4, &["secret"]);
    }
    for path in ["../../outside.age", "/absolute.age"] {
        site.put(
            HOST_ENTRY,
            format!("file '/tmp/secret', content: secret({path:?})"),
        );
        failure(site.build(), 2, &["secret"]);
    }
    for path in ["link/secret.age", "direct.age"] {
        let command = &mut site.command(&[]);
        failure(set_secret(command, path, SECRET), 1, &[]);
    }
    assert_eq!(
        fs::read(outside.path().join("secret.age")).unwrap(),
        b"outside"
    );
    assert_eq!(site.ok(&["__complete", "secrets"]).stdout, b"");
}

#[test]
fn secret_cli_uses_local_ciphertext_paths_with_the_selected_workspace_key() {
    let site = Workspace::new();
    site.key();
    site.import_key();
    let workspace = site.path("");
    let outside = site.0.path().join("outside");
    fs::create_dir(&outside).unwrap();

    let mut command = site.command(&[]);
    command.current_dir(site.path("hosts"));
    success(set_secret(&mut command, "./local.age", SECRET));
    assert!(site.path("hosts/local.age").is_file());
    assert!(!site.path("local.age").exists());

    let mut command = site.command(&[]);
    command.current_dir(site.path("hosts"));
    success(set_secret(&mut command, "../shared.age", SECRET));
    assert!(site.path("shared.age").is_file());

    let mut command = site.command(&["-C", workspace.to_str().unwrap()]);
    command.current_dir(&outside);
    success(set_secret(&mut command, "nested/with space.age", SECRET));
    let file = outside.join("nested/with space.age");
    assert!(file.is_file());
    assert!(!site.path("nested/with space.age").exists());

    let mut command = site.command(&[]);
    command
        .current_dir(&outside)
        .env("DOTM_WORKSPACE", &workspace)
        .args(["secret", "edit"])
        .arg(&file)
        .args(["-i", IDENTITY])
        .env("EDITOR", "sh -c 'printf edited > \"$1\"' editor");
    success(command.output().unwrap());

    let mut command = site.command(&["secret", "decrypt", "-i", IDENTITY]);
    let output = command.current_dir(&outside).arg(&file).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"edited");

    let preview = site.ok(&["secret", "key", "rotate", "-i", IDENTITY, "--dry-run"]);
    let preview = String::from_utf8(preview.stdout).unwrap();
    assert!(preview.contains("hosts/local.age"));
    assert!(preview.contains("shared.age"));
    assert!(!preview.contains("with space.age"));
}

#[test]
fn external_secret_write_protects_existing_ciphertext() {
    use std::os::unix::fs::symlink;

    let site = Workspace::new();
    site.key();
    let external = site.path("../external.age");
    let link = site.path("../link.age");
    let mut command = site.command(&[]);
    success(set_secret(&mut command, external.to_str().unwrap(), SECRET));
    let before = fs::read(&external).unwrap();
    symlink(&external, &link).unwrap();

    let mut command = site.command(&[]);
    failure(
        set_secret(&mut command, "../link.age", b"replacement"),
        1,
        &[],
    );
    let output = site
        .command(&["secret", "edit", "../external.age", "-i", "host.id"])
        .env("EDITOR", "sh -c 'printf changed > \"$1\"; exit 1' editor")
        .output()
        .unwrap();
    failure(output, 1, &[]);
    assert_eq!(fs::read(&external).unwrap(), before);
    let replacement = site.seal("../replacement.age", b"concurrent edit");
    let output = site
        .command(&["secret", "edit", "../external.age", "-i", "host.id"])
        .env(
            "EDITOR",
            "sh -c 'mv ../replacement.age ../external.age && printf draft > \"$1\"' editor",
        )
        .output()
        .unwrap();
    failure(output, 1, &["changed while writing the secret"]);
    assert_eq!(fs::read(&external).unwrap(), replacement);
    symlink(site.path("hosts"), site.path("../link-dir")).unwrap();
    let mut command = site.command(&[]);
    failure(
        set_secret(&mut command, "../link-dir/../external.age", SECRET),
        1,
        &[],
    );
    assert_eq!(fs::read(&external).unwrap(), replacement);

    failure(site.run(&["secret", "encrypt", "../invalid.txt"]), 2, &[]);
}

#[test]
fn rotates_all_items_and_a_mismatched_identity_preserves_workspace() {
    let site = Workspace::new();
    site.key();
    site.import_key();
    site.put(
        HOST_ENTRY,
        "file '/tmp/site', content: secret('@/secrets/token.age')\n",
    );
    success(site.set());
    let adjacent = "a.age";
    let nested = "a/x.age";
    success(set_secret(&mut site.command(&[]), adjacent, SECRET));
    success(set_secret(&mut site.command(&[]), nested, SECRET));
    let identity_path = site.path(IDENTITY);
    let old_identity = fs::read(&identity_path).unwrap();
    let old = site.snapshot();
    let second_path = site.path(nested);
    let old_second = fs::read(&second_path).unwrap();
    let old_adjacent = fs::read(site.path(adjacent)).unwrap();
    let original_bundle = site.verified_bundle();
    let wrong_path = site.path("../wrong.id");
    native_identity(&wrong_path);
    let wrong_before = fs::read(&wrong_path).unwrap();
    let denied = site.run(&["secret", "key", "rotate", "--identity", "../wrong.id"]);
    failure(denied, 1, &["不匹配"]);
    assert_eq!(site.snapshot(), old);
    assert_eq!(fs::read(&second_path).unwrap(), old_second);
    assert_eq!(fs::read(site.path(adjacent)).unwrap(), old_adjacent);
    assert_eq!(fs::read(&identity_path).unwrap(), old_identity);
    assert_eq!(fs::read(wrong_path).unwrap(), wrong_before);

    let output = site.ok(&["secret", "key", "rotate", "--identity", IDENTITY]);
    for (before, after) in old.iter().zip(site.snapshot()) {
        assert_ne!(*before, after);
    }
    assert_ne!(fs::read(&second_path).unwrap(), old_second);
    assert_ne!(fs::read(site.path(adjacent)).unwrap(), old_adjacent);
    assert_ne!(fs::read(&identity_path).unwrap(), old_identity);
    assert_ne!(original_bundle.sha256(), site.verified_bundle().sha256());
    for file in [SEALED, adjacent, nested] {
        assert!(
            !site
                .run(&["secret", "decrypt", file, "-i", "host.id"])
                .status
                .success()
        );
        let result = site.ok(&["secret", "decrypt", file, "-i", IDENTITY]);
        assert_eq!(result.stdout, SECRET);
    }
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for marker in ["AGE-SECRET-KEY-", "synthetic-private-content"] {
        assert!(!report.contains(marker));
    }
}

#[test]
fn packages_erb_parts_and_whole_file_with_bytes_left_encrypted() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    site.put(
        HOST_ENTRY,
        r#"
default_user "alice"
file "/tmp/site-erb", content: template("site.erb")
file "/tmp/site-parts", content: concat("user=", secret("@/secrets/token.age"), "\n")
file "/tmp/site-whole", content: secret("@/secrets/token.age")
"#,
    );
    site.put(
        "hosts/lab/site.erb",
        b"<% 2.times do |i| %><%= i %>:<%= secret('@/secrets/token.age') %>\n<% end %>",
    );
    let bundle = site.verified_bundle();
    let manifest = serde_json::to_value(&bundle.manifest).unwrap();
    let files: Vec<_> = manifest["declarations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "file")
        .collect();
    assert_eq!(files.len(), 3);
    let erb = files[0]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(erb.len(), 5);
    let bytes = |part: &Value| &bundle.blobs[part["blob"].as_str().unwrap()];
    assert_eq!(bytes(&erb[0]), b"0:");
    assert_eq!(bytes(&erb[2]), b"\n1:");
    assert_eq!(bytes(&erb[4]), b"\n");
    let host_ciphertext = fs::read(site.path(SEALED)).unwrap();
    assert_eq!(bytes(&erb[1]), &host_ciphertext);
    assert_eq!(bytes(&erb[3]), &host_ciphertext);
    let parts = files[1]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(bytes(&parts[0]), b"user=");
    assert_eq!(bytes(&parts[1]), &host_ciphertext);
    let whole = files[2]["content"]["secret_parts"].as_array().unwrap();
    assert_eq!(whole.len(), 1);
    assert_eq!(bytes(&whole[0]), &host_ciphertext);
    assert!(
        bundle
            .blobs
            .values()
            .all(|blob| !blob.windows(SECRET.len()).any(|bytes| bytes == SECRET))
    );

    for expression in [
        "secret('@/secrets/token.age').strip",
        "secret('@/secrets/token.age') + 'x'",
        r##""#{secret('@/secrets/token.age')}""##,
    ] {
        site.put(
            "hosts/lab/site.erb",
            format!("prefix\n<%= {expression} %>\n"),
        );
        failure(site.build(), 2, &["opaque", "hosts/lab/site.erb:2"]);
    }
}

#[test]
fn edits_privately_and_preserves_ciphertext_if_the_editor_fails() {
    let site = Workspace::new();
    site.key();
    let editor = site.path("editor");
    site.put(
        "editor",
        r#"#!/bin/sh
test "$1" = "--wait" || exit 1
test "$(stat -c %a "$2")" = 600 || exit 2
test "$(stat -Lc %a "$(dirname "$2")")" = 700 || exit 3
if [ -n "$EDIT_EXISTING" ]; then
  test "$(cat "$2")" = "synthetic edit" || exit 4
fi
printf '%s' "${NEW_CONTENT:-synthetic edit}" > "$2"
if [ -n "$FAIL_EDIT" ]; then
  printf 'editor should stay private' >&2
  exit 5
fi
"#,
    );
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
    site.import_key();
    let edit = || {
        let mut cmd = site.command(&["secret", "edit", SEALED, "--identity", IDENTITY]);
        cmd.env("VISUAL", "false")
            .env("EDITOR", format!("'{}' --wait", editor.display()))
            .env_remove("EDIT_EXISTING")
            .env_remove("FAIL_EDIT")
            .env_remove("NEW_CONTENT");
        cmd
    };
    success(edit().output().unwrap());
    assert_eq!(
        site.ok(&["secret", "decrypt", SEALED, "-i", "host.id"])
            .stdout,
        b"synthetic edit"
    );
    let ciphertext = fs::read(site.path(SEALED)).unwrap();
    let mut command = edit();
    command.env("EDIT_EXISTING", "1").env("FAIL_EDIT", "1");
    let failed = command.output().unwrap();
    failure(failed.clone(), 1, &["editor did not exit successfully"]);
    assert!(!String::from_utf8_lossy(&failed.stderr).contains("editor should stay private"));
    assert!(!site.path(META).exists());
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), ciphertext);
    success(
        edit()
            .env("EDIT_EXISTING", "1")
            .env("NEW_CONTENT", "updated synthetic edit")
            .output()
            .unwrap(),
    );
    assert_eq!(
        site.ok(&["secret", "decrypt", SEALED, "-i", IDENTITY])
            .stdout,
        b"updated synthetic edit"
    );
    assert_eq!(
        fs::read_dir(site.path("secrets"))
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "age"))
            .count(),
        1
    );
}

#[test]
fn uses_one_canonical_key_and_builds_ordinary_resources_without_it() {
    let site = Workspace::new();
    let plain = "file '/tmp/site', content: 'ordinary'\n";
    let sensitive = "file '/tmp/site', content: secret('@/secrets/token.age')\n";
    site.put(HOST_ENTRY, plain);
    assert!(site.verified_bundle().manifest.age_recipient.is_none());
    site.put(HOST_ENTRY, sensitive);
    failure(site.set(), 1, &["keys/dotm.pub"]);
    failure(site.build(), 4, &["keys/dotm.pub"]);

    site.key();
    success(site.set());
    let bundle = site.verified_bundle();
    let before = site.snapshot();
    let alternative = native_identity(&site.path("other.id"));
    site.put(
        KEY,
        format!("{}{}\n", String::from_utf8_lossy(&before[0]), alternative),
    );
    failure(site.set(), 1, &["keys/dotm.pub"]);
    failure(site.build(), 4, &["keys/dotm.pub"]);
    assert!(!site.path(META).exists());
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before[1]);

    site.put(KEY, "invalid age public key");
    failure(site.build(), 4, &["keys/dotm.pub"]);
    site.put(KEY, &before[0]);
    assert_eq!(site.verified_bundle().sha256(), bundle.sha256());
}

#[test]
fn edit_uses_vi_for_an_empty_or_missing_editor_and_skips_unchanged_bytes() {
    use std::os::unix::fs::PermissionsExt;

    let site = Workspace::new();
    site.key();
    site.put("bin/vi", "#!/bin/sh\nprintf 'vi ran' > vi-invoked\n");
    fs::set_permissions(site.path("bin/vi"), fs::Permissions::from_mode(0o700)).unwrap();
    let edit = || {
        let mut command = site.command(&["secret", "edit", SEALED, "-i", "host.id"]);
        command
            .env("PATH", site.path("bin"))
            .env("VISUAL", "/unused");
        command
    };
    success(edit().env_remove("EDITOR").output().unwrap());
    assert_eq!(fs::read(site.path("vi-invoked")).unwrap(), b"vi ran");
    assert!(!site.path(SEALED).exists());

    success(site.set());
    let before = fs::read(site.path(SEALED)).unwrap();
    fs::remove_file(site.path("vi-invoked")).unwrap();
    success(edit().env("EDITOR", "").output().unwrap());
    assert_eq!(fs::read(site.path("vi-invoked")).unwrap(), b"vi ran");
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before);

    success(
        site.command(&["secret", "edit", SEALED, "-i", "host.id"])
            .env("EDITOR", "sh -c ': > \"$1\"' dotm-editor")
            .output()
            .unwrap(),
    );
    assert_ne!(fs::read(site.path(SEALED)).unwrap(), before);
    assert!(
        site.ok(&["secret", "decrypt", SEALED, "-i", "host.id"])
            .stdout
            .is_empty()
    );
}

#[test]
fn edit_rejects_a_ciphertext_replaced_while_the_editor_is_open() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    let replacement_path = "secrets/concurrent.age";
    success(set_secret(
        &mut site.command(&[]),
        replacement_path,
        b"concurrent edit",
    ));
    let replacement = fs::read(site.path(replacement_path)).unwrap();
    let output = site
        .command(&["secret", "edit", SEALED, "-i", "host.id"])
        .env(
            "EDITOR",
            "sh -c 'mv secrets/concurrent.age secrets/token.age && printf draft > \"$1\"' dotm-editor",
        )
        .output()
        .unwrap();
    failure(output, 1, &["changed"]);
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), replacement);
}

#[test]
fn completes_nested_ciphertext_paths_without_exposing_plaintext() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    success(set_secret(
        &mut site.command(&[]),
        "other/deeper/keep.age",
        b"kept",
    ));
    site.put("other/deeper/plain.txt", SECRET);
    let listed = site.ok(&["__complete", "secrets"]);
    assert_eq!(
        String::from_utf8(listed.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["other/deeper/keep.age", SEALED]
    );
}

#[test]
fn blocks_apply_if_a_pending_home_path_may_select_sensitive_content() {
    use dotm::state::StatePaths;
    use nix::unistd::User;

    let site = Workspace::new();
    let account = "dotm-pr39-pending-fixture";
    assert!(User::from_name(account).unwrap().is_none());
    site.key();
    success(site.set());
    let absolute = site.path("config");
    let declarations = format!(
        "account {account:?}\nfor_user({account:?}) {{ file '~/config', content: secret('@/secrets/token.age') }}\nfile {absolute:?}, content: 'ordinary'\n",
    );
    site.put(HOST_ENTRY, &declarations);
    let bundle = site.verified_bundle();
    let state = StatePaths {
        database: site.path("state.db"),
        apply_lock: site.path("apply.lock"),
    };
    let prepared = dotm::apply::prepare(&bundle, &state, &site.path("machine.toml")).unwrap();
    assert!(
        prepared.plan().incomplete_reasons.iter().any(|issue| {
            issue.message.contains("cannot decrypt age item")
                && issue.sources.iter().any(|source| source.path == HOST_ENTRY)
        }),
        "{:?}",
        prepared.plan()
    );
    assert_eq!(prepared.exit_code(), 3);
    assert!(!prepared.will_bind);
    assert_eq!(prepared.execute().exit_code, 3);
    assert!(!state.database.exists());
    assert!(User::from_name(account).unwrap().is_none());
    assert!(!absolute.exists());

    site.put(
        HOST_ENTRY,
        format!(
            "{declarations}for_user({account:?}) {{ file '~/config', content: force('ordinary') }}\n",
        ),
    );
    let bundle = site.verified_bundle();
    let report = dotm::target::plan(&bundle, Some(&Default::default()));
    assert!(report.incomplete_reasons.is_empty(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");

    // The file wins only if the absolute declaration aliases the pending home.
    site.put(
        HOST_ENTRY,
        format!(
            "account {account:?}\nfor_user({account:?}) do\n  file '~/config', content: force(secret('@/secrets/token.age'))\n  directory '~/config'\nend\nfile {absolute:?}, content: 'ordinary'\n",
        ),
    );
    let alias_only = site.verified_bundle();
    let report = dotm::target::plan(&alias_only, Some(&Default::default()));
    assert!(
        report
            .incomplete_reasons
            .iter()
            .any(|issue| issue.message.contains("cannot decrypt age item")),
        "{report:?}"
    );
}

#[test]
fn imports_and_refreshes_a_whole_secret_with_no_plain_workspace_copy() {
    let site = Workspace::new();
    site.key();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let source = source.path().to_str().unwrap().to_owned();
    let options = ["import", &source, HOST_ENTRY, "--secret", SEALED];
    let imported = site.ok(&options);
    assert!(
        !imported
            .stdout
            .windows(SECRET.len())
            .any(|bytes| bytes == SECRET)
    );
    let declaration = site.path(HOST_ENTRY);
    let initial = fs::read_to_string(&declaration).unwrap();
    assert!(initial.contains("content: secret(\"../secrets/token.age\")"));
    let first = site.verified_bundle();
    assert!(
        first
            .blobs
            .values()
            .all(|blob| !blob.windows(SECRET.len()).any(|window| window == SECRET))
    );
    assert_eq!(
        site.ok(&["secret", "decrypt", SEALED, "-i", "host.id"])
            .stdout,
        SECRET
    );
    assert!(
        !site
            .path("hosts/lab")
            .join(Path::new(&source).file_name().unwrap())
            .exists()
    );

    let replacement = b"second-synthetic-value\0";
    fs::write(&source, replacement).unwrap();
    site.ok(&options);
    assert_eq!(fs::read_to_string(declaration).unwrap(), initial);
    assert_ne!(site.verified_bundle().sha256(), first.sha256());
    assert_eq!(
        site.ok(&["secret", "decrypt", SEALED, "-i", "host.id"])
            .stdout,
        replacement
    );
}

#[test]
fn refuses_secret_refresh_when_the_ciphertext_is_used_by_an_ordinary_file() {
    let site = Workspace::new();
    site.key();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let source_path = source.path().to_str().unwrap();
    let ciphertext = "hosts/lab/shared.age";
    let arguments = ["import", source_path, HOST_ENTRY, "--secret", ciphertext];
    site.ok(&arguments);
    let declaration = fs::read_to_string(site.path(HOST_ENTRY)).unwrap();
    let declaration = format!("{declaration}\nfile '/tmp/copied-age', source: 'shared.age'\n");
    site.put(HOST_ENTRY, &declaration);
    site.verified_bundle();
    let original = fs::read(site.path(ciphertext)).unwrap();
    fs::write(source.path(), b"replacement token").unwrap();

    failure(site.run(&arguments), 4, &["shared.age"]);
    assert_eq!(fs::read(site.path(ciphertext)).unwrap(), original);
    assert_eq!(
        fs::read_to_string(site.path(HOST_ENTRY)).unwrap(),
        declaration
    );
}

#[test]
fn first_secret_import_requires_the_ciphertext_to_be_excluded_from_the_deployed_tree() {
    let site = Workspace::new();
    site.key();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let ciphertext = "hosts/lab/files/token.age";
    let ordinary = "hosts/lab/files/ordinary.txt";
    site.put(ordinary, b"ordinary input");
    let arguments = [
        "import",
        source.path().to_str().unwrap(),
        HOST_ENTRY,
        "--secret",
        ciphertext,
    ];
    let tree = "directory '/tmp/secret-import-tree', source: 'files'\n";
    site.put(HOST_ENTRY, tree);

    failure(site.run(&arguments), 4, &["token.age"]);
    assert!(!site.path(ciphertext).exists());
    assert_eq!(fs::read(site.path(HOST_ENTRY)).unwrap(), tree.as_bytes());

    site.put(
        HOST_ENTRY,
        "excludes = ['token.age']\ndirectory '/tmp/secret-import-tree', source: 'files', exclude: excludes\n",
    );
    site.ok(&arguments);
    assert_eq!(
        site.ok(&["secret", "decrypt", ciphertext, "-i", "host.id"])
            .stdout,
        SECRET
    );
    let bundle = site.verified_bundle();
    let declarations = &bundle.manifest.declarations;
    assert!(
        declarations
            .iter()
            .any(|file| file.arguments == ["/tmp/secret-import-tree/ordinary.txt"])
    );
    assert!(
        declarations
            .iter()
            .all(|file| file.arguments != ["/tmp/secret-import-tree/token.age"])
    );
}

#[test]
fn refuses_to_write_imported_ciphertext_outside_the_workspace() {
    use std::os::unix::fs::symlink;

    let site = Workspace::new();
    site.key();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), site.path("secrets")).unwrap();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let source = source.path().to_str().unwrap();
    let outcome = site.run(&["import", source, "hosts/lab/split.rb", "--secret", SEALED]);
    assert_eq!(outcome.status.code(), Some(4));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert!(!site.path("hosts/lab/split.rb").exists());
}

#[test]
fn imports_a_secret_into_an_unreferenced_nested_host_file() {
    let site = Workspace::new();
    site.key();
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), SECRET).unwrap();
    let path = source.path().to_str().unwrap();
    let dest = "hosts/lab/conf/credentials.rb";
    let args = ["import", path, dest, "--secret", SEALED];
    site.ok(&args);
    let declaration = fs::read(site.path(dest)).unwrap();
    assert_eq!(
        site.ok(&["secret", "decrypt", SEALED, "-i", "host.id"])
            .stdout,
        SECRET
    );
    site.ok(&args);
    assert_eq!(fs::read(site.path(dest)).unwrap(), declaration);
    assert!(site.verified_bundle().manifest.declarations.is_empty());
    let common = "common/credentials.rb";
    site.ok(&[
        "import",
        path,
        common,
        "--secret",
        "common/shared-token.age",
    ]);
    let declaration = fs::read_to_string(site.path(common)).unwrap();
    assert!(declaration.contains("content: secret(\"shared-token.age\")"));
    assert!(site.path("common/shared-token.age").is_file());
}

#[test]
fn refuses_to_import_a_ciphertext_onto_itself() {
    let site = Workspace::new();
    site.key();
    success(site.set());
    let before = fs::read(site.path(SEALED)).unwrap();
    let destination = "hosts/lab/credentials.rb";
    let result = site.run(&["import", SEALED, destination, "--secret", SEALED]);
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before);
    assert!(!site.path(destination).exists());
}

#[test]
fn refuses_to_replace_a_secret_owned_by_an_unloaded_split_file() {
    let site = Workspace::new();
    site.key();
    let first = tempfile::NamedTempFile::new().unwrap();
    let second = tempfile::NamedTempFile::new().unwrap();
    fs::write(first.path(), SECRET).unwrap();
    fs::write(second.path(), b"second").unwrap();
    site.ok(&[
        "import",
        first.path().to_str().unwrap(),
        "hosts/lab/a.rb",
        "--secret",
        SEALED,
    ]);
    let before = fs::read(site.path(SEALED)).unwrap();
    let result = site.run(&[
        "import",
        second.path().to_str().unwrap(),
        "hosts/lab/b.rb",
        "--secret",
        SEALED,
    ]);
    failure(result, 4, &["token"]);
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), before);
    assert!(!site.path(META).exists());
    assert!(!site.path("hosts/lab/b.rb").exists());
}

#[test]
fn a_rejected_ruby_edit_releases_the_new_secret_name() {
    use dotm::secrets::workspace::{SecretItem, SecretWrite, lock, write_secret_then};
    let site = Workspace::new();
    site.key();
    success(site.set());
    let ciphertext = fs::read(site.path(SEALED)).unwrap();
    let root = site.path("");
    let item = SecretItem {
        name: "secrets/second.age".into(),
    };
    let _locked = lock(&root).unwrap();
    let key = fs::read_to_string(site.path(KEY)).unwrap();
    let error = write_secret_then(
        &root,
        &item,
        SecretWrite::Ciphertext {
            bytes: &ciphertext,
            recipient: key.trim(),
            replace: false,
        },
        || Err(std::io::Error::other("destination changed")),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "destination changed");
    assert!(!site.path("secrets/second.age").exists());
    assert!(!site.path(META).exists());
    assert_eq!(fs::read(site.path(SEALED)).unwrap(), ciphertext);
}
