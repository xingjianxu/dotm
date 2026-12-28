use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use crate::bundle::VerifiedBundle;
use crate::config;
use crate::state::{ApplyLock, ApplyStore, GeneratedPublication, StatePaths};
use crate::target::accounts::AccountResult;
use crate::target::withdrawal::{self, Candidate, Decision, Decisions, Resolution};
use crate::target::{self, Issue, Plan, ResourceKind, ResourcePlan, account_sudoers, sysusers};

mod accounts;
mod actions;
mod files;

pub(crate) use files::{create_disk_directory, set_directory_attributes};
pub(crate) mod installation;
pub use installation::InstallContext;
mod login_shells;
pub(crate) mod originals;

pub struct PreparedApply<'a> {
    plan: Plan,
    pub will_bind: bool,
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    key: target::sensitive::TargetKey,
    lock: Option<ApplyLock>,
    action_executable: Option<PathBuf>,
    install_id: Option<&'a str>,
}

#[derive(Debug)]
pub struct PreflightError {
    pub code: u8,
    pub issue: Issue,
    pub permission_denied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceResult {
    Completed,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResourceStage {
    PacmanConfig,
    ParuConfig,
    Sysusers,
    Ordinary,
    Boot,
    RetiredUnitValues,
}

#[derive(Debug)]
pub struct ApplyOutcome {
    pub plan: Plan,
    pub exit_code: u8,
    pub completed: usize,
    pub results: BTreeMap<PathBuf, ResourceResult>,
    pub backups: BTreeMap<PathBuf, PathBuf>,
    pub withdrawals: BTreeMap<PathBuf, Resolution>,
}

/// Prepare an application from verified bytes. The lock remains held through execution
/// or is released when the caller drops the preparation, including before a privilege change.
pub fn prepare<'a>(
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    machine_path: &Path,
) -> Result<PreparedApply<'a>, PreflightError> {
    prepare_with_decisions(bundle, state, machine_path, None)
}

pub fn prepare_with_decisions<'a>(
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    machine_path: &Path,
    decisions: Option<&Decisions>,
) -> Result<PreparedApply<'a>, PreflightError> {
    prepare_with_key(
        bundle,
        state,
        machine_path,
        decisions,
        target::sensitive::TargetKey::default(),
        None,
    )
}

#[cfg(test)]
pub(crate) fn prepare_with_identity<'a>(
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    machine_path: &Path,
    path: &Path,
) -> Result<PreparedApply<'a>, PreflightError> {
    prepare_with_key(
        bundle,
        state,
        machine_path,
        None,
        target::sensitive::TargetKey::from_path(path),
        None,
    )
}

pub fn prepare_install<'a>(
    _context: &InstallContext,
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    machine_path: &Path,
    install_id: &'a str,
) -> Result<PreparedApply<'a>, PreflightError> {
    if !crate::transport::valid_install_id(install_id) {
        return Err(PreflightError {
            code: 4,
            issue: Issue::message("invalid install_id"),
            permission_denied: false,
        });
    }
    prepare_with_key(
        bundle,
        state,
        machine_path,
        None,
        target::sensitive::TargetKey::default(),
        Some(install_id),
    )
}

