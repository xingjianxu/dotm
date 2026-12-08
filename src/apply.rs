use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::bundle::VerifiedBundle;
use crate::config;
use crate::state::{ApplyLock, ApplyStore, StatePaths};
use crate::target::accounts::AccountResult;
use crate::target::{self, Issue, Plan, ResourcePlan};

mod accounts;
mod files;

pub struct PreparedApply<'a> {
    plan: Plan,
    pub will_bind: bool,
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    lock: Option<ApplyLock>,
}

#[derive(Debug)]
pub struct PreflightError {
    pub code: u8,
    pub issue: Issue,
    pub permission_denied: bool,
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
) -> Result<PreparedApply<'a>, PreflightError> {
    let (lock, lock_issue) = match state.lock_apply() {
        Ok(lock) => (Some(lock), None),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            // Still detect known conflicts before the caller considers privilege.
            (None, Some(Issue::message(error.to_string())))
        }
        Err(error) => {
            return Err(PreflightError {
                code: 1,
                issue: Issue::message(error.to_string()),
                permission_denied: false,
            });
        }
    };
    let machine = config::load_machine(machine_path).map_err(config_error)?;
    let binding = match &lock {
        Some(lock) => state.read_apply_binding(lock),
        None => state.read_binding(),
    }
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
        plan.incomplete(
            Issue::message(format!("cannot read managed resources: {error}")),
            error.permission_denied(),
        );
    }
    if plan.errors.is_empty() && managed_known {
        accounts::preflight(&mut plan);
        if let Err((code, issue, permission_denied)) = files::preflight(&plan.resources) {
            if code == 4 {
                plan.errors.push(issue);
            } else {
                plan.incomplete(issue, permission_denied);
            }
        }
    }
    if plan.errors.is_empty()
        && let Err(error) = state.check_apply_writable()
    {
        plan.incomplete(
            Issue::message(format!(
                "cannot write state at {}: {error}",
                state.database.display()
            )),
            error.kind() == io::ErrorKind::PermissionDenied,
        );
    }
    if let Some(issue) = lock_issue {
        plan.incomplete(issue, true);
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

    pub fn needs_privilege(&self) -> bool {
        self.plan.needs_privilege()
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
        &mut self,
        completed: &mut usize,
        backups: &mut BTreeMap<PathBuf, PathBuf>,
    ) -> Result<(), Issue> {
        let state_error = |error: crate::state::ReadBindingError| Issue::message(error.to_string());
        let mut store = ApplyStore::open(
            self.state,
            self.lock
                .as_ref()
                .expect("write preflight held the host lock"),
        )
        .map_err(state_error)?;
        let run = store.start(self.bundle).map_err(state_error)?;
        if self.plan.accounts.iter().any(|account| account.create) {
            for account in self
                .plan
                .accounts
                .iter_mut()
                .filter(|account| account.create)
            {
                let result = accounts::create(account);
                account.creation_result = Some(if result.is_ok() {
                    AccountResult::Completed
                } else {
                    AccountResult::Failed
                });
                let recorded =
                    store.record_account(run, &account.name, "create", result.as_ref().err());
                account.user =
                    Some(result.map_err(|issue| record_failure(&mut store, run, None, issue))?);
                recorded
                    .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
            }
            let managed = self
                .state
                .read_managed_resources()
                .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
            let refreshed = target::plan(self.bundle, Some(&managed));
            self.plan.resources = refreshed.resources;
            self.plan.deferred_resources = refreshed.deferred_resources;
            if let Some(issue) = refreshed
                .errors
                .into_iter()
                .chain(refreshed.incomplete_reasons)
                .next()
            {
                return Err(record_failure(&mut store, run, None, issue));
            }
            if !self.plan.deferred_resources.is_empty()
                || refreshed.accounts.iter().any(|account| account.create)
            {
                return Err(record_failure(
                    &mut store,
                    run,
                    None,
                    Issue::message(
                        "account database changed while resolving resources after account creation",
                    ),
                ));
            }
            if let Err((_, issue, _)) = files::preflight(&self.plan.resources) {
                return Err(record_failure(&mut store, run, None, issue));
            }
            // Preserve the results of the original creation operations while using the
            // newly resolved identities and linger states for the remaining work.
            for account in &mut self.plan.accounts {
                if let Some(current) = refreshed
                    .accounts
                    .iter()
                    .find(|current| current.name == account.name)
                {
                    account.user = current.user.clone();
                    if let (Some(linger), Some(current)) = (&mut account.linger, &current.linger) {
                        linger.before = current.before;
                    }
                }
            }
        }
        for account in &mut self.plan.accounts {
            let Some(linger) = account
                .linger
                .as_mut()
                .filter(|linger| linger.needs_change())
            else {
                continue;
            };
            let user = account
                .user
                .as_ref()
                .expect("account resolved before changing linger");
            let result = accounts::set_linger(user, linger);
            linger.result = Some(if result.is_ok() {
                AccountResult::Completed
            } else {
                AccountResult::Failed
            });
            let recorded =
                store.record_account(run, &account.name, "linger", result.as_ref().err());
            result.map_err(|issue| record_failure(&mut store, run, None, issue))?;
            recorded.map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
        }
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

fn config_error(error: config::Error) -> PreflightError {
    PreflightError {
        code: error.exit_code(),
        issue: Issue::message(error.to_string()),
        permission_denied: matches!(&error, config::Error::State(error) if error.permission_denied()),
    }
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
