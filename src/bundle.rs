use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tar::{Archive, Builder, EntryType, Header};

use crate::build::{
    BuildError, BuildErrorKind, ContentOrigin, Declaration, Evaluation, FileContent, FileData,
    FileFragment, Inputs, Priority, Resolution, SecretFormat, SourceLocation,
};
use crate::packages::{self, Declarations};
use crate::secrets::workspace::{self as secrets, SecretItem};

mod cache;
mod disks;
mod target_platform;
pub use cache::{
    BuildOutput, BuiltBundle, BundleInfo, BundleSelector, Cache, LocatedBundle,
    lock_workspace_preview, lock_workspace_reader,
};
pub use target_platform::TargetPlatform;

pub use disks::{
    DirectoryIdentity, DisksConfig, DisksDirectory, DisksDisk, DisksMount, DisksPartition,
};

pub const MAX_BUNDLE_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_ARCHIVE_ENTRIES: usize = 65_536;
pub const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

const FORMAT_VERSION: u32 = 1;
const CAPABILITY_FORMAT_VERSION: u32 = 2;
const ACCOUNT_ATTRIBUTES_CAPABILITY: &str = "account_attributes";
pub const ACCOUNT_SUDOERS: &str = "account_sudoers";
const MODULE_CAPABILITY: &str = "module_resource_resolution";
const ACTION_CAPABILITY: &str = "action";
const ACTION_ON_INSTALL_CAPABILITY: &str = "action_on_install";
pub const DISKS_FSTAB_CAPABILITY: &str = "disks_fstab";
pub const DISKS_DIRECTORIES_CAPABILITY: &str = "disks_directories";
pub const BOOT_SYSTEMD_CAPABILITY: &str = "boot_systemd";
pub const BOOT_KERNEL_PARAMS_MAX_BYTES: usize = 1536;
const SYMLINK_VALIDATE_CAPABILITY: &str = "symlink_validate";
const SYMLINK_OWNERSHIP_CAPABILITY: &str = "symlink_ownership";
const SYSTEMD_ENVIRONMENT_CAPABILITY: &str = "systemd_environment";
const SYSTEMD_SERVICE_CAPABILITY: &str = "systemd_service";
const SYSTEMD_SYSUSERS_CAPABILITY: &str = "systemd_sysusers";
const SYSTEMD_TMPFILES_CAPABILITY: &str = "systemd_tmpfiles";
const SYSTEMD_CAPABILITY: &str = "systemd_unit";
const SYSTEMD_UNIT_FILE_CAPABILITY: &str = "systemd_unit_file";
const SYSTEMD_UNIT_REFUSE_IF_ACTIVE_CAPABILITY: &str = "systemd_unit_refuse_if_active";
const SYSTEMD_UNIT_TRIGGERS_CAPABILITY: &str = "systemd_unit_triggers";
const SYSTEMD_UNIT_TYPES_CAPABILITY: &str = "systemd_unit_types";
const ENV_CAPABILITY: &str = "env";
const ENV_USER_HOME_CAPABILITY: &str = "env_user_home";
const FILE_HIDDEN_BACKUP_CAPABILITY: &str = "file_hidden_backup";
const FILE_VALIDATE_CAPABILITY: &str = "file_validate";
const LOGIN_ENV_CAPABILITY: &str = "login_env";
pub const LOGIN_SCENARIOS_CAPABILITY: &str = "login_scenarios";
pub const TARGET_PLATFORM_CAPABILITY: &str = "target_platform";
const LOGIN_SHELL_CAPABILITY: &str = "login_shell";
const PACKAGE_CONFIG_ATTRIBUTES: &str = "package_config_attributes";
const PACKAGES_CAPABILITY: &str = "packages";
const WORKSPACE_AGE_KEY_CAPABILITY: &str = "workspace_age_key";
const SECRET_FORMAT_CAPABILITY: &str = "secret_format";
const SECRET_PATHS_CAPABILITY: &str = "secret_paths";
const NM_PSK_CAPABILITY: &str = "secret_format_nm_psk";
const PPP_WORD_CAPABILITY: &str = "secret_format_ppp_word";
const TOML_STRING_CAPABILITY: &str = "secret_format_toml_string";
const URL_USERINFO_CAPABILITY: &str = "secret_format_url_userinfo";

#[derive(Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub format_version: u32,
    pub host: String,
    pub workspace_id: String,
    pub workspace_fingerprint: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "target_platform::deserialize_platform"
    )]
    pub target_platform: Option<TargetPlatform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_recipient: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directory_trees: Vec<crate::sync::Tree>,
    pub declarations: Vec<Declaration<BlobContent>>,
}

impl Manifest {
    pub fn boot_config(&self) -> Result<Option<BootConfig<'_>>, String> {
        read_boot_config(&self.host, &self.declarations)
    }

    pub fn disks_config(&self) -> Result<Option<DisksConfig>, String> {
        disks::read_disks_config(&self.host, &self.declarations)
    }

    fn is_current_format(&self) -> bool {
        (self.uses_secret_paths() || self.secret_items().next().is_none())
            && (self.format_version != FORMAT_VERSION
                || required_capabilities(
                    &self.declarations,
                    self.age_recipient.is_some(),
                    false,
                    false,
                    self.target_platform.is_some(),
                )
                .is_empty())
    }

    fn uses_secret_paths(&self) -> bool {
        self.required_capabilities
            .iter()
            .any(|capability| capability == SECRET_PATHS_CAPABILITY)
    }

    fn secret_items(&self) -> impl Iterator<Item = &SecretItem> {
        self.declarations
            .iter()
            .filter_map(|declaration| declaration.content.as_ref())
            .flat_map(|content| match &content.data {
                BlobData::Sensitive { secret_parts } => secret_parts.as_slice(),
                BlobData::Plain { .. } => &[],
            })
            .filter_map(|fragment| match fragment {
                BlobFragment::Secret { item, .. } => Some(item),
                BlobFragment::Literal { .. } => None,
            })
    }
}

#[derive(Debug)]
pub struct BootConfig<'a> {
    pub source: &'a SourceLocation,
    pub kernels: Vec<&'a str>,
    pub kernel_params: Vec<&'a str>,
}