fn prepare_with_key<'a>(
    bundle: &'a VerifiedBundle,
    state: &'a StatePaths,
    machine_path: &Path,
    decisions: Option<&Decisions>,
    key: target::sensitive::TargetKey,
    install_id: Option<&'a str>,
) -> Result<PreparedApply<'a>, PreflightError> {
    if decisions.is_some_and(|decisions| decisions.bundle_sha256() != bundle.sha256()) {
        return Err(PreflightError {
            code: 4,
            issue: Issue::message("deletion decisions belong to a different bundle"),
            permission_denied: false,
        });
    }
    // Reject a mismatched platform before creating a lock. Recheck under the
    // lock before recovery or any writes to target state.
    check_platform(bundle)?;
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
    if install_id.is_some() && lock.is_none() {
        return Err(PreflightError {
            code: 3,
            issue: lock_issue.expect("a failed lock reports an issue"),
            permission_denied: true,
        });
    }
    if lock.is_some() {
        check_platform(bundle)?;
    }
    let installing = install_id.is_some();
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
    let mut prior_groups = None;
    if let Some(id) = install_id
        && let Some(session) = state
            .read_install_session(id)
            .map_err(|error| config_error(config::Error::State(error)))?
    {
        if session.bundle_sha256 != bundle.sha256() {
            return Err(PreflightError {
                code: 4,
                issue: Issue::message("install_id belongs to a different bundle"),
                permission_denied: false,
            });
        }
        prior_groups = session.groups;
    }
    let mut managed = match &lock {
        Some(lock) => state.read_apply_managed_snapshot(lock),
        None => state.read_managed_snapshot(),
    };
    if let Some(lock) = &lock
        && managed.as_ref().is_ok_and(|snapshot| {
            !snapshot.deletion_intents.is_empty() || snapshot.original_operations
        })
    {
        if installing
            && managed
                .as_ref()
                .is_ok_and(|snapshot| snapshot.has_ordinary_deletions)
        {
            return Err(PreflightError {
                code: 4,
                issue: Issue::message(
                    "installation cannot continue an outstanding ordinary deletion",
                ),
                permission_denied: false,
            });
        }
        let recovery_error = |error: io::Error| {
            let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
            PreflightError {
                code: if permission_denied { 3 } else { 1 },
                issue: Issue::message(error.to_string()),
                permission_denied,
            }
        };
        state.check_apply_writable().map_err(recovery_error)?;
        let mut store = ApplyStore::open(state, lock)
            .map_err(|error| config_error(config::Error::State(error)))?;
        files::recover_withdrawals(&mut store).map_err(recovery_error)?;
        originals::recover(&mut store, &key).map_err(recovery_error)?;
        managed = state.read_managed_snapshot();
    }
    let managed_known = managed.is_ok();
    let mut plan =
        target::plan_with_snapshot_and_key(bundle, managed.as_ref().ok(), &key, installing);
    if installing {
        target::packages::plan_install(bundle, &mut plan, prior_groups);
    } else {
        target::packages::plan(bundle, &machine, &mut plan, true);
    }
    plan.finalize_package_configs(true);
    if plan.packages.is_empty() {
        target::accounts::validate_groups(&mut plan);
        target::login_shells::validate_paths(&mut plan);
    }
    if let Err(error) = managed {
        plan.incomplete(
            Issue::message(format!("cannot read managed resources: {error}")),
            error.permission_denied(),
        );
    }
    if plan.errors.is_empty() && managed_known {
        accounts::preflight(&mut plan);
        login_shells::preflight(&mut plan);
        actions::preflight(&mut plan, decisions);
        check_automatic_withdrawals(&mut plan);
        check_unit_permissions(&mut plan);
        check_disk_directory_permissions(&mut plan);
        if let Err((code, issue, permission_denied)) = files::preflight(&plan.resources) {
            if code == 4 {
                plan.errors.push(issue);
            } else {
                plan.incomplete(issue, permission_denied);
            }
        }
    }
    let permission_issue = decisions.and_then(|decisions| {
        plan.delete_candidates.iter().find_map(|candidate| {
            let entry = decisions.get(&candidate.path)?;
            if matches!(entry.action, Decision::Delete | Decision::Restore)
                && entry.fingerprint == candidate.fingerprint_for(entry.action)
            {
                let error = files::check_withdrawal_access(candidate).err()?;
                if error.kind() == io::ErrorKind::PermissionDenied {
                    return Some(withdrawal_issue(&candidate.path, error));
                }
            }
            None
        })
    });
    if let Some(issue) = permission_issue {
        plan.incomplete(issue, true);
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
        key,
        lock,
        action_executable: None,
        install_id,
    })
}

fn check_platform(bundle: &VerifiedBundle) -> Result<(), PreflightError> {
    bundle.check_target_platform().map_err(|error| {
        let permission_denied = error.kind() == io::ErrorKind::PermissionDenied;
        PreflightError {
            code: if permission_denied { 3 } else { 4 },
            issue: Issue::message(error.to_string()),
            permission_denied,
        }
    })
}

