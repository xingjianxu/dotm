use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

use nix::unistd::{Uid, User};
use serde::Serialize;

use crate::build::Declaration;
use crate::bundle::{BlobContent, VerifiedBundle};

use super::resolve::{attributes, invalid, select, source};
use super::{Issue, Plan, Source, TargetUser};

#[derive(Debug, Serialize)]
pub struct AccountPlan {
    pub name: String,
    pub create: bool,
    pub user: Option<TargetUser>,
    pub linger: Option<LingerPlan>,
    pub sources: Vec<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creation_result: Option<AccountResult>,
}

#[derive(Debug, Serialize)]
pub struct LingerPlan {
    pub before: Option<bool>,
    pub after: bool,
    pub sources: Vec<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<AccountResult>,
}

impl LingerPlan {
    pub(crate) fn needs_change(&self) -> bool {
        match self.before {
            Some(before) => before != self.after,
            None => self.after,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountResult {
    Completed,
    Failed,
}

#[derive(Debug, Serialize)]
pub struct DeferredResource {
    pub account: String,
    pub path: PathBuf,
    pub attribute: &'static str,
    pub sources: Vec<Source>,
}

impl TargetUser {
    pub(crate) fn lookup(name: &str) -> io::Result<Option<Self>> {
        User::from_name(name)
            .map(|entry| {
                entry.map(|user| Self {
                    name: user.name,
                    home: user.dir,
                    uid: user.uid.as_raw(),
                    gid: user.gid.as_raw(),
                })
            })
            .map_err(Into::into)
    }
}

// Use the same escaped name and persistent marker as logind. A user without
// a session may have no login1 user object, including right after disabling linger.
pub(crate) fn linger_enabled(user: &TargetUser) -> io::Result<bool> {
    // login1's SetUserLinger takes a UID and looks up its canonical passwd name.
    let canonical = User::from_uid(Uid::from_raw(user.uid))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "account UID disappeared"))?;
    let name = &canonical.name;
    if !matches!(
        Path::new(name).components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    ) || name.contains('/')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid canonical account name",
        ));
    }
    let mut escaped = String::new();
    for byte in name.bytes() {
        escaped.push_str(match byte {
            7 => "\\a",
            8 => "\\b",
            b'\t' => "\\t",
            b'\n' => "\\n",
            11 => "\\v",
            12 => "\\f",
            b'\r' => "\\r",
            b'\\' => "\\\\",
            b'"' => "\\\"",
            b'\'' => "\\'",
            32..=126 => {
                escaped.push(char::from(byte));
                continue;
            }
            _ => {
                use std::fmt::Write;
                write!(escaped, "\\x{byte:02x}").expect("formatting into a string");
                continue;
            }
        });
    }
    Path::new("/var/lib/systemd/linger")
        .join(escaped)
        .try_exists()
}

pub(super) fn plan(bundle: &VerifiedBundle, report: &mut Plan) {
    let mut by_account = BTreeMap::<_, (Option<TargetUser>, Vec<&Declaration<BlobContent>>)>::new();
    for declaration in &bundle.manifest.declarations {
        if declaration.kind != "ensure_user" {
            continue;
        }
        let [argument] = declaration.arguments.as_slice() else {
            invalid(
                report,
                declaration,
                None,
                "ensure_user",
                "expected one account name",
            );
            continue;
        };
        let Some(name) = argument
            .as_str()
            .filter(|name| !name.is_empty() && !name.contains('\0'))
        else {
            invalid(
                report,
                declaration,
                None,
                "ensure_user",
                "expected a valid account name",
            );
            continue;
        };
        for attribute in declaration
            .attributes
            .keys()
            .filter(|attribute| *attribute != "linger")
        {
            invalid(
                report,
                declaration,
                None,
                "ensure_user",
                format!("unsupported account {name:?} attribute {attribute:?}"),
            );
        }
        match TargetUser::lookup(name) {
            Ok(user) => {
                // An NSS alias with the same UID is the same login1 object.
                let key = user.as_ref().map_or_else(
                    || (None, name.to_owned()),
                    |user| (Some(user.uid), String::new()),
                );
                by_account
                    .entry(key)
                    .or_insert_with(|| (user, Vec::new()))
                    .1
                    .push(declaration);
            }
            Err(error) => report.incomplete(
                account_issue(
                    name,
                    "ensure_user",
                    format!("cannot read account database: {error}"),
                    vec![source(declaration, None)],
                ),
                error.kind() == io::ErrorKind::PermissionDenied,
            ),
        }
    }
    for ((_, missing_name), (user, declarations)) in by_account {
        let name = user.as_ref().map_or(missing_name, |user| user.name.clone());
        let before_errors = report.errors.len();
        let values = attributes(
            &declarations,
            Path::new(&name),
            "linger",
            |value| {
                value
                    .as_bool()
                    .ok_or("expected a boolean linger value".into())
            },
            report,
        );
        let mut selected_sources = BTreeMap::new();
        let linger = select(
            &values,
            Path::new(&name),
            "linger",
            &mut selected_sources,
            report,
        )
        .copied();
        let sources: Vec<_> = declarations
            .iter()
            .map(|declaration| source(declaration, None))
            .collect();
        if report.errors.len() != before_errors {
            continue;
        }
        if user.is_none() && !valid_new_name(&name) {
            report.errors.push(account_issue(
                &name,
                "ensure_user",
                "invalid local account name",
                sources,
            ));
            continue;
        }
        let linger = if let Some(after) = linger {
            let sources = selected_sources
                .remove("linger")
                .expect("selected attribute has sources");
            let before = match user.as_ref().map(linger_enabled).transpose() {
                Ok(before) => before,
                Err(error) => {
                    report.incomplete(
                        account_issue(
                            &name,
                            "linger",
                            format!("cannot read linger: {error}"),
                            sources,
                        ),
                        error.kind() == io::ErrorKind::PermissionDenied,
                    );
                    continue;
                }
            };
            Some(LingerPlan {
                before,
                after,
                sources,
                result: None,
            })
        } else {
            None
        };
        report.accounts.push(AccountPlan {
            name,
            create: user.is_none(),
            user,
            linger,
            sources,
            creation_result: None,
        });
    }
}

pub(crate) fn account_issue(
    name: &str,
    attribute: &'static str,
    message: impl std::fmt::Display,
    sources: Vec<Source>,
) -> Issue {
    Issue {
        path: None,
        attribute: Some(attribute),
        message: format!("account {name:?}: {message}"),
        sources,
    }
}

fn valid_new_name(name: &str) -> bool {
    let base = name.strip_suffix('$').unwrap_or(name);
    !base.is_empty()
        && !matches!(base, "." | "..")
        && !name.starts_with('-')
        && !name.bytes().all(|byte| byte.is_ascii_digit())
        && name.len() < 256
        && base
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}