fn read_boot_config<'a, C>(
    host: &str,
    declarations: &'a [Declaration<C>],
) -> Result<Option<BootConfig<'a>>, String> {
    let mut boots = declarations
        .iter()
        .filter(|declaration| declaration.kind == "boot");
    let Some(declaration) = boots.next() else {
        return Ok(None);
    };
    let source = &declaration.source;
    let issue = |message: &str| format!("{}:{}: {message}", source.path, source.line);
    if let Some(second) = boots.next() {
        return Err(format!(
            "{}:{}: boot already declared at {}:{}",
            second.source.path, second.source.line, source.path, source.line,
        ));
    }
    if !declaration.arguments.is_empty()
        || declaration.target_user.is_some()
        || declaration.content.is_some()
        || !declaration.feature_calls.is_empty()
        || declaration.module_origin.is_some()
        || source.builtin
        || (source.path != format!("hosts/{host}.rb")
            && source.path != format!("hosts/{host}/host.rb"))
    {
        return Err(issue("invalid host boot declaration"));
    }
    let attributes = &declaration.attributes;
    if attributes.len() != 3
        || attributes.get("bootloader").and_then(Value::as_str) != Some("systemd_boot")
    {
        return Err(issue("invalid boot declaration attributes or bootloader"));
    }
    let strings = |name| -> Option<Vec<&str>> {
        attributes
            .get(name)?
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect()
    };
    let kernels = strings("kernels").ok_or_else(|| issue("invalid boot kernels"))?;
    let mut unique = BTreeSet::new();
    if kernels.is_empty()
        || !kernels.iter().all(|kernel| {
            matches!(
                *kernel,
                "linux" | "linux-lts" | "linux-zen" | "linux-hardened"
            ) && unique.insert(*kernel)
        })
    {
        return Err(issue(
            "boot kernels must be distinct supported kernel packages",
        ));
    }
    let kernel_params =
        strings("kernel_params").ok_or_else(|| issue("invalid boot kernel_params"))?;
    if kernel_params
        .iter()
        .map(|parameter| parameter.len() + 1)
        .sum::<usize>()
        > BOOT_KERNEL_PARAMS_MAX_BYTES
    {
        return Err(issue(&format!(
            "boot kernel_params exceeds {BOOT_KERNEL_PARAMS_MAX_BYTES} bytes including separators",
        )));
    }
    if !kernel_params
        .iter()
        .all(|parameter| valid_boot_parameter(parameter))
    {
        return Err(issue("invalid or reserved boot kernel parameter"));
    }
    Ok(Some(BootConfig {
        source,
        kernels,
        kernel_params,
    }))
}

fn valid_boot_parameter(parameter: &str) -> bool {
    let (key, value) = parameter
        .split_once('=')
        .map_or((parameter, None), |(key, value)| (key, Some(value)));
    !matches!(
        key,
        "root" | "rootflags" | "rootfstype" | "ro" | "rw" | "initrd"
    ) && key.as_bytes().split_first().is_some_and(|(&first, rest)| {
        first.is_ascii_alphanumeric()
            && rest
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(byte))
    }) && value.is_none_or(|value| {
        !value.is_empty()
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.,:/@%+=-".contains(&byte))
    })
}

fn validate_boot_packages(
    boot: Option<BootConfig<'_>>,
    packages: &Declarations<'_>,
) -> Result<(), BundleError> {
    let Some(boot) = boot else { return Ok(()) };
    for name in ["systemd", "mkinitcpio"].into_iter().chain(boot.kernels) {
        if !packages.official.contains_key(name) {
            return Err(invalid(format!(
                "{}:{}: boot requires official package {name}",
                boot.source.path, boot.source.line,
            )));
        }
    }
    Ok(())
}

trait HasSecretFormat {
    fn uses_secret_format(&self, expected: SecretFormat) -> bool;
}

impl HasSecretFormat for FileContent {
    fn uses_secret_format(&self, expected: SecretFormat) -> bool {
        matches!(
            &self.data,
            FileData::Sensitive { fragments }
                if fragments.iter().any(|fragment| matches!(
                    fragment,
                    FileFragment::Secret { format, .. } if *format == expected
                ))
        )
    }
}

impl HasSecretFormat for BlobContent {
    fn uses_secret_format(&self, expected: SecretFormat) -> bool {
        matches!(
            &self.data,
            BlobData::Sensitive { secret_parts }
                if secret_parts.iter().any(|fragment| matches!(
                    fragment,
                    BlobFragment::Secret { format, .. } if *format == expected
                ))
        )
    }
}

fn uses_home_fragment<C>(declaration: &Declaration<C>) -> bool {
    declaration.kind == ENV_CAPABILITY
        && ["prepend", "append"]
            .iter()
            .filter_map(|key| declaration.attributes.get(*key)?.as_array())
            .flatten()
            .any(|entry| {
                entry
                    .get("value")
                    .unwrap_or(entry)
                    .as_str()
                    .is_some_and(|path| path.starts_with("~/"))
            })
}