impl PreparedApply<'_> {
    pub fn with_action_executable(mut self, executable: PathBuf) -> Self {
        self.action_executable = Some(executable);
        self
    }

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

    pub fn execute(self) -> ApplyOutcome {
        self.execute_with_options(None, None)
    }

    pub fn execute_with_decisions(self, decisions: &Decisions) -> ApplyOutcome {
        self.execute_with_options(Some(decisions), None)
    }

    pub fn execute_with_options(
        mut self,
        decisions: Option<&Decisions>,
        remount: Option<&target::RemountPolicy>,
    ) -> ApplyOutcome {
        let mut exit_code = self.exit_code();
        if decisions.is_some_and(|decisions| decisions.bundle_sha256() != self.bundle.sha256()) {
            self.plan.errors.push(Issue::message(
                "deletion decisions belong to a different bundle",
            ));
            exit_code = 4;
        }
        if exit_code == 0 && decisions.is_some() {
            actions::preflight(&mut self.plan, decisions);
            exit_code = self.exit_code();
        }
        let mut results = BTreeMap::new();
        let mut backups = BTreeMap::new();
        let mut withdrawals = BTreeMap::new();
        if exit_code == 0
            && let Err(issue) = self.run(
                decisions,
                remount,
                &mut results,
                &mut backups,
                &mut withdrawals,
            )
        {
            self.plan.errors.push(issue);
            exit_code = 1;
        }
        for account in &mut self.plan.accounts {
            account.password_material = None;
        }
        ApplyOutcome {
            plan: self.plan,
            exit_code,
            completed: results
                .values()
                .filter(|&&v| v == ResourceResult::Completed)
                .count(),
            results,
            backups,
            withdrawals,
        }
    }

    fn run(
        &mut self,
        decisions: Option<&Decisions>,
        remount: Option<&target::RemountPolicy>,
        results: &mut BTreeMap<PathBuf, ResourceResult>,
        backups: &mut BTreeMap<PathBuf, PathBuf>,
        withdrawals: &mut BTreeMap<PathBuf, Resolution>,
    ) -> Result<(), Issue> {
        let installing = self.install_id.is_some();
        if !installing {
            for unit in &self.plan.systemd_units {
                unit.check_start_conflicts()
                    .map_err(|error| unit.issue("refuse_if_active", error))?;
            }
        }
        let state_error = |error: crate::state::ReadBindingError| Issue::message(error.to_string());
        let mut store = ApplyStore::open(
            self.state,
            self.lock
                .as_ref()
                .expect("write preflight held the host lock"),
        )
        .map_err(state_error)?;
        if !installing {
            store.recover_disks().map_err(disks_issue)?;
        }
        let install = self.install_id.map(|id| {
            let groups = self
                .plan
                .packages
                .preinstalled_groups
                .as_ref()
                .expect("installation preflight resolved package groups");
            (id, groups)
        });
        let run = store.start(self.bundle, install).map_err(state_error)?;
        if let Some(boot) = &self.plan.boot {
            boot.verify(installing, false)
                .map_err(|issue| record_failure(&mut store, run, None, issue))?;
        }
        let mut package_observations = BTreeMap::new();
        let mut refresh = false;
        if !installing {
            if self.plan.packages.bootstraps_paru() {
                store
                    .recover_action_writes(
                        &self.plan.actions,
                        Some(&self.plan.package_config_files),
                    )
                    .and_then(|()| {
                        store.register_early_watches(
                            run,
                            &self.plan.actions,
                            &self.plan.deferred_early_watches,
                            &self.plan.package_config_files,
                        )
                    })
                    .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
                self.apply_resources(
                    &mut store,
                    run,
                    results,
                    backups,
                    ResourceStage::PacmanConfig,
                )?;

                let resource_index = |path| {
                    self.plan
                        .resources
                        .iter()
                        .position(|resource| resource.desired.path == Path::new(path))
                        .expect("paru bootstrap has both configuration resources")
                };
                let paru_index = resource_index(target::packages::PARU_CONF);
                let pacman = &self.plan.resources[resource_index(target::packages::PACMAN_CONF)];
                let paru = &self.plan.resources[paru_index];
                target::packages::install_archlinuxcn(
                    &self.plan.packages,
                    |config| {
                        actions::run_validation(
                            pacman
                                .desired
                                .validate
                                .as_deref()
                                .expect("pacman source has a validator"),
                            config,
                            None,
                            ResourceKind::File,
                            None,
                            false,
                            false,
                        )
                    },
                    || {
                        if paru.existing.is_none() {
                            files::require_missing_paru_config(paru)?;
                        }
                        Ok(())
                    },
                )
                .map_err(|issue| record_failure(&mut store, run, None, issue))?;
                let paru = &mut self.plan.resources[paru_index];
                let metadata = if paru.existing.is_none() {
                    files::observe_package_paru_config(paru).map_err(|error| {
                        record_failure(&mut store, run, None, resource_error(paru, error))
                    })?
                } else {
                    None
                };
                if let Some(config) = self.plan.package_configs.get_mut(&paru.desired.path)
                    && config.waiting
                {
                    let resolved = target::resolve_bootstrap_package_config(
                        self.bundle,
                        &self.key,
                        &paru.desired.path,
                    )
                    .map_err(|issue| record_failure(&mut store, run, None, issue))?;
                    config
                        .observe_bootstrap(paru, metadata.as_ref(), Some(resolved))
                        .map_err(|issue| record_failure(&mut store, run, None, issue))?;
                }
                self.apply_resources(&mut store, run, results, backups, ResourceStage::ParuConfig)?;
            }
            let pending = self.plan.resources.iter().filter_map(|resource| {
                let package = self
                    .plan
                    .package_configs
                    .get(&resource.desired.path)?
                    .pending_package()?;
                Some((resource, package))
            });
            for (resource, _) in pending.clone() {
                files::check_package_config_snapshot(resource).map_err(|error| {
                    record_failure(&mut store, run, None, resource_error(resource, error))
                })?;
            }
            let installed = target::packages::install(&self.plan.packages)
                .map_err(|issue| record_failure(&mut store, run, None, issue))?;
            for (resource, package) in pending {
                refresh = true;
                if resource.existing.is_none() {
                    let path = &resource.desired.path;
                    let observation = files::observe_new_package_config(
                        path,
                        installed.contains(package).then_some(package),
                    )
                    .map_err(|error| {
                        record_failure(&mut store, run, None, resource_error(resource, error))
                    })?;
                    package_observations.insert(path.clone(), observation);
                }
            }
        }
        target::accounts::validate_groups(&mut self.plan);
        if let Some(issue) = self
            .plan
            .errors
            .pop()
            .or_else(|| self.plan.incomplete_reasons.pop())
        {
            return Err(record_failure(&mut store, run, None, issue));
        }
        if !self.plan.sysuser_files.is_empty() {
            for account in &mut self.plan.accounts {
                let Some(sysuser) = &account.sysuser else {
                    continue;
                };
                let recover_group =
                    sysuser.recover_group && sysusers::config_matches(&account.name);
                let identity =
                    sysusers::inspect(&account.name, recover_group).map_err(|error| {
                        let issue = account.issue("systemd_sysuser", error);
                        record_failure(&mut store, run, None, issue)
                    })?;
                refresh |= account.user != identity.user;
                account.set_sysuser_identity(identity, recover_group);
            }
            if !installing {
                store
                    .recover_action_writes(&self.plan.actions, Some(&self.plan.sysuser_files))
                    .and_then(|()| {
                        store.register_early_watches(
                            run,
                            &self.plan.actions,
                            &self.plan.deferred_early_watches,
                            &self.plan.sysuser_files,
                        )
                    })
                    .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
            }
            self.apply_resources(&mut store, run, results, backups, ResourceStage::Sysusers)?;
            for account in &mut self.plan.accounts {
                if account.sysuser.is_some() && account.create {
                    let result = accounts::create_sysuser(account, store.apply_lock());
                    create_account(&mut store, run, account, result)?;
                    refresh = true;
                }
            }
            target::accounts::validate_groups(&mut self.plan);
            if let Some(issue) = self
                .plan
                .errors
                .pop()
                .or_else(|| self.plan.incomplete_reasons.pop())
            {
                return Err(record_failure(&mut store, run, None, issue));
            }
        }
        for account in self
            .plan
            .accounts
            .iter_mut()
            .filter(|account| account.create && account.sysuser.is_none())
        {
            let result = accounts::create(account, store.apply_lock());
            create_account(&mut store, run, account, result)?;
            refresh = true;
        }
        for account in self.plan.accounts.iter_mut().filter(|account| {
            account.needs_update() || (account.create && account.has_managed_attributes)
        }) {
            let result = accounts::sync(account, store.apply_lock());
            let recorded = if account.needs_update() || !matches!(&result, Ok((_, false))) {
                account.update_result = Some(if result.is_ok() {
                    AccountResult::Completed
                } else {
                    AccountResult::Failed
                });
                store.record_account(run, &account.name, "update", result.as_ref().err())
            } else {
                Ok(())
            };
            let (user, _) = result.map_err(|issue| record_failure(&mut store, run, None, issue))?;
            recorded.map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
            refresh |= account.changes_identity() || account.user.as_ref() != Some(&user);
            account.user = Some(user);
        }
        if refresh {
            let managed = self
                .state
                .read_managed_snapshot()
                .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
            let mut refreshed = target::plan_with_snapshot_and_key(
                self.bundle,
                Some(&managed),
                &self.key,
                installing,
            );
            for resource in &mut refreshed.resources {
                let path = &resource.desired.path;
                if !self.plan.package_configs.contains_key(path)
                    || (self.plan.packages.bootstraps_paru()
                        && self.plan.package_config_files.contains(path))
                {
                    continue;
                }
                let expected = package_observations.get(path).or_else(|| {
                    self.plan
                        .original_package_config(path)
                        .and_then(|original| original.preflight_object.as_ref())
                });
                let unchanged = expected
                    .zip(resource.preflight_object.as_ref())
                    .is_some_and(|(expected, actual)| {
                        expected.same_package_config_observation(actual)
                    });
                if !unchanged {
                    let issue = resource_error(
                        resource,
                        "package configuration changed while applying; the current entry was preserved. Run dotm plan again before retrying",
                    );
                    return Err(record_failure(&mut store, run, None, issue));
                }
                if matches!(
                    expected,
                    Some(target::PreflightObject::PackageFile {
                        force_backup: true,
                        ..
                    })
                ) && let Some(config) = refreshed.package_configs.get_mut(path)
                {
                    config
                        .mark_verified_package(resource)
                        .map_err(|issue| record_failure(&mut store, run, None, issue))?;
                }
            }
            refreshed.finalize_package_configs(false);
            if let Some(issue) = refreshed
                .errors
                .pop()
                .or_else(|| refreshed.incomplete_reasons.pop())
            {
                return Err(record_failure(&mut store, run, None, issue));
            }
            if !refreshed.deferred_resources.is_empty()
                || refreshed.accounts.iter().any(|account| account.create)
            {
                return Err(record_failure(
                    &mut store,
                    run,
                    None,
                    Issue::message(
                        "account database changed while resolving resources after account changes",
                    ),
                ));
            }
            actions::preflight(&mut refreshed, decisions);
            check_automatic_withdrawals(&mut refreshed);
            check_unit_permissions(&mut refreshed);
            check_disk_directory_permissions(&mut refreshed);
            if let Some(issue) = refreshed
                .errors
                .pop()
                .or_else(|| refreshed.incomplete_reasons.pop())
            {
                return Err(record_failure(&mut store, run, None, issue));
            }
            let reviewed_overwrites: BTreeSet<_> = self
                .plan
                .resources
                .iter()
                .filter(|resource| resource.overwrites_local_changes)
                .map(|resource| resource.desired.path.as_path())
                .collect();
            if let Some(resource) = refreshed.resources.iter().find(|resource| {
                let path = resource.desired.path.as_path();
                resource.overwrites_local_changes
                    && !self.plan.sysuser_files.contains(path)
                    && !reviewed_overwrites.contains(path)
                    && !package_observations.contains_key(path)
            }) {
                let issue = resource_error(
                    resource,
                    "account changes revealed a local modification that would be overwritten; rerun dotm plan before applying",
                );
                return Err(record_failure(&mut store, run, None, issue));
            }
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
            let mut original_resources: BTreeMap<_, _> = std::mem::take(&mut self.plan.resources)
                .into_iter()
                .map(|resource| (resource.desired.path.clone(), resource))
                .collect();
            // Keep results from already applied sysusers files and use the original
            // observation for file operations still to be performed.
            for resource in &mut refreshed.resources {
                if let Some(original) = original_resources.remove(&resource.desired.path) {
                    if self.plan.sysuser_files.contains(&resource.desired.path)
                        || (self.plan.packages.bootstraps_paru()
                            && self
                                .plan
                                .package_config_files
                                .contains(&resource.desired.path))
                    {
                        *resource = original;
                    } else {
                        if let Some(observed) = package_observations.remove(&resource.desired.path)
                        {
                            if matches!(
                                observed,
                                target::PreflightObject::PackageFile {
                                    force_backup: true,
                                    ..
                                }
                            ) && resource
                                .diff
                                .iter()
                                .any(|difference| difference.attribute == "content")
                            {
                                resource.backup_path = original.backup_path;
                                resource.backup_recipient = original.backup_recipient;
                            }
                            resource.preflight_object = Some(observed);
                        } else if original.preflight_object.is_some() {
                            resource.preflight_object = original.preflight_object;
                        }
                        resource.overwrites_local_changes |= original.overwrites_local_changes;
                    }
                }
            }
            if let Err((_, issue, _)) = files::preflight(&refreshed.resources) {
                return Err(record_failure(&mut store, run, None, issue));
            }
            refreshed.accounts = std::mem::take(&mut self.plan.accounts);
            refreshed.packages = std::mem::take(&mut self.plan.packages);
            if let Some(boot) = &self.plan.boot {
                boot.verify(installing, false)
                    .map_err(|issue| record_failure(&mut store, run, None, issue))?;
            }
            self.plan = refreshed;
        }
        login_shells::check_changes(&self.plan)
            .map_err(|issue| record_failure(&mut store, run, None, issue))?;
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
            let result = accounts::set_linger(user, linger, installing);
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
        if !installing {
            store
                .recover_action_writes(&self.plan.actions, None)
                .and_then(|()| store.register_actions(run, &self.plan.actions))
                .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
        }
        self.apply_resources(&mut store, run, results, backups, ResourceStage::Ordinary)?;
        if let Some(boot) = &self.plan.boot {
            boot.verify(installing, true)
                .map_err(|issue| record_failure(&mut store, run, None, issue))?;
            self.apply_resources(&mut store, run, results, backups, ResourceStage::Boot)?;
        }
        for path in &self.plan.pam_retired {
            store
                .finish_pam_retirement(path)
                .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
        }
        for (path, &kind) in &self.plan.retired {
            if let Err(error) = store.finish_withdrawal(run, path, kind, false) {
                return Err(record_failure(
                    &mut store,
                    run,
                    Some((path, kind)),
                    withdrawal_issue(path, error),
                ));
            }
        }
        for (path, &kind) in &self.plan.changed_withdrawals {
            if let Err(error) = store.defer_withdrawal(path) {
                return Err(record_failure(
                    &mut store,
                    run,
                    Some((path, kind)),
                    withdrawal_issue(path, error),
                ));
            }
            withdrawals.insert(path.clone(), Resolution::SkippedChanged);
        }
        if self.plan.account_sudoers_missing {
            let path = Path::new(account_sudoers::DROPIN);
            let result = (|| {
                if withdrawal::observe(path)?.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "generated sudoers drop-in reappeared after preflight; current entry preserved",
                    ));
                }
                store
                    .finish_withdrawal(run, path, ResourceKind::File, false)
                    .map_err(io::Error::other)
            })();
            if let Err(error) = result {
                withdrawals.insert(path.to_owned(), Resolution::Failed);
                return Err(record_failure(
                    &mut store,
                    run,
                    Some((path, ResourceKind::File)),
                    withdrawal_issue(path, error),
                ));
            }
        }
        for candidate in &self.plan.automatic_withdrawals {
            let path = &candidate.path;
            match resolve_automatic_withdrawal(&mut store, run, candidate, self.bundle.sha256()) {
                Ok(Some(result)) => {
                    withdrawals.insert(path.clone(), result);
                }
                Ok(None) => {}
                Err(issue) => {
                    withdrawals.insert(path.clone(), Resolution::Failed);
                    return Err(record_failure(
                        &mut store,
                        run,
                        Some((path, candidate.kind)),
                        issue,
                    ));
                }
            }
        }
        for candidate in &self.plan.delete_candidates {
            let path = &candidate.path;
            match resolve_withdrawal(
                &mut store,
                run,
                candidate,
                decisions,
                self.bundle.sha256(),
                &self.key,
            ) {
                Ok(Some(result)) => {
                    withdrawals.insert(path.clone(), result);
                }
                Ok(None) => {}
                Err(issue) => {
                    withdrawals.insert(path.clone(), Resolution::Failed);
                    return Err(record_failure(
                        &mut store,
                        run,
                        Some((path, candidate.kind)),
                        issue,
                    ));
                }
            }
        }
        for unit in &mut self.plan.systemd_units {
            let path = unit.manager.unit_dir().join(&unit.name);
            let account = unit.account.clone().unwrap_or_default();
            unit.change_enablement(installing, || {
                if installing {
                    return Ok(());
                }
                store
                    .queue_reload(&account, &path)
                    .map_err(io::Error::other)
            })
            .map_err(|error| record_failure(&mut store, run, None, unit.issue("enabled", error)))?;
        }
        if !installing {
            actions::run(
                &mut self.plan.actions,
                &mut store,
                run,
                actions::Phase::PreStart,
                None,
            )
            .map_err(|issue| record_failure(&mut store, run, None, issue))?;
        }
        self.apply_resources(
            &mut store,
            run,
            results,
            backups,
            ResourceStage::RetiredUnitValues,
        )?;
        if !installing && let Some(disks) = &mut self.plan.disks {
            disks
                .activate(remount)
                .map_err(|error| record_failure(&mut store, run, None, disks_issue(error)))?;
        }
        self.plan
            .disk_directories
            .apply()
            .map_err(|error| record_failure(&mut store, run, None, disks_issue(error)))?;
        if !installing {
            for unit in &mut self.plan.systemd_units {
                unit.change_running().map_err(|error| {
                    record_failure(&mut store, run, None, unit.issue("running", error))
                })?;
            }
            actions::run(
                &mut self.plan.actions,
                &mut store,
                run,
                actions::Phase::PostStart,
                self.action_executable.as_deref(),
            )
            .map_err(|issue| record_failure(&mut store, run, None, issue))?;
        }
        login_shells::apply(&mut self.plan, &mut store)
            .map_err(|issue| record_failure(&mut store, run, None, issue))?;
        if let Some(id) = self.install_id {
            actions::run_install(
                &mut self.plan.actions,
                &mut store,
                run,
                id,
                self.action_executable.as_deref(),
            )
            .map_err(|issue| record_failure(&mut store, run, None, issue))?;
            if !self.plan.installed_disks.is_empty() {
                store
                    .initialize_disks(&self.plan.installed_disks)
                    .map_err(|error| record_failure(&mut store, run, None, state_error(error)))?;
            }
        }
        let sync_records =
            target::sync::successful_records(self.bundle, &self.plan).map_err(|error| {
                record_failure(&mut store, run, None, Issue::message(error.to_string()))
            })?;
        store
            .record_success(
                run,
                &sync_records,
                &self.plan.resources,
                installing.then_some((
                    self.bundle.manifest.host.as_str(),
                    self.plan.disk_directories.pending.as_slice(),
                )),
            )
            .map_err(|error| record_failure(&mut store, run, None, state_error(error)))
    }

    fn apply_resources(
        &self,
        store: &mut ApplyStore<'_>,
        run: i64,
        results: &mut BTreeMap<PathBuf, ResourceResult>,
        backups: &mut BTreeMap<PathBuf, PathBuf>,
        stage: ResourceStage,
    ) -> Result<(), Issue> {
        let declared = self
            .plan
            .resources
            .iter()
            .map(|resource| resource.desired.path.clone())
            .collect();
        for resource in &self.plan.resources {
            let after_reload = self
                .plan
                .neutral_environment_files
                .get(&resource.desired.path)
                .is_some_and(|(artifact, _)| {
                    *artifact == target::environment::withdrawal::Artifact::UnitValues
                });
            let resource_stage = if self.plan.packages.bootstraps_paru()
                && resource.desired.path == Path::new(target::packages::PACMAN_CONF)
            {
                ResourceStage::PacmanConfig
            } else if self.plan.packages.bootstraps_paru()
                && resource.desired.path == Path::new(target::packages::PARU_CONF)
            {
                ResourceStage::ParuConfig
            } else if self.plan.sysuser_files.contains(&resource.desired.path) {
                ResourceStage::Sysusers
            } else if after_reload {
                ResourceStage::RetiredUnitValues
            } else if resource.boot_mount.is_some() {
                ResourceStage::Boot
            } else {
                ResourceStage::Ordinary
            };
            if resource_stage != stage {
                continue;
            }
            // All early exits below fail this resource, including journal errors.
            let status = results
                .entry(resource.desired.path.clone())
                .or_insert(ResourceResult::Failed);
            if let target::DesiredKind::Sensitive(contents) = &resource.desired.kind {
                store
                    .protect_sensitive(&resource.desired.path, &contents.backup_recipient)
                    .map_err(|error| {
                        record_failure(
                            store,
                            run,
                            Some((&resource.desired.path, resource.desired.kind.kind())),
                            resource_error(resource, error),
                        )
                    })?;
            }
            let disks = self
                .plan
                .disks
                .as_ref()
                .filter(|_| resource.desired.path == Path::new(target::disks::FSTAB));
            if let Some(disks) = disks {
                disks.verify().map_err(|error| {
                    record_failure(
                        store,
                        run,
                        Some((&resource.desired.path, ResourceKind::File)),
                        disks_issue(error),
                    )
                })?;
            }
            let pam_edit = self.plan.pam_edits.get(&resource.desired.path);
            if let Some(edit) = pam_edit {
                store
                    .stage_pam_block(&resource.desired.path, edit)
                    .map_err(|error| {
                        record_failure(
                            store,
                            run,
                            Some((&resource.desired.path, resource.desired.kind.kind())),
                            resource_error(resource, error),
                        )
                    })?;
            }
            let environment =
                self.plan
                    .environment_files
                    .get(&resource.desired.path)
                    .map(|artifact| {
                        target::environment::withdrawal::Published::new(
                            *artifact,
                            &resource.desired,
                        )
                    });
            let sudoers = self
                .plan
                .account_sudoers
                .as_ref()
                .filter(|_| resource.desired.path == Path::new(account_sudoers::DROPIN));
            let sudoers_digest = if sudoers.is_some() {
                account_sudoers::check_live_accounts(self.bundle).map_err(|error| {
                    record_failure(
                        store,
                        run,
                        Some((&resource.desired.path, ResourceKind::File)),
                        resource_error(resource, error),
                    )
                })?;
                Some(account_sudoers::desired_digest(&resource.desired))
            } else {
                None
            };
            let expected_environment = self
                .plan
                .neutral_environment_files
                .get(&resource.desired.path)
                .map(|(_, fingerprint)| fingerprint.as_str());
            let mut action_write = false;
            let mut original_path = None;
            let result = files::execute(
                resource,
                &declared,
                pam_edit,
                expected_environment,
                self.plan.installing,
                |path| {
                    backups.insert(resource.desired.path.clone(), path);
                },
                (
                    |staged| {
                        if let Some(disks) = disks {
                            let staged_path = PathBuf::from(format!(
                                "/proc/{}/fd/{}",
                                std::process::id(),
                                staged.as_raw_fd(),
                            ));
                            disks.validate(&staged_path)?;
                        }
                        Ok(())
                    },
                    |staged, capture| {
                        let path = &resource.desired.path;
                        if let Some(config) = self.plan.package_configs.get(path) {
                            config.check_inherited_identity(resource)?;
                            if let Some(baseline) = config.new_baseline() {
                                store
                                    .remember_package_config(path, baseline)
                                    .map_err(io::Error::other)?;
                            }
                        }
                        if let Some((source, publication, stage)) = capture {
                            original_path = originals::capture(
                                store,
                                run,
                                path,
                                resource.desired.kind.kind(),
                                resource.backup_recipient.as_deref(),
                                source,
                                (publication, stage),
                            )
                            .map_err(|error| {
                                io::Error::new(
                                    error.kind(),
                                    format!("cannot save original: {error}"),
                                )
                            })?;
                        }
                        let Some(staged) = staged else {
                            return Ok(());
                        };
                        if let Some(disks) = disks {
                            store.stage_disks(disks).map_err(io::Error::other)?;
                        }
                        if let Some(publication) = &environment {
                            let pending = target::environment::withdrawal::Pending::new(
                                publication.clone(),
                                staged,
                            )?;
                            store
                                .stage_environment_file(path, &pending)
                                .map_err(io::Error::other)?;
                        }
                        if let (Some(sudoers), Some(digest)) = (sudoers, &sudoers_digest) {
                            let pending = account_sudoers::Pending::new(staged, digest.clone())?;
                            store
                                .stage_account_sudoers(&pending, sudoers.previous_digest.as_deref())
                                .map_err(io::Error::other)?;
                        }
                        for action in
                            self.plan.actions.iter().filter(|action| {
                                !self.plan.installing && action.watch.contains(path)
                            })
                        {
                            actions::check_privilege(action)?;
                            action_write = true;
                        }
                        action_write |= !self.plan.installing
                            && matches!(
                                stage,
                                ResourceStage::Sysusers
                                    | ResourceStage::PacmanConfig
                                    | ResourceStage::ParuConfig
                            )
                            && self
                                .plan
                                .deferred_early_watches
                                .iter()
                                .any(|watch| watch.path == *path);
                        if action_write {
                            let identity = target::actions::identity::Identity::from_file(staged)?;
                            store
                                .start_action_write(run, path, &identity)
                                .map_err(io::Error::other)?;
                        }
                        Ok(())
                    },
                ),
            )
            .map_err(|error| resource_error(resource, error))
            .and_then(|()| {
                let fingerprint = if resource.desired.kind.kind() == ResourceKind::Directory {
                    None
                } else {
                    withdrawal::observe(&resource.desired.path)
                        .map_err(|error| resource_error(resource, error))?
                        .filter(|object| object.kind() == resource.desired.kind.kind())
                        .map(|object| object.metadata_fingerprint())
                };
                store
                    .record_completed(
                        run,
                        resource,
                        fingerprint.as_deref(),
                        action_write,
                        pam_edit,
                        environment
                            .as_ref()
                            .map(GeneratedPublication::Environment)
                            .or_else(|| {
                                sudoers_digest
                                    .as_deref()
                                    .map(GeneratedPublication::AccountSudoers)
                            })
                            .or_else(|| {
                                disks.map(|disks| GeneratedPublication::Disks(&disks.entries))
                            }),
                    )
                    .map_err(|error| resource_error(resource, error))
            });
            if let Some(path) = original_path {
                backups.insert(resource.desired.path.clone(), path);
            }
            if let Err(issue) = result {
                return Err(record_failure(
                    store,
                    run,
                    Some((&resource.desired.path, resource.desired.kind.kind())),
                    issue,
                ));
            }
            *status = ResourceResult::Completed;
        }
        Ok(())
    }
}

