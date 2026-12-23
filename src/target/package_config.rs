use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt;

use nix::unistd::{Gid, Group, Uid, User};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::package_config::{Attributes, Baseline};

use super::{Change, DesiredResource, Difference, Issue, PackagePlan, ResourceKind, ResourcePlan};

pub(super) const ATTRIBUTE: &str = "package_config";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Declaration {
    pub package: Option<String>,
    services: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDeclaration {
    package: Option<String>,
    service: Option<ServiceNames>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ServiceNames {
    Single(String),
    Multiple(Vec<String>),
}

impl Declaration {
    pub(super) fn parse(value: &Value) -> Result<Self, super::resolve::AttributeError> {
        let invalid = || {
            "expected a package name or nil and a systemd service name, nonempty list of unique services, or nil".into()
        };
        let Value::Object(values) = value else {
            return Err(invalid());
        };
        if !values.contains_key("package") || !values.contains_key("service") {
            return Err(invalid());
        }
        let declaration: WireDeclaration =
            serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        let mut services = match declaration.service {
            None => Vec::new(),
            Some(ServiceNames::Single(name)) => vec![name],
            Some(ServiceNames::Multiple(names)) if !names.is_empty() => names,
            Some(ServiceNames::Multiple(_)) => return Err(invalid()),
        };
        services.sort_unstable();
        if declaration
            .package
            .as_deref()
            .is_some_and(|name| !crate::packages::valid_name(name))
            || services
                .iter()
                .any(|name| !super::systemd::concrete_service(name))
            || services.windows(2).any(|names| names[0] == names[1])
        {
            return Err(invalid());
        }
        Ok(Self {
            package: declaration.package,
            services,
        })
    }
}

#[derive(Debug)]
pub(crate) struct Plan {
    pub(super) declaration: Declaration,
    pub(super) missing_accounts: Vec<Issue>,
    previous: Option<Baseline>,
    actual: Option<Attributes>,
    capture: Option<Baseline>,
    inherit_owner: bool,
    inherit_group: bool,
    pub(crate) waiting: bool,
    account_deferred: bool,
}

impl Plan {
    pub(super) fn new(declaration: Declaration, missing_accounts: Vec<Issue>) -> Self {
        Self {
            declaration,
            missing_accounts,
            previous: None,
            actual: None,
            capture: None,
            inherit_owner: false,
            inherit_group: false,
            waiting: false,
            account_deferred: false,
        }
    }

    pub(super) fn account_deferred(&mut self) {
        self.account_deferred = true;
    }

    pub(super) fn will_install_package(&self, packages: &PackagePlan) -> bool {
        self.declaration
            .package
            .as_deref()
            .is_some_and(|package| packages.will_install(package))
    }

    pub(crate) fn pending_package(&self) -> Option<&str> {
        self.waiting
            .then_some(self.declaration.package.as_deref())
            .flatten()
    }

    pub(crate) fn new_baseline(&self) -> Option<&Baseline> {
        (!self.waiting).then_some(self.capture.as_ref()).flatten()
    }

    pub(super) fn observe(
        &mut self,
        desired: &mut DesiredResource,
        metadata: Option<&Metadata>,
        previous: Option<&Baseline>,
    ) -> io::Result<()> {
        self.actual = metadata
            .filter(|metadata| metadata.is_file())
            .map(attributes);
        self.previous = previous.cloned();
        self.inherit_owner = desired.uid.is_none()
            && !self
                .missing_accounts
                .iter()
                .any(|issue| issue.attribute == Some("owner"));
        self.inherit_group = desired.gid.is_none()
            && !self
                .missing_accounts
                .iter()
                .any(|issue| issue.attribute == Some("group"));
        if let (None, Some(attrs)) = (previous, self.actual) {
            self.capture = Some(self.capture_baseline(Some(attrs), "file")?);
        }
        self.inherit(desired)
    }

    fn capture_baseline(
        &self,
        attributes: Option<Attributes>,
        source: &str,
    ) -> io::Result<Baseline> {
        let (owner_name, group_name) = if let Some(attrs) = attributes {
            (
                User::from_uid(Uid::from_raw(attrs.uid))?.map(|entry| entry.name),
                Group::from_gid(Gid::from_raw(attrs.gid))?.map(|entry| entry.name),
            )
        } else {
            (None, None)
        };
        Ok(Baseline {
            attributes,
            owner_name,
            group_name,
            package: self.declaration.package.clone(),
            service: (!self.declaration.services.is_empty())
                .then(|| self.declaration.services.join(",")),
            source: source.to_owned(),
        })
    }

    fn baseline(&self) -> Option<&Baseline> {
        self.capture.as_ref().or(self.previous.as_ref())
    }

    pub(super) fn attributes_source(&self) -> Option<&str> {
        self.baseline().map(|baseline| baseline.source.as_str())
    }

    pub(crate) fn mark_verified_package(
        &mut self,
        resource: &mut ResourcePlan,
    ) -> Result<(), Issue> {
        if let Some(capture) = &mut self.capture {
            capture.source = "package".into();
        } else if self
            .baseline()
            .is_none_or(|baseline| baseline.attributes.is_none())
        {
            self.capture = Some(
                self.capture_baseline(self.actual, "package")
                    .map_err(|error| issue(resource, error.to_string()))?,
            );
            self.refresh_inherited_differences(resource)?;
        }
        Ok(())
    }

    fn inherited_owner(&self) -> io::Result<Option<u32>> {
        let Some(baseline) = self.baseline() else {
            return Ok(None);
        };
        if let Some(name) = &baseline.owner_name {
            return Ok(User::from_name(name)?.map(|user| user.uid.as_raw()));
        }
        Ok(baseline.attributes.map(|attrs| attrs.uid))
    }

    fn inherited_group(&self) -> io::Result<Option<u32>> {
        let Some(baseline) = self.baseline() else {
            return Ok(None);
        };
        if let Some(name) = &baseline.group_name {
            return Ok(Group::from_name(name)?.map(|group| group.gid.as_raw()));
        }
        Ok(baseline.attributes.map(|attrs| attrs.gid))
    }

    fn inherit(&self, desired: &mut DesiredResource) -> io::Result<()> {
        if self.inherit_owner {
            desired.uid = self.inherited_owner()?;
        }
        if self.inherit_group {
            desired.gid = self.inherited_group()?;
        }
        desired.mode = desired.mode.or_else(|| {
            self.baseline()
                .and_then(|baseline| baseline.attributes.map(|attrs| attrs.mode))
        });
        Ok(())
    }

    pub(crate) fn check_inherited_identity(&self, resource: &ResourcePlan) -> io::Result<()> {
        if (self.inherit_owner && self.inherited_owner()? != resource.desired.uid)
            || (self.inherit_group && self.inherited_group()? != resource.desired.gid)
        {
            return Err(io::Error::other(
                "inherited package configuration identity changed; rerun dotm plan",
            ));
        }
        Ok(())
    }

    pub(super) fn finalize(
        &mut self,
        resource: &mut ResourcePlan,
        packages: Option<&PackagePlan>,
        installing: bool,
    ) -> Result<(), Issue> {
        self.waiting = packages.is_some_and(|plan| self.will_install_package(plan))
            && (resource.existing.is_none()
                || self.account_deferred
                || !self.missing_accounts.is_empty()
                || (self
                    .baseline()
                    .is_some_and(|baseline| baseline.attributes.is_some())
                    && (resource.desired.uid.is_none() || resource.desired.gid.is_none())));
        if self.waiting {
            return Ok(());
        }
        if resource.existing.is_none() {
            resource.backup_path = None;
            resource.backup_recipient = None;
        }
        if let Some(issue) = self.missing_accounts.pop() {
            return Err(issue);
        }
        if resource.existing != Some(ResourceKind::File)
            && resource.desired.kind.file_contents().is_none()
        {
            return Err(issue(
                resource,
                "creating or replacing a file requires content",
            ));
        }
        let desired = &resource.desired;
        let complete = desired.uid.is_some() && desired.gid.is_some() && desired.mode.is_some();
        if self
            .baseline()
            .is_some_and(|baseline| baseline.attributes.is_some())
        {
            if complete {
                return Ok(());
            }
            return Err(issue(
                resource,
                "an inherited owner or group is unavailable; restore the account or declare its replacement explicitly",
            ));
        }
        if let Some((uid, gid, mode)) = self
            .service_attributes(installing)
            .or_else(|error| if complete { Ok(None) } else { Err(error) })
            .map_err(|error| issue(resource, error.to_string()))?
        {
            self.capture = Some(
                self.capture_baseline(Some(Attributes { uid, gid, mode }), "service")
                    .map_err(|error| issue(resource, error.to_string()))?,
            );
            self.refresh_inherited_differences(resource)?;
            if resource.desired.uid.is_none() || resource.desired.gid.is_none() {
                return Err(issue(
                    resource,
                    "the service identity changed while planning; rerun dotm plan",
                ));
            }
        } else if !complete {
            return Err(issue(
                resource,
                "cannot determine package configuration attributes; declare owner, group and mode for attributes without a baseline",
            ));
        } else if self.previous.is_none() {
            self.capture = Some(
                self.capture_baseline(None, "explicit")
                    .map_err(|error| issue(resource, error.to_string()))?,
            );
        }
        Ok(())
    }

    fn service_attributes(&self, installing: bool) -> io::Result<Option<(u32, u32, u32)>> {
        let mut agreed = None;
        for service in &self.declaration.services {
            let Some(current) = super::packages::service_config_attributes(service, installing)?
            else {
                return Ok(None);
            };
            if agreed.is_some_and(|previous| previous != current) {
                return Ok(None);
            }
            agreed = Some(current);
        }
        Ok(agreed)
    }

    pub(crate) fn observe_bootstrap(
        &mut self,
        resource: &mut ResourcePlan,
        metadata: Option<&Metadata>,
        refreshed: Option<DesiredResource>,
    ) -> Result<(), Issue> {
        if let Some(refreshed) = refreshed {
            resource.desired.uid = refreshed.uid;
            resource.desired.gid = refreshed.gid;
            self.missing_accounts.clear();
            self.inherit_owner = refreshed.uid.is_none();
            self.inherit_group = refreshed.gid.is_none();
        }
        if let Some(metadata) = metadata {
            resource.existing = Some(ResourceKind::File);
            self.actual = Some(attributes(metadata));
            if !self
                .baseline()
                .is_some_and(|baseline| baseline.attributes.is_some())
            {
                self.capture = Some(
                    self.capture_baseline(self.actual, "package")
                        .map_err(|error| issue(resource, error.to_string()))?,
                );
            }
        }
        self.refresh_inherited_differences(resource)?;
        self.finalize(resource, None, false)
    }

    fn refresh_inherited_differences(&self, resource: &mut ResourcePlan) -> Result<(), Issue> {
        let desired = &mut resource.desired;
        let before = [desired.uid, desired.gid, desired.mode];
        self.inherit(desired)
            .map_err(|error| issue(resource, error.to_string()))?;
        let desired = &resource.desired;
        for (attribute, wanted, inherited, actual) in [
            (
                "owner",
                before[0],
                desired.uid,
                self.actual.map(|attrs| attrs.uid),
            ),
            (
                "group",
                before[1],
                desired.gid,
                self.actual.map(|attrs| attrs.gid),
            ),
            (
                "mode",
                before[2],
                desired.mode,
                self.actual.map(|attrs| attrs.mode),
            ),
        ] {
            if wanted.is_none() && inherited != actual {
                resource.diff.push(Difference {
                    attribute,
                    before: json!(actual),
                    after: json!(inherited),
                });
                if resource.existing.is_some() {
                    resource.change = Change::Update;
                }
            }
        }
        Ok(())
    }
}

fn attributes(metadata: &Metadata) -> Attributes {
    Attributes {
        uid: metadata.uid(),
        gid: metadata.gid(),
        mode: metadata.mode() & 0o7777,
    }
}

pub(crate) fn issue(resource: &ResourcePlan, message: impl Into<String>) -> Issue {
    let mut issue = Issue::at(&resource.desired.path, ATTRIBUTE, message);
    issue.sources = resource.desired.sources[ATTRIBUTE].clone();
    issue
}