fn required_capabilities<C: HasSecretFormat>(
    declarations: &[Declaration<C>],
    has_age_key: bool,
    has_secret_paths: bool,
    has_disk_directories: bool,
    has_target_platform: bool,
) -> Vec<String> {
    let declared = |kind| {
        declarations
            .iter()
            .any(|declaration| declaration.kind == kind)
    };
    let uses_secret_format = |format| {
        declarations.iter().any(|declaration| {
            declaration
                .content
                .as_ref()
                .is_some_and(|content| content.uses_secret_format(format))
        })
    };
    [
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == "ensure_user"
                    && (declaration.content.is_some()
                        || declaration.attributes.keys().any(|key| key != "linger"))
            })
            .then_some(ACCOUNT_ATTRIBUTES_CAPABILITY),
        declared(ACCOUNT_SUDOERS).then_some(ACCOUNT_SUDOERS),
        declared(ACTION_CAPABILITY).then_some(ACTION_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == ACTION_CAPABILITY
                    && declaration.attributes.contains_key("on_install")
            })
            .then_some(ACTION_ON_INSTALL_CAPABILITY),
        declared("boot").then_some(BOOT_SYSTEMD_CAPABILITY),
        has_disk_directories.then_some(DISKS_DIRECTORIES_CAPABILITY),
        declared("disks").then_some(DISKS_FSTAB_CAPABILITY),
        declared(ENV_CAPABILITY).then_some(ENV_CAPABILITY),
        declarations
            .iter()
            .any(uses_home_fragment)
            .then_some(ENV_USER_HOME_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == "file" && declaration.attributes.contains_key("backup")
            })
            .then_some(FILE_HIDDEN_BACKUP_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == "file" && declaration.attributes.contains_key("validate")
            })
            .then_some(FILE_VALIDATE_CAPABILITY),
        declared(LOGIN_ENV_CAPABILITY).then_some(LOGIN_ENV_CAPABILITY),
        declared(LOGIN_SCENARIOS_CAPABILITY).then_some(LOGIN_SCENARIOS_CAPABILITY),
        declared(LOGIN_SHELL_CAPABILITY).then_some(LOGIN_SHELL_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| declaration.module_origin.is_some())
            .then_some(MODULE_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| declaration.attributes.contains_key("package_config"))
            .then_some(PACKAGE_CONFIG_ATTRIBUTES),
        packages::has_packages(declarations).then_some(PACKAGES_CAPABILITY),
        uses_secret_format(SecretFormat::JsonString).then_some(SECRET_FORMAT_CAPABILITY),
        uses_secret_format(SecretFormat::NmPsk).then_some(NM_PSK_CAPABILITY),
        uses_secret_format(SecretFormat::PppWord).then_some(PPP_WORD_CAPABILITY),
        uses_secret_format(SecretFormat::TomlString).then_some(TOML_STRING_CAPABILITY),
        uses_secret_format(SecretFormat::UrlUserinfo).then_some(URL_USERINFO_CAPABILITY),
        has_secret_paths.then_some(SECRET_PATHS_CAPABILITY),
        has_age_key.then_some(WORKSPACE_AGE_KEY_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == "symlink"
                    && (declaration.attributes.contains_key("owner")
                        || declaration.attributes.contains_key("group"))
            })
            .then_some(SYMLINK_OWNERSHIP_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == "symlink" && declaration.attributes.contains_key("validate")
            })
            .then_some(SYMLINK_VALIDATE_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == SYSTEMD_CAPABILITY
                    && declaration.attributes.contains_key("environment")
            })
            .then_some(SYSTEMD_ENVIRONMENT_CAPABILITY),
        declared(SYSTEMD_SERVICE_CAPABILITY).then_some(SYSTEMD_SERVICE_CAPABILITY),
        declared("systemd_sysuser").then_some(SYSTEMD_SYSUSERS_CAPABILITY),
        declared(SYSTEMD_TMPFILES_CAPABILITY).then_some(SYSTEMD_TMPFILES_CAPABILITY),
        declared(SYSTEMD_CAPABILITY).then_some(SYSTEMD_CAPABILITY),
        declared(SYSTEMD_UNIT_FILE_CAPABILITY).then_some(SYSTEMD_UNIT_FILE_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == SYSTEMD_CAPABILITY
                    && declaration.attributes.contains_key("refuse_if_active")
            })
            .then_some(SYSTEMD_UNIT_REFUSE_IF_ACTIVE_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == SYSTEMD_CAPABILITY
                    && ["restart_on", "reload_on", "try_restart_on"]
                        .iter()
                        .any(|key| declaration.attributes.contains_key(*key))
            })
            .then_some(SYSTEMD_UNIT_TRIGGERS_CAPABILITY),
        declarations
            .iter()
            .any(|declaration| {
                declaration.kind == SYSTEMD_CAPABILITY
                    && declaration
                        .arguments
                        .first()
                        .and_then(serde_json::Value::as_str)
                        .and_then(|name| name.rsplit_once('.'))
                        .is_some_and(|(_, suffix)| !matches!(suffix, "service" | "timer"))
            })
            .then_some(SYSTEMD_UNIT_TYPES_CAPABILITY),
        has_target_platform.then_some(TARGET_PLATFORM_CAPABILITY),
    ]
    .into_iter()
    .flatten()
    .map(str::to_owned)
    .collect()
}

fn validate_login_scenarios<C>(
    declarations: &[Declaration<C>],
    target_platform: Option<TargetPlatform>,
) -> Result<(), BundleError> {
    for declaration in declarations
        .iter()
        .filter(|declaration| declaration.kind == LOGIN_SCENARIOS_CAPABILITY)
    {
        if target_platform != Some(TargetPlatform::Arch)
            || declaration.target_user.is_some()
            || declaration.content.is_some()
            || declaration.arguments.is_empty()
            || declaration.attributes.len() != 1
            || declaration
                .attributes
                .get("handler")
                .and_then(Value::as_str)
                != Some("arch_pam")
            || declaration
                .arguments
                .iter()
                .any(|value| !matches!(value.as_str(), Some("console" | "ssh" | "desktop")))
        {
            return Err(invalid("invalid Arch login_scenarios declaration"));
        }
    }
    Ok(())
}

fn builtin_package_config_source<C>(declaration: &Declaration<C>) -> bool {
    let (collection, name) = if let Some(origin) = &declaration.module_origin {
        ("builtin/modules/", origin.name.as_str())
    } else if let Some(feature) = declaration.feature_calls.last() {
        ("builtin/features/", feature.name.as_str())
    } else {
        return false;
    };
    let Some(name) = name
        .strip_prefix("builtin/")
        .filter(|name| crate::build::relative_path(name))
    else {
        return false;
    };
    declaration.source.builtin
        && declaration.source.line > 0
        && declaration
            .source
            .path
            .strip_prefix(collection)
            .and_then(|path| path.strip_prefix(name))
            .and_then(|path| path.strip_prefix('/'))
            .is_some_and(crate::build::relative_path)
}

fn validate_package_configs<C>(declarations: &[Declaration<C>]) -> Result<(), BundleError> {
    for declaration in declarations {
        let Some(raw) = declaration.attributes.get("package_config") else {
            continue;
        };
        let fail = |message| {
            invalid(format!(
                "{}:{}: package_config {message}",
                declaration.source.path, declaration.source.line
            ))
        };
        if declaration.kind != "file" || !builtin_package_config_source(declaration) {
            return Err(fail("requires a file from a built-in module or feature"));
        }
        let path = match declaration.arguments.as_slice() {
            [path] => path.as_str(),
            _ => None,
        };
        if declaration.target_user.is_some()
            || !path.is_some_and(|path| {
                Path::new(path).is_absolute()
                    && Path::new(path).file_name().is_some()
                    && !path.contains('\0')
                    && !path.split('/').any(|part| part == "..")
            })
        {
            return Err(fail("requires an absolute file path in system scope"));
        }
        let Some(policy) = raw.as_object().filter(|policy| policy.len() == 2) else {
            return Err(fail("requires an object with package and service fields"));
        };
        if !policy.get("package").is_some_and(|value| {
            value.is_null() || value.as_str().is_some_and(packages::valid_name)
        }) {
            return Err(fail("package requires a literal Arch package name or null"));
        }
        if !policy
            .get("service")
            .is_some_and(valid_package_config_services)
        {
            return Err(fail(
                "service requires a concrete .service name, a sorted nonempty array of distinct names, or null",
            ));
        }
    }
    Ok(())
}