fn create_account(
    store: &mut ApplyStore<'_>,
    run: i64,
    account: &mut target::AccountPlan,
    result: Result<target::TargetUser, Issue>,
) -> Result<(), Issue> {
    account.creation_result = Some(if result.is_ok() {
        AccountResult::Completed
    } else {
        AccountResult::Failed
    });
    let recorded = store.record_account(run, &account.name, "create", result.as_ref().err());
    account.user = Some(result.map_err(|issue| record_failure(store, run, None, issue))?);
    recorded.map_err(|error| record_failure(store, run, None, Issue::message(error.to_string())))
}

fn check_disk_directory_permissions(plan: &mut Plan) {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let issues: Vec<_> = plan
        .disk_directories
        .reports
        .iter()
        .map(|row| {
            Issue::at(
                &row.path,
                "disks",
                "applying mounted disk directory changes requires root",
            )
        })
        .collect();
    for issue in issues {
        plan.incomplete(issue, true);
    }
}

fn check_unit_permissions(plan: &mut Plan) {
    let issues: Vec<_> = plan
        .systemd_units
        .iter()
        .filter(|unit| !unit.manager.can_write())
        .flat_map(|unit| {
            [("enabled", &unit.enabled), ("running", &unit.running)]
                .into_iter()
                .filter_map(|(attribute, setting)| {
                    setting
                        .as_ref()
                        .filter(|setting| {
                            setting.before.is_some() && setting.before != Some(setting.after)
                        })
                        .map(|_| {
                            unit.issue(
                                attribute,
                                "changing this unit requires the target account or root",
                            )
                        })
                })
        })
        .collect();
    for issue in issues {
        plan.incomplete(issue, true);
    }
}

