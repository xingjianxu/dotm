use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::bundle::VerifiedBundle;
use crate::config;
use crate::state::{ApplyLock, ApplyStore, StatePaths};
use crate::target::{self, Issue, Plan, ResourcePlan};

mod files;

pub struct PreparedApply<'a> {
    plan: Plan,
    pub will_bind: bool,
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    lock: ApplyLock,
}

#[derive(Debug)]
pub struct ApplyOutcome {
    pub plan: Plan,
    pub exit_code: u8,
    pub completed: usize,
    pub backups: BTreeMap<PathBuf, PathBuf>,
}

/// Prepare an application from verified bytes. The lock remains held through execution
/// or is released when the caller drops the preparation, including before a privilege change.
pub fn prepare<'a>(
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    machine_path: &Path,
) -> Result<PreparedApply<'a>, (u8, Issue)> {
    let lock = state.lock_apply().map_err(|error| {
        let code = if error.kind() == io::ErrorKind::PermissionDenied {
            3
        } else {
            1
        };
        (code, Issue::message(error.to_string()))
    })?;
    let machine = config::load_machine(machine_path).map_err(config_error)?;
    let binding = state
        .read_apply_binding(&lock)
        .map_err(|error| config_error(config::Error::State(error)))?;
    config::check_target_host(
        &bundle.manifest.host,
        machine.host.as_deref(),
        binding.as_deref(),
    )
    .map_err(config_error)?;
    let managed = state.read_managed_resources();
    let managed_known = managed.is_ok();
    let mut plan = target::plan(bundle, managed.as_ref().ok());
    if let Err(error) = managed {
        plan.incomplete_reasons.push(Issue::message(format!(
            "cannot read managed resources: {error}"
        )));
    }
    if plan.errors.is_empty()
        && managed_known
        && let Err((code, issue)) = files::preflight(&plan.resources)
    {
        if code == 4 {
            plan.errors.push(issue);
        } else {
            plan.incomplete_reasons.push(issue);
        }
    }
    if plan.errors.is_empty()
        && plan.incomplete_reasons.is_empty()
        && let Err(error) = state.check_apply_writable()
    {
        plan.incomplete_reasons.push(Issue::message(format!(
            "cannot write state at {}: {error}",
            state.database.display()
        )));
    }
    let will_bind =
        binding.is_none() && plan.errors.is_empty() && plan.incomplete_reasons.is_empty();
    Ok(PreparedApply {
        plan,
        will_bind,
        bundle,
        state,
        lock,
    })
}

impl PreparedApply<'_> {
    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn exit_code(&self) -> u8 {
        if !self.plan.errors.is_empty() {
            4
        } else if !self.plan.incomplete_reasons.is_empty() {
            3
        } else {
            0
        }
    }

    pub fn execute(mut self) -> ApplyOutcome {
        let mut exit_code = self.exit_code();
        let mut completed = 0;
        let mut backups = BTreeMap::new();
        if exit_code == 0
            && let Err(issue) = self.run(&mut completed, &mut backups)
        {
            self.plan.errors.push(issue);
            exit_code = 1;
        }
        ApplyOutcome {
            plan: self.plan,
            exit_code,
            completed,
            backups,
        }
    }

    fn run(
        &self,
        completed: &mut usize,
        backups: &mut BTreeMap<PathBuf, PathBuf>,
    ) -> Result<(), Issue> {
        let state_error = |error: crate::state::ReadBindingError| Issue::message(error.to_string());
        let mut store = ApplyStore::open(self.state, &self.lock).map_err(state_error)?;
        let run = store.start(self.bundle).map_err(state_error)?;
        let declared = self
            .plan
            .resources
            .iter()
            .map(|resource| resource.desired.path.clone())
            .collect();
        for resource in &self.plan.resources {
            let result = files::execute(resource, &declared, |path| {
                backups.insert(resource.desired.path.clone(), path);
            })
            .map_err(|error| resource_error(resource, error))
            .and_then(|()| {
                store
                    .record_completed(run, resource)
                    .map_err(|error| resource_error(resource, error))
            });
            if let Err(issue) = result {
                return Err(record_failure(&mut store, run, Some(resource), issue));
            }
            *completed += 1;
        }
        store
            .record_success(run)
            .map_err(|error| record_failure(&mut store, run, None, state_error(error)))
    }
}

fn config_error(error: config::Error) -> (u8, Issue) {
    (error.exit_code(), Issue::message(error.to_string()))
}

fn resource_error(resource: &ResourcePlan, error: impl std::fmt::Display) -> Issue {
    Issue {
        path: Some(resource.desired.path.clone()),
        attribute: None,
        message: error.to_string(),
        sources: Vec::new(),
    }
}

fn record_failure(
    store: &mut ApplyStore<'_>,
    run: i64,
    resource: Option<&ResourcePlan>,
    mut issue: Issue,
) -> Issue {
    if let Err(error) = store.record_failed(run, resource, &issue.message) {
        issue
            .message
            .push_str(&format!("; cannot record application failure: {error}"));
    }
    issue
}