fn valid_package_config_services(value: &Value) -> bool {
    let valid_service = |value: &Value| {
        value
            .as_str()
            .is_some_and(crate::target::systemd::concrete_service)
    };
    match value {
        Value::Null => true,
        Value::Array(services) => {
            !services.is_empty()
                && services.iter().all(valid_service)
                && services.is_sorted_by(|left, right| left.as_str() < right.as_str())
        }
        _ => valid_service(value),
    }
}

pub(crate) fn valid_sysuser_name(name: &str) -> bool {
    !matches!(name, "root" | "nobody")
        && name.len() <= 31
        && name.as_bytes().split_first().is_some_and(|(&first, rest)| {
            (first.is_ascii_alphabetic() || first == b'_')
                && rest
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
}

pub(crate) fn sysuser_name<C>(declaration: &Declaration<C>) -> Option<&str> {
    if declaration.kind != "systemd_sysuser"
        || !declaration.attributes.is_empty()
        || declaration.content.is_some()
        || declaration.target_user.is_some()
    {
        return None;
    }
    let [name] = declaration.arguments.as_slice() else {
        return None;
    };
    name.as_str().filter(|name| valid_sysuser_name(name))
}

fn validate_sysusers<C>(declarations: &[Declaration<C>]) -> Result<(), BundleError> {
    let accounts: BTreeMap<_, _> = declarations
        .iter()
        .filter(|declaration| declaration.kind == "ensure_user")
        .filter_map(|declaration| {
            let name = declaration.arguments.first()?.as_str()?;
            Some((name, &declaration.source))
        })
        .collect();
    for declaration in declarations
        .iter()
        .filter(|declaration| declaration.kind == "systemd_sysuser")
    {
        let source = &declaration.source;
        let name = sysuser_name(declaration).ok_or_else(|| {
            invalid(format!(
                "invalid systemd_sysuser declaration at {}:{}",
                source.path, source.line,
            ))
        })?;
        if let Some(account) = accounts.get(name) {
            return Err(invalid(format!(
                "sysuser {name:?} at {}:{} conflicts with account at {}:{}",
                source.path, source.line, account.path, account.line,
            )));
        }
    }
    Ok(())
}

fn validate_account_sudoers<C>(
    declarations: &[Declaration<C>],
    packages: &Declarations<'_>,
) -> Result<(), BundleError> {
    let mut policies = declarations
        .iter()
        .filter(|declaration| declaration.kind == ACCOUNT_SUDOERS);
    let Some(policy) = policies.next() else {
        return Ok(());
    };
    let source = &policy.source;
    let error = |detail: &str| {
        invalid(format!(
            "invalid {ACCOUNT_SUDOERS} declaration at {}:{}: {detail}",
            source.path, source.line,
        ))
    };
    if policies.next().is_some() {
        return Err(error("expected at most one declaration"));
    }
    if policy.arguments.is_empty()
        || !policy.attributes.is_empty()
        || policy.content.is_some()
        || policy.target_user.is_some()
    {
        return Err(error("expected only a nonempty list of account names"));
    }
    if !packages.official.contains_key("sudo") {
        return Err(error("requires the official sudo package"));
    }
    let accounts: BTreeSet<_> = declarations
        .iter()
        .filter(|declaration| declaration.kind == "ensure_user")
        .filter_map(|declaration| declaration.arguments.first()?.as_str())
        .collect();
    let mut previous = "";
    for argument in &policy.arguments {
        let Some(name) = argument.as_str().filter(|name| account_sudo_name(name)) else {
            return Err(error("expected a literal non-root Unix account name"));
        };
        if name <= previous || !accounts.contains(name) {
            return Err(error(
                "expected distinct sorted names declared with account",
            ));
        }
        previous = name;
    }
    Ok(())
}

fn account_sudo_name(name: &str) -> bool {
    name != "root"
        && name
            .strip_suffix('$')
            .unwrap_or(name)
            .as_bytes()
            .split_first()
            .is_some_and(|(&first, rest)| {
                (first.is_ascii_lowercase() || first == b'_')
                    && rest.iter().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'_' | b'-')
                    })
            })
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(try_from = "ContentFields")]
pub struct BlobContent {
    #[serde(flatten)]
    pub data: BlobData,
    pub origin: ContentOrigin,
    pub priority: Priority,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BlobData {
    Plain { blob: String },
    Sensitive { secret_parts: Vec<BlobFragment> },
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlobFragment {
    Literal {
        blob: String,
    },
    Secret {
        blob: String,
        item: SecretItem,
        #[serde(default, skip_serializing_if = "SecretFormat::is_raw")]
        format: SecretFormat,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContentFields {
    blob: Option<String>,
    secret_parts: Option<Vec<BlobFragment>>,
    origin: ContentOrigin,
    priority: Priority,
}

impl TryFrom<ContentFields> for BlobContent {
    type Error = &'static str;

    fn try_from(fields: ContentFields) -> Result<Self, Self::Error> {
        let data = match (fields.blob, fields.secret_parts) {
            (Some(blob), None) => BlobData::Plain { blob },
            (None, Some(secret_parts)) => BlobData::Sensitive { secret_parts },
            _ => return Err("file content requires exactly one of blob and secret_parts"),
        };
        Ok(Self {
            data,
            origin: fields.origin,
            priority: fields.priority,
        })
    }
}

#[derive(Debug)]
pub struct VerifiedBundle {
    sha256: String,
    pub manifest: Manifest,
    pub blobs: BTreeMap<String, Vec<u8>>,
}

impl VerifiedBundle {
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Verify the release identifier in the target process's current root.
    pub fn check_target_platform(&self) -> io::Result<()> {
        match self.manifest.target_platform {
            Some(platform) => platform.check(),
            None => Ok(()),
        }
    }
}

#[derive(Debug)]
pub enum BundleError {
    Io(io::Error),
    Build(BuildError),
    Invalid(String),
    WorkspaceChanged(String),
}

impl BundleError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Build(error) => error.exit_code(),
            Self::Invalid(_) => 4,
            Self::Io(_) | Self::WorkspaceChanged(_) => 1,
        }
    }
}

impl fmt::Display for BundleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Build(error) => error.fmt(formatter),
            Self::Invalid(message) => write!(formatter, "invalid bundle: {message}"),
            Self::WorkspaceChanged(host) => {
                write!(
                    formatter,
                    "host {host:?}: workspace changed during build; retry"
                )
            }
        }
    }
}