fn config_error(error: config::Error) -> PreflightError {
    PreflightError {
        code: error.exit_code(),
        issue: Issue::message(error.to_string()),
        permission_denied: matches!(&error, config::Error::State(error) if error.permission_denied()),
    }
}

fn disks_issue(error: impl std::fmt::Display) -> Issue {
    Issue {
        path: Some(PathBuf::from(target::disks::FSTAB)),
        attribute: Some("disks"),
        message: error.to_string(),
        sources: Vec::new(),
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
    resource: Option<(&Path, ResourceKind)>,
    mut issue: Issue,
) -> Issue {
    if let Err(error) = store.record_failed(run, resource, &issue.message) {
        issue
            .message
            .push_str(&format!("; cannot record application failure: {error}"));
    }
    issue
}

fn withdrawal_issue(path: &Path, error: impl std::fmt::Display) -> Issue {
    Issue {
        path: Some(path.to_owned()),
        attribute: Some("withdrawal"),
        ..Issue::message(error.to_string())
    }
}

fn resolve_withdrawal(
    store: &mut ApplyStore<'_>,
    run: i64,
    candidate: &Candidate,
    decisions: Option<&Decisions>,
    bundle_sha256: &str,
    key: &target::sensitive::TargetKey,
) -> Result<Option<Resolution>, Issue> {
    let path = &candidate.path;
    let state_error = |error| withdrawal_issue(path, error);
    store.defer_withdrawal(path).map_err(state_error)?;
    let Some(confirmation) = decisions.and_then(|decisions| decisions.get(path)) else {
        return Ok(Some(Resolution::Deferred));
    };
    if matches!(confirmation.action, Decision::Defer) {
        return Ok(Some(Resolution::Deferred));
    }
    let current = match withdrawal::observe(path) {
        Ok(Some(current)) => current,
        Ok(None) if matches!(confirmation.action, Decision::Restore) => {
            return Ok(Some(Resolution::SkippedChanged));
        }
        Ok(None) => {
            store
                .finish_withdrawal(run, path, candidate.kind, false)
                .map_err(state_error)?;
            return Ok(None);
        }
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            return Ok(Some(Resolution::SkippedChanged));
        }
        Err(error) => return Err(withdrawal_issue(path, error)),
    };
    if confirmation.fingerprint != candidate.fingerprint_for(confirmation.action)
        || candidate.fingerprint != current.confirmation_fingerprint(path, bundle_sha256)
    {
        return Ok(Some(Resolution::SkippedChanged));
    }
    if matches!(confirmation.action, Decision::Delete) {
        let removed = files::remove_withdrawn(store, run, path, &current, false)
            .map_err(|error| withdrawal_issue(path, error))?;
        return Ok(Some(if removed {
            Resolution::Deleted
        } else {
            Resolution::SkippedChanged
        }));
    }
    if matches!(confirmation.action, Decision::Restore) {
        let original = candidate
            .original
            .as_ref()
            .filter(|original| original.kind.is_some())
            .ok_or_else(|| withdrawal_issue(path, "no original object is recorded"))?;
        let original = crate::state::originals::Original {
            id: original.id.clone(),
            owner: original.owner,
            manifest_digest: original.manifest_digest.clone(),
            kind: original.kind,
            root: store.originals_root(),
        };
        files::restore_original(store, run, path, &current, &original, key)
            .map_err(|error| withdrawal_issue(path, error))?;
        return Ok(Some(Resolution::Restored));
    }
    store
        .finish_withdrawal(run, path, candidate.kind, false)
        .map_err(state_error)?;
    Ok(Some(Resolution::Kept))
}

