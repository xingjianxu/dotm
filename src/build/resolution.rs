use serde::{Deserialize, Serialize};

use crate::bundle::TargetPlatform;

use super::relative_path;

/// Public view of the choices made by the host adapter. Keep only identifiers
/// and source positions here because the report can be cached and printed.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Resolution {
    pub(crate) dsl: u32,
    pub(crate) platform: TargetPlatform,
    selections: Vec<Selection>,
    #[serde(default)]
    overrides: Vec<Override>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Selection {
    capability: String,
    scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    name: String,
    implementation: String,
    reason: Reason,
    sources: Vec<Position>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Override {
    implementation: String,
    scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    key: String,
    sources: Vec<Position>,
    #[serde(default)]
    withdrawn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
struct Position {
    path: String,
    line: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    System,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Default,
    Explicit,
    Dependency,
}

impl Resolution {
    pub(crate) fn normalize(&mut self) -> Result<(), &'static str> {
        if self.dsl != 2 {
            return Err("invalid DSL version in the resolution report");
        }
        for selection in &mut self.selections {
            normalize_sources(
                selection.scope,
                selection.user.as_deref(),
                &mut selection.sources,
            )?;
        }
        self.selections
            .sort_by(|left, right| left.order().cmp(&right.order()));
        for entry in &mut self.overrides {
            normalize_sources(entry.scope, entry.user.as_deref(), &mut entry.sources)?;
        }
        self.overrides
            .sort_by(|left, right| left.order().cmp(&right.order()));
        Ok(())
    }
}

fn normalize_sources(
    scope: Scope,
    user: Option<&str>,
    sources: &mut [Position],
) -> Result<(), &'static str> {
    if (scope == Scope::User) != user.is_some() {
        return Err("inconsistent scope in the resolution report");
    }
    if sources
        .iter()
        .any(|source| source.line == 0 || !relative_path(&source.path))
    {
        return Err("invalid source position in the resolution report");
    }
    sources.sort();
    Ok(())
}

impl Selection {
    fn order(&self) -> (&str, Scope, Option<&str>, &str, &str, Reason, &[Position]) {
        (
            &self.capability,
            self.scope,
            self.user.as_deref(),
            &self.name,
            &self.implementation,
            self.reason,
            &self.sources,
        )
    }
}

impl Override {
    fn order(&self) -> (&str, Scope, Option<&str>, &str, bool, &[Position]) {
        (
            &self.implementation,
            self.scope,
            self.user.as_deref(),
            &self.key,
            self.withdrawn,
            &self.sources,
        )
    }
}