impl std::error::Error for BundleError {}

impl From<io::Error> for BundleError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn invalid(message: impl Into<String>) -> BundleError {
    BundleError::Invalid(message.into())
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

struct EncodedBundle {
    manifest: Manifest,
    resolution: Option<Resolution>,
    bytes: Vec<u8>,
    inputs: Inputs,
    logs: Vec<u8>,
}

pub type InstallationBundle = EvaluatedBundle;

pub struct EvaluatedBundle {
    pub bytes: Vec<u8>,
    pub verified: VerifiedBundle,
    pub inputs: Inputs,
    pub connections: BTreeMap<String, serde_json::Value>,
    pub rust_toolchains: Vec<Value>,
    pub logs: Vec<u8>,
}

/// Keep the exact source inputs for reverse mapping. The caller holds the
/// workspace lock across evaluation, target inspection and publication.
pub fn encode_sync(workspace: &Path, host: &str) -> Result<EvaluatedBundle, BundleError> {
    let evaluation = crate::build::evaluate(workspace, host).map_err(BundleError::Build)?;
    encode_with_inputs(workspace, evaluation)
}

/// Produce the usual host bundle and retain the inputs used to generate it.
/// The installer holds the workspace reader lock through publication.
pub fn encode_installation(
    workspace: &Path,
    host: &str,
    disks: &DisksConfig,
) -> Result<InstallationBundle, BundleError> {
    let mut evaluation =
        crate::build::evaluate_installation(workspace, host).map_err(BundleError::Build)?;
    evaluation.declarations.push(Declaration {
        kind: "disks".to_owned(),
        arguments: Vec::new(),
        attributes: BTreeMap::from([(
            "disks".to_owned(),
            serde_json::to_value(&disks.disks).map_err(io::Error::other)?,
        )]),
        target_user: None,
        source: disks.source.clone(),
        feature_calls: Vec::new(),
        module_origin: None,
        content: None,
    });
    encode_with_inputs(workspace, evaluation)
}

fn encode_with_inputs(
    workspace: &Path,
    mut evaluation: Evaluation,
) -> Result<EvaluatedBundle, BundleError> {
    let connections = evaluation.install_connections.take().unwrap_or_default();
    let rust_toolchains = evaluation.install_rust.take().unwrap_or_default();
    let workspace_id = sha256(workspace.as_os_str().as_encoded_bytes());
    let EncodedBundle {
        bytes,
        inputs,
        logs,
        ..
    } = encode(evaluation, workspace, &workspace_id)?;
    let verified = read_verified(&bytes, &sha256(&bytes))?;
    Ok(EvaluatedBundle {
        bytes,
        verified,
        inputs,
        connections,
        rust_toolchains,
        logs,
    })
}

fn fingerprint(
    inputs: &Inputs,
    manifest: &Manifest,
    resolution: Option<&Resolution>,
) -> io::Result<String> {
    // Include emitted candidates so an uncaptured Ruby input can still change the fingerprint.
    let evidence = if let Some(resolution) = resolution {
        serde_json::to_vec(&(
            inputs,
            &manifest.declarations,
            &manifest.required_capabilities,
            &manifest.default_user,
            &manifest.age_recipient,
            resolution,
        ))
    } else if manifest.format_version == FORMAT_VERSION {
        serde_json::to_vec(&(inputs, &manifest.declarations))
    } else {
        serde_json::to_vec(&(
            inputs,
            &manifest.declarations,
            &manifest.required_capabilities,
            &manifest.default_user,
            &manifest.age_recipient,
        ))
    }
    .map_err(io::Error::other)?;
    Ok(sha256(&evidence))
}

struct PreparedBundle {
    manifest: Manifest,
    resolution: Option<Resolution>,
    blobs: BTreeMap<String, Vec<u8>>,
    inputs: Inputs,
    logs: Vec<u8>,
}

/// Validate evaluated declarations on the initiator without a cache or target key.
pub fn check_evaluation(
    workspace: &Path,
    evaluation: Evaluation,
    full_build: bool,
) -> Result<Vec<crate::target::Issue>, BundleError> {
    let workspace_id = sha256(workspace.as_os_str().as_encoded_bytes());
    let PreparedBundle {
        manifest, blobs, ..
    } = prepare_bundle(evaluation, workspace, &workspace_id)?;
    let verified = if full_build {
        let bytes = encode_archive(&manifest, &blobs)?;
        drop((manifest, blobs));
        read_verified(&bytes, &sha256(&bytes))?
    } else {
        VerifiedBundle {
            sha256: String::new(),
            manifest,
            blobs,
        }
    };
    Ok(crate::target::check_resource_declarations(&verified))
}

fn encode(
    evaluation: Evaluation,
    workspace: &Path,
    workspace_id: &str,
) -> Result<EncodedBundle, BundleError> {
    let PreparedBundle {
        manifest,
        resolution,
        blobs,
        inputs,
        logs,
    } = prepare_bundle(evaluation, workspace, workspace_id)?;
    Ok(EncodedBundle {
        bytes: encode_archive(&manifest, &blobs)?,
        manifest,
        resolution,
        inputs,
        logs,
    })
}

fn prepare_bundle(
    mut evaluation: Evaluation,
    workspace: &Path,
    workspace_id: &str,
) -> Result<PreparedBundle, BundleError> {
    let packages = Declarations::read(&evaluation.declarations).map_err(invalid)?;
    validate_boot_packages(
        read_boot_config(&evaluation.host, &evaluation.declarations).map_err(invalid)?,
        &packages,
    )?;
    let disks =
        disks::read_disks_config(&evaluation.host, &evaluation.declarations).map_err(invalid)?;
    validate_sysusers(&evaluation.declarations)?;
    validate_account_sudoers(&evaluation.declarations, &packages)?;
    validate_package_configs(&evaluation.declarations)?;
    let mut resolution = evaluation.resolution.take();
    if let Some(report) = resolution.as_mut()
        && let Err(diagnostic) = report.normalize()
    {
        return Err(BundleError::Build(BuildError::with_diagnostic(
            BuildErrorKind::Ruby,
            evaluation.host,
            diagnostic.to_owned(),
            evaluation.logs,
        )));
    }
    let target_platform = resolution.as_ref().map(|report| report.platform);
    validate_login_scenarios(&evaluation.declarations, target_platform)?;
    let authorized = secrets::resolve(workspace, &mut evaluation).map_err(BundleError::Build)?;
    let required_capabilities = required_capabilities(
        &evaluation.declarations,
        authorized.recipient.is_some(),
        !authorized.items.is_empty(),
        disks.as_ref().is_some_and(DisksConfig::uses_directories),
        target_platform.is_some(),
    );
    let default_user = if required_capabilities
        .iter()
        .any(|cap| cap == PACKAGES_CAPABILITY)
    {
        evaluation.default_user.take()
    } else {
        None
    };
    evaluation.inputs.missing_paths.sort_unstable();
    evaluation.inputs.missing_paths.dedup();
    let mut blobs = BTreeMap::new();
    let mut secret_digests = BTreeMap::new();
    for (item, bytes) in authorized.items {
        let blob = insert_blob(&mut blobs, bytes);
        secret_digests.insert(item, blob);
    }
    let declarations: Vec<_> = evaluation
        .declarations
        .into_iter()
        .map(|declaration| {
            let Declaration {
                kind,
                arguments,
                attributes,
                target_user,
                source,
                feature_calls,
                module_origin,
                content,
            } = declaration;
            Declaration {
                kind,
                arguments,
                attributes,
                target_user,
                source,
                feature_calls,
                module_origin,
                content: content.map(|content| {
                    let data = match content.data {
                        FileData::Plain { bytes } => BlobData::Plain {
                            blob: insert_blob(&mut blobs, bytes),
                        },
                        FileData::Sensitive { fragments } => BlobData::Sensitive {
                            secret_parts: fragments
                                .into_iter()
                                .map(|fragment| match fragment {
                                    FileFragment::Literal { bytes } => BlobFragment::Literal {
                                        blob: insert_blob(&mut blobs, bytes),
                                    },
                                    FileFragment::Secret { item, format, .. } => {
                                        let blob = &secret_digests[&item];
                                        BlobFragment::Secret {
                                            blob: blob.clone(),
                                            item,
                                            format,
                                        }
                                    }
                                })
                                .collect(),
                        },
                    };
                    BlobContent {
                        data,
                        origin: content.origin,
                        priority: content.priority,
                    }
                }),
            }
        })
        .collect();
    let mut manifest = Manifest {
        format_version: if required_capabilities.is_empty() {
            FORMAT_VERSION
        } else {
            CAPABILITY_FORMAT_VERSION
        },
        host: evaluation.host,
        workspace_id: workspace_id.to_owned(),
        workspace_fingerprint: String::new(),
        required_capabilities,
        target_platform,
        default_user,
        age_recipient: authorized.recipient,
        directory_trees: evaluation.inputs.sync_trees().collect(),
        declarations,
    };
    manifest.workspace_fingerprint =
        fingerprint(&evaluation.inputs, &manifest, resolution.as_ref())?;
    verify_blob_references(&manifest, &blobs)?;
    Ok(PreparedBundle {
        manifest,
        resolution,
        blobs,
        inputs: evaluation.inputs,
        logs: evaluation.logs,
    })
}

fn encode_archive(
    manifest: &Manifest,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>, BundleError> {
    let encoder = zstd::stream::Encoder::new(Vec::new(), 3)?;
    let mut archive = Builder::new(encoder);
    let manifest_bytes = serde_json::to_vec(manifest).map_err(io::Error::other)?;
    append(&mut archive, "manifest.json", &manifest_bytes)?;
    for (digest, bytes) in blobs {
        append(&mut archive, &format!("blobs/{digest}"), bytes)?;
    }
    Ok(archive.into_inner()?.finish()?)
}

fn insert_blob(blobs: &mut BTreeMap<String, Vec<u8>>, bytes: Vec<u8>) -> String {
    let digest = sha256(&bytes);
    blobs.entry(digest.clone()).or_insert(bytes);
    digest
}

fn append(archive: &mut Builder<impl io::Write>, path: &str, bytes: &[u8]) -> io::Result<()> {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(0o644);
    header.set_size(bytes.len() as u64);
    archive.append_data(&mut header, path, bytes)
}

/// Verify the exact compressed bytes before opening the archive. No workspace or Ruby is needed.
pub fn read_verified(bytes: &[u8], expected: &str) -> Result<VerifiedBundle, BundleError> {
    read_verified_with_limits(bytes, expected, ReadLimits::DEFAULT)
}

#[derive(Clone, Copy)]
struct ReadLimits {
    max_bundle_bytes: usize,
    max_manifest_bytes: usize,
    max_entries: usize,
    max_uncompressed_bytes: u64,
}

impl ReadLimits {
    const DEFAULT: Self = Self {
        max_bundle_bytes: MAX_BUNDLE_BYTES,
        max_manifest_bytes: MAX_MANIFEST_BYTES,
        max_entries: MAX_ARCHIVE_ENTRIES,
        max_uncompressed_bytes: MAX_UNCOMPRESSED_BYTES,
    };
}

struct BoundedReader<R> {
    inner: R,
    remaining: u64,
    exceeded: bool,
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            if self.inner.read(&mut [0])? == 0 {
                return Ok(0);
            }
            self.exceeded = true;
            return Err(io::Error::other(
                "uncompressed archive exceeds maximum size",
            ));
        }
        let len = self.remaining.min(buffer.len() as u64) as usize;
        let read = self.inner.read(&mut buffer[..len])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

fn read_verified_with_limits(
    bytes: &[u8],
    expected: &str,
    limits: ReadLimits,
) -> Result<VerifiedBundle, BundleError> {
    if bytes.len() > limits.max_bundle_bytes {
        return Err(invalid("bundle exceeds maximum compressed size"));
    }
    if !is_sha256(expected) {
        return Err(invalid(
            "expected SHA-256 must be 64 lowercase hexadecimal characters",
        ));
    }
    let digest = sha256(bytes);
    if digest != expected {
        return Err(invalid(format!(
            "SHA-256 mismatch: expected {expected}, got {digest}"
        )));
    }
    let decoder = zstd::stream::Decoder::new(bytes)
        .map_err(|error| invalid(format!("cannot decompress archive: {error}")))?;
    let mut bounded = BoundedReader {
        inner: decoder,
        remaining: limits.max_uncompressed_bytes,
        exceeded: false,
    };
    let result = read_archive(&mut bounded, digest, limits);
    if bounded.exceeded {
        return Err(invalid("uncompressed archive exceeds maximum size"));
    }
    result
}

fn read_archive(
    decoder: impl Read,
    digest: String,
    limits: ReadLimits,
) -> Result<VerifiedBundle, BundleError> {
    let mut archive = Archive::new(decoder);
    let mut manifest = None;
    let mut blobs = BTreeMap::new();
    for (index, entry) in archive
        .entries()
        .map_err(archive_error)?
        .raw(true)
        .enumerate()
    {
        let mut entry = entry.map_err(archive_error)?;
        if index >= limits.max_entries {
            return Err(invalid("archive exceeds maximum entry count"));
        }
        let path = entry.path_bytes().into_owned();
        if !entry.header().entry_type().is_file() {
            return Err(invalid(format!(
                "archive entry {:?} is not a regular file",
                String::from_utf8_lossy(&path)
            )));
        }
        if path == b"manifest.json" {
            if manifest.is_some() {
                return Err(invalid("duplicate manifest.json"));
            }
            let max = limits.max_manifest_bytes as u64;
            if entry.header().size().map_err(archive_error)? > max {
                return Err(invalid("manifest.json exceeds maximum size"));
            }
            let mut data = Vec::new();
            entry
                .take(max + 1)
                .read_to_end(&mut data)
                .map_err(archive_error)?;
            if data.len() > limits.max_manifest_bytes {
                return Err(invalid("manifest.json exceeds maximum size"));
            }
            manifest = Some(parse_manifest(&data)?);
            continue;
        }
        let digest = std::str::from_utf8(&path)
            .ok()
            .and_then(|path| path.strip_prefix("blobs/"))
            .filter(|digest| is_sha256(digest))
            .ok_or_else(|| {
                invalid(format!(
                    "unexpected archive entry {:?}",
                    String::from_utf8_lossy(&path)
                ))
            })?;
        if blobs.contains_key(digest) {
            return Err(invalid(format!("duplicate blob {digest}")));
        }
        let mut blob = Vec::new();
        entry.read_to_end(&mut blob).map_err(archive_error)?;
        if sha256(&blob) != digest {
            return Err(invalid(format!("SHA-256 mismatch for blob {digest}")));
        }
        blobs.insert(digest.to_owned(), blob);
    }
    // tar's iterator consumes the first zero block. Drain the decoder to validate
    // the remaining end-of-archive marker and the complete compressed stream.
    let mut decoder = archive.into_inner();
    let mut tail_size = 0;
    let mut buffer = [0; 8192];
    loop {
        let read = decoder.read(&mut buffer).map_err(archive_error)?;
        if read == 0 {
            break;
        }
        if buffer[..read].iter().all(|&byte| byte == 0) {
            tail_size += read;
        } else {
            return Err(invalid("data after end of tar archive"));
        }
    }
    if tail_size < 512 || tail_size % 512 != 0 {
        return Err(invalid("missing tar end marker"));
    }
    let manifest = manifest.ok_or_else(|| invalid("missing manifest.json"))?;
    verify_blob_references(&manifest, &blobs)?;

    Ok(VerifiedBundle {
        sha256: digest,
        manifest,
        blobs,
    })
}

fn verify_blob_references(
    manifest: &Manifest,
    blobs: &BTreeMap<String, Vec<u8>>,
) -> Result<(), BundleError> {
    let mut used = BTreeSet::new();
    let mut secret_items = BTreeMap::new();
    let uses_secret_paths = manifest.uses_secret_paths();
    if let Some(recipient) = &manifest.age_recipient {
        secrets::validate_recipient(recipient).map_err(|error| invalid(error.to_string()))?;
    }
    for declaration in &manifest.declarations {
        let Some(content) = &declaration.content else {
            continue;
        };
        match &content.data {
            BlobData::Plain { blob } => {
                if declaration.kind == "ensure_user" {
                    let bytes = blobs
                        .get(blob)
                        .ok_or_else(|| invalid(format!("missing blob {blob}")))?;
                    crate::target::accounts::validate_hash(bytes)
                        .map_err(|error| invalid(error.to_owned()))?;
                }
                used.insert(blob);
            }
            BlobData::Sensitive { secret_parts } => {
                if declaration.kind == "ensure_user" {
                    return Err(invalid("ensure_user does not accept sensitive content"));
                }
                if declaration.kind != "file"
                    || !secret_parts
                        .iter()
                        .any(|part| matches!(part, BlobFragment::Secret { .. }))
                {
                    return Err(invalid(
                        "sensitive file content requires a secret reference",
                    ));
                }
                for part in secret_parts {
                    match part {
                        BlobFragment::Literal { blob } => {
                            used.insert(blob);
                        }
                        BlobFragment::Secret { blob, item, .. } => {
                            let valid = if uses_secret_paths {
                                item.valid()
                            } else {
                                item.valid_legacy_name()
                            };
                            if !valid {
                                return Err(invalid("invalid bundle secret reference"));
                            }
                            let recipient = manifest.age_recipient.as_deref().ok_or_else(|| {
                                invalid("sensitive content requires a workspace age public key")
                            })?;
                            if let Some(earlier) = secret_items.insert(item, blob) {
                                if earlier != blob {
                                    return Err(invalid(
                                        "inconsistent references to the same secret item",
                                    ));
                                }
                            } else {
                                let bytes = blobs
                                    .get(blob)
                                    .ok_or_else(|| invalid(format!("missing blob {blob}")))?;
                                secrets::verify_ciphertext(bytes, recipient)
                                    .map_err(|error| invalid(error.to_string()))?;
                            }
                            used.insert(blob);
                        }
                    }
                }
            }
        }
    }
    for digest in &used {
        if !blobs.contains_key(*digest) {
            return Err(invalid(format!("missing blob {digest}")));
        }
    }
    if used.len() != blobs.len() {
        return Err(invalid("archive contains unreferenced blobs"));
    }
    Ok(())
}

fn parse_manifest(data: &[u8]) -> Result<Manifest, BundleError> {
    #[derive(Deserialize)]
    struct ManifestVersion {
        format_version: u32,
    }

    let version: ManifestVersion = serde_json::from_slice(data)
        .map_err(|error| invalid(format!("cannot parse manifest.json: {error}")))?;
    if !matches!(
        version.format_version,
        FORMAT_VERSION | CAPABILITY_FORMAT_VERSION
    ) {
        return Err(invalid(format!(
            "unsupported manifest format version {}",
            version.format_version
        )));
    }
    let manifest: Manifest = serde_json::from_slice(data)
        .map_err(|error| invalid(format!("cannot parse manifest.json: {error}")))?;
    if manifest.host.is_empty()
        || matches!(manifest.host.as_str(), "." | "..")
        || manifest.host.contains(['/', '\0'])
    {
        return Err(invalid("invalid logical host in manifest.json"));
    }
    if !is_sha256(&manifest.workspace_id) || !is_sha256(&manifest.workspace_fingerprint) {
        return Err(invalid("invalid workspace identity or fingerprint"));
    }
    let mut roots = BTreeSet::new();
    for tree in &manifest.directory_trees {
        if !roots.insert(tree.declaration)
            || !manifest
                .declarations
                .get(tree.declaration)
                .is_some_and(|decl| decl.kind == "directory" && !decl.source.builtin)
            || crate::build::Excludes::new(&tree.exclude).is_err()
        {
            return Err(invalid("invalid recursive directory root in manifest.json"));
        }
    }
    let packages = Declarations::read(&manifest.declarations).map_err(invalid)?;
    validate_boot_packages(manifest.boot_config().map_err(invalid)?, &packages)?;
    let disks = manifest.disks_config().map_err(invalid)?;
    validate_sysusers(&manifest.declarations)?;
    validate_account_sudoers(&manifest.declarations, &packages)?;
    validate_package_configs(&manifest.declarations)?;
    validate_login_scenarios(&manifest.declarations, manifest.target_platform)?;
    let required = required_capabilities(
        &manifest.declarations,
        manifest.age_recipient.is_some(),
        manifest.uses_secret_paths() && manifest.secret_items().next().is_some(),
        disks.as_ref().is_some_and(DisksConfig::uses_directories),
        manifest.target_platform.is_some(),
    );
    let valid = match manifest.format_version {
        FORMAT_VERSION => {
            manifest.required_capabilities.is_empty()
                && required
                    .iter()
                    .all(|capability| capability == PACKAGES_CAPABILITY)
        }
        CAPABILITY_FORMAT_VERSION => {
            !required.is_empty() && manifest.required_capabilities == required
        }
        _ => false,
    };
    if !valid {
        return Err(invalid(format!(
            "unsupported or inconsistent manifest capabilities {:?}",
            manifest.required_capabilities
        )));
    }
    if let Some(user) = &manifest.default_user
        && (user.is_empty()
            || user.contains(['/', '\0'])
            || !manifest
                .required_capabilities
                .iter()
                .any(|capability| capability == PACKAGES_CAPABILITY))
    {
        return Err(invalid("invalid manifest default_user"));
    }
    Ok(manifest)
}

fn archive_error(error: io::Error) -> BundleError {
    invalid(format!("cannot read archive: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_archive_size_and_entry_limits() {
        let manifest = serde_json::to_vec(&Manifest {
            format_version: FORMAT_VERSION,
            host: "lab".into(),
            workspace_id: "0".repeat(64),
            workspace_fingerprint: "0".repeat(64),
            age_recipient: None,
            directory_trees: Vec::new(),
            required_capabilities: Vec::new(),
            target_platform: None,
            default_user: None,
            declarations: Vec::new(),
        })
        .unwrap();
        let mut archive = Builder::new(Vec::new());
        append(&mut archive, "manifest.json", &manifest).unwrap();
        let valid_archive = archive.into_inner().unwrap();
        let valid = zstd::stream::encode_all(valid_archive.as_slice(), 0).unwrap();
        let limits = ReadLimits {
            max_bundle_bytes: valid.len(),
            max_manifest_bytes: manifest.len(),
            max_entries: 1,
            max_uncompressed_bytes: valid_archive.len() as u64,
        };
        assert!(read_verified_with_limits(&valid, &sha256(&valid), limits).is_ok());

        let blob = [0u8; 4096];
        let mut archive = Builder::new(Vec::new());
        append(&mut archive, "manifest.json", &manifest).unwrap();
        append(&mut archive, &format!("blobs/{}", sha256(&blob)), &blob).unwrap();
        let with_blob =
            zstd::stream::encode_all(archive.into_inner().unwrap().as_slice(), 0).unwrap();
        let mut padded = valid_archive;
        padded.resize(padded.len() + 4096, 0);
        let with_tail = zstd::stream::encode_all(padded.as_slice(), 0).unwrap();

        for (bytes, limits, message) in [
            (
                &valid,
                ReadLimits {
                    max_bundle_bytes: valid.len() - 1,
                    ..limits
                },
                "bundle exceeds maximum compressed size",
            ),
            (
                &valid,
                ReadLimits {
                    max_manifest_bytes: manifest.len() - 1,
                    ..limits
                },
                "manifest.json exceeds maximum size",
            ),
            (
                &with_blob,
                ReadLimits {
                    max_entries: 1,
                    ..ReadLimits::DEFAULT
                },
                "archive exceeds maximum entry count",
            ),
            (
                &with_blob,
                ReadLimits {
                    max_uncompressed_bytes: 2048,
                    ..ReadLimits::DEFAULT
                },
                "uncompressed archive exceeds maximum size",
            ),
            (
                &with_tail,
                ReadLimits {
                    max_uncompressed_bytes: limits.max_uncompressed_bytes,
                    ..ReadLimits::DEFAULT
                },
                "uncompressed archive exceeds maximum size",
            ),
        ] {
            let result = read_verified_with_limits(bytes, &sha256(bytes), limits);
            assert!(
                matches!(&result, Err(BundleError::Invalid(actual)) if actual == message),
                "{message}: {result:?}"
            );
        }
    }
}