fn check_automatic_withdrawals(plan: &mut Plan) {
    let failures: Vec<_> = plan
        .automatic_withdrawals
        .iter()
        .filter_map(|candidate| {
            let error = files::check_withdrawal_access(candidate).err()?;
            let denied = error.kind() == io::ErrorKind::PermissionDenied;
            Some((withdrawal_issue(&candidate.path, error), denied))
        })
        .collect();
    for (issue, denied) in failures {
        plan.incomplete(issue, denied);
    }
}

fn resolve_automatic_withdrawal(
    store: &mut ApplyStore<'_>,
    run: i64,
    candidate: &Candidate,
    bundle_sha256: &str,
) -> Result<Option<Resolution>, Issue> {
    let path = &candidate.path;
    let issue = |error| withdrawal_issue(path, error);
    let Some(current) = withdrawal::observe(path).map_err(issue)? else {
        store
            .finish_withdrawal(run, path, candidate.kind, false)
            .map_err(|error| withdrawal_issue(path, error))?;
        return Ok(None);
    };
    if candidate.fingerprint == current.confirmation_fingerprint(path, bundle_sha256)
        && files::remove_withdrawn(store, run, path, &current, true).map_err(issue)?
    {
        Ok(Some(Resolution::Deleted))
    } else {
        Err(withdrawal_issue(
            path,
            "generated sudoers drop-in changed after preflight; current entry preserved",
        ))
    }
}
