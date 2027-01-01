// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! On-demand activation and real memory-pressure LRU suspension, shared by runtime callers.
use crate::{
    durable_state::DurableKernelStateStore, error::DaemonError,
    runtime::app_control::AppControlService,
};
use std::collections::HashMap;
use std::time::Duration;

pub async fn app_lease_on_demand(
    control: &AppControlService,
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
    OnDemandApps { control, store }
        .lease(owner, installation, false)
        .await
}

/// On-demand activation initiated by a person opening or using the App's window.
/// Unlike background/agent calls, pressing an App that previously failed clears its
/// failure backoff/quarantine and attempts a fresh start, and surfaces the specific
/// reason if starting fails again. Manual stops (`desired_running == false`) and
/// revoked publishers remain refused.
pub async fn app_lease_on_demand_for_person(
    control: &AppControlService,
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
    OnDemandApps { control, store }
        .lease(owner, installation, true)
        .await
}

pub async fn evict_idle_app(
    control: &AppControlService,
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
) -> bool {
    OnDemandApps { control, store }
        .evict_idle_app(owner, installation, false)
        .await
}
struct OnDemandApps<'a> {
    control: &'a AppControlService,
    store: &'a DurableKernelStateStore,
}
fn unavailable_with_message(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "app.tools",
        message: message.into(),
    }
}
fn unavailable() -> DaemonError {
    unavailable_with_message("The App is not running")
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppStartAction {
    Retry,
    Start,
    UpdateMachine,
    UpdateApp,
    OpenAppsSettings,
}
impl AppStartAction {
    pub(crate) const fn view_error_code(self) -> &'static str {
        match self {
            Self::Retry => "APP_START_RETRY",
            Self::Start => "APP_START_STOPPED",
            Self::UpdateMachine => "APP_START_UPDATE_MACHINE",
            Self::UpdateApp => "APP_UPDATE_REQUIRED",
            Self::OpenAppsSettings => "APP_START_OPEN_SETTINGS",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppStartOutcome {
    /// One short plain sentence for the person on the page; the button states the next step.
    page_sentence: &'static str,
    /// Plain words with the next step for agents and CLI.
    agent_message: std::borrow::Cow<'static, str>,
    action: AppStartAction,
}

pub(crate) fn is_view_start_error_code(code: &str) -> bool {
    matches!(
        code,
        "APP_START_RETRY"
            | "APP_START_STOPPED"
            | "APP_START_UPDATE_MACHINE"
            | "APP_UPDATE_REQUIRED"
            | "APP_START_OPEN_SETTINGS"
    )
}

pub(crate) fn view_start_error(raw_code: &str) -> (&'static str, &'static str) {
    let outcome = classify_app_start_failure(Some(raw_code), false);
    (outcome.action.view_error_code(), outcome.page_sentence)
}

const ACTIVE_CONTRACT_FAILURE: &str = "app_install_package_incompatible_contract";
/// The App is newer than this Chariox: nothing in the Store repairs it, an update of Chariox does.
pub(crate) const NEWER_APP_FAILURE: &str = "app_install_package_incompatible_contract_app_newer";

fn classify_app_start_failure(failure: Option<&str>, deferred: bool) -> AppStartOutcome {
    use std::borrow::Cow;
    let detail = failure.map(str::trim).filter(|value| !value.is_empty());
    match detail {
        Some(
            "app_install_package_incompatible_contract"
            | "app_install_package_incompatible_contract_app_older"
            | "app_update_required",
        ) => AppStartOutcome {
            page_sentence: "This App needs an update to run on this version of Chariox.",
            agent_message: Cow::Borrowed("This App needs an update for this version of Chariox. Update it from the Store, then try again."),
            action: AppStartAction::UpdateApp,
        },
        Some("app_install_node_package_requires_rebuild") => AppStartOutcome {
            page_sentence: "This App needs an update to run on this version of Chariox.",
            agent_message: Cow::Borrowed("This App was built for an older App format. Update it from the Store, then try again."),
            action: AppStartAction::UpdateApp,
        },
        Some("app_install_node_configured_unusable") => AppStartOutcome {
            page_sentence: "The Node.js configured on this machine cannot run this App.",
            agent_message: Cow::Borrowed(
                "Chariox is set to use a Node.js that is gone from this machine or not accepted. Install Node.js 22 or newer with this machine's package manager, then reinstall Chariox.",
            ),
            action: AppStartAction::Retry,
        },
        Some(
            "app_install_package_incompatible_contract_app_newer"
            | "app_install_package_incompatible_protocol"
            | "app_install_package_incompatible_sdk"
            | "app_install_package_unsupported_feature",
        ) => AppStartOutcome {
            page_sentence: "Chariox on this machine needs an update to run this App.",
            agent_message: Cow::Borrowed("Chariox on this machine needs an update to run this App. Update Chariox on this machine, then try again."),
            action: AppStartAction::UpdateMachine,
        },
        Some("app_aot_incompatible") => AppStartOutcome {
            page_sentence: "This App needs to be prepared again on this machine.",
            agent_message: Cow::Borrowed("This App's cached code does not match this machine. Try starting it again."),
            action: AppStartAction::Retry,
        },
        Some("app_wasm_runtime") => AppStartOutcome {
            page_sentence: "Chariox on this machine cannot run Apps until it is reinstalled.",
            agent_message: Cow::Borrowed("Chariox on this machine cannot run Apps: a part of it is missing or broken. Reinstall Chariox on this machine. Try again when that is done."),
            action: AppStartAction::Retry,
        },
        Some("app_wasm_containment") => AppStartOutcome {
            page_sentence: "This machine cannot run this App safely.",
            agent_message: Cow::Borrowed("This machine cannot start this App inside its sandbox. Try running it on another machine."),
            action: AppStartAction::Retry,
        },
        Some("app_install_node_runtime_unavailable") => AppStartOutcome {
            page_sentence: "This machine needs Node.js 22 or newer to run this App.",
            agent_message: Cow::Borrowed("This machine has no Node.js that Chariox can use. Install Node.js 22 or newer with this machine's package manager, then restart Chariox."),
            action: AppStartAction::Retry,
        },
        Some("app_worker_exited") if deferred => AppStartOutcome {
            page_sentence: "The App exited unexpectedly and is waiting to restart.",
            agent_message: Cow::Borrowed("The App exited unexpectedly and is waiting a moment before restarting. Try again."),
            action: AppStartAction::Retry,
        },
        Some("app_worker_exited") => AppStartOutcome {
            page_sentence: "The App exited unexpectedly while starting.",
            agent_message: Cow::Borrowed("The App exited unexpectedly while starting. Try starting it again."),
            action: AppStartAction::Retry,
        },
        Some("app_worker_memory_limit" | "app_lifecycle_live_limit") => AppStartOutcome {
            page_sentence: "There is not enough free memory on this machine.",
            agent_message: Cow::Borrowed("There is not enough free memory on this machine to start the App. Close another App and try again."),
            action: AppStartAction::Retry,
        },
        Some(
            "app_lifecycle_authority"
            | "app_install_publisher_revoked"
            | "app_install_publisher_not_enrolled"
            | "app_install_package_untrusted_publisher",
        ) => AppStartOutcome {
            page_sentence: "This App's publisher is not trusted on this machine.",
            agent_message: Cow::Borrowed("This App cannot start because its publisher is not trusted on this machine. Check its publisher in Settings."),
            action: AppStartAction::OpenAppsSettings,
        },
        Some("app_lifecycle_stopped") => AppStartOutcome {
            page_sentence: "The App is stopped.",
            agent_message: Cow::Borrowed("The App is stopped. Start it to use it."),
            action: AppStartAction::Start,
        },
        Some("app_lifecycle_busy" | "app_aot_busy" | "app_lifecycle_restart_deferred") => {
            AppStartOutcome {
                page_sentence: "This machine is busy starting Apps right now.",
                agent_message: Cow::Borrowed("This machine is busy starting Apps right now. Wait a moment and try again."),
                action: AppStartAction::Retry,
            }
        }
        Some("app_lifecycle_registration_cancelled") => AppStartOutcome {
            page_sentence: "Starting the App was interrupted.",
            agent_message: Cow::Borrowed("Starting the App was interrupted before it finished. Try again."),
            action: AppStartAction::Retry,
        },
        Some(
            "app_lifecycle_storage"
            | "app_aot_store"
            | "app_install_storage"
            | "app_install_package_io"
            | "app_install_insufficient_storage"
            | "app_wasm_migration_snapshot",
        ) => AppStartOutcome {
            page_sentence: "Chariox could not read this App's files on this machine.",
            agent_message: Cow::Borrowed("Chariox could not read the App's files. Check disk space and file permissions on this machine, then try again."),
            action: AppStartAction::Retry,
        },
        Some("app_aot_compile" | "app_aot_integrity" | "app_aot_limit") => AppStartOutcome {
            page_sentence: "This App needs an update or reinstall from the Store.",
            agent_message: Cow::Borrowed("This App's files could not be loaded on this machine. Update or reinstall the App from the Store."),
            action: AppStartAction::UpdateApp,
        },
        Some(reason) if reason.starts_with("app_update_migration_failed") => AppStartOutcome {
            page_sentence: "This App could not finish updating its saved data.",
            agent_message: Cow::Borrowed("This App could not finish updating its saved data. Check for an update in the Store, then try again."),
            action: AppStartAction::UpdateApp,
        },
        Some(reason) if reason.starts_with("app_install_package_") => AppStartOutcome {
            page_sentence: "This App needs an update or reinstall from the Store.",
            agent_message: Cow::Borrowed("This App's files could not be loaded on this machine. Update or reinstall the App from the Store."),
            action: AppStartAction::UpdateApp,
        },
        Some(
            "app_lifecycle_deadline"
            | "app_lifecycle_registration_deadline"
            | "app_worker_deadline"
            | "app_operation_deadline"
            | "app_view_handoff_timeout",
        ) => AppStartOutcome {
            page_sentence: "The App took too long to start.",
            agent_message: Cow::Borrowed("The App took too long to start. Try again when this machine is less busy."),
            action: AppStartAction::Retry,
        },
        Some(reason) if reason.starts_with("app_lifecycle_deadline_") => AppStartOutcome {
            page_sentence: "The App took too long to start.",
            agent_message: Cow::Borrowed("The App took too long to start. Try again when this machine is less busy."),
            action: AppStartAction::Retry,
        },
        Some(_) if deferred => AppStartOutcome {
            page_sentence: "The App stopped unexpectedly and is waiting to restart.",
            agent_message: Cow::Borrowed("The App stopped unexpectedly and is waiting a moment before restarting. Try again."),
            action: AppStartAction::Retry,
        },
        None if deferred => AppStartOutcome {
            page_sentence: "The App stopped unexpectedly and is waiting to restart.",
            agent_message: Cow::Borrowed("The App stopped unexpectedly and is waiting a moment before restarting. Try again."),
            action: AppStartAction::Retry,
        },
        _ => AppStartOutcome {
            page_sentence: "The App did not finish starting.",
            agent_message: Cow::Borrowed("The App did not finish starting. Try starting it again, or check the App's worker status."),
            action: AppStartAction::Retry,
        },
    }
}

fn app_start_failure_error(
    failure: Option<&str>,
    deferred: bool,
    explicit_person: bool,
) -> DaemonError {
    let outcome = classify_app_start_failure(failure, deferred);
    let raw_code = failure
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("app_start_failed");
    tracing::warn!(
        failure_code = raw_code,
        action = outcome.action.view_error_code(),
        explicit_person,
        deferred,
        "app on-demand start failed"
    );
    if explicit_person {
        DaemonError::RelayTransport {
            operation: "app.tools",
            code: outcome.action.view_error_code().into(),
            message: outcome.page_sentence.into(),
            retryable: matches!(outcome.action, AppStartAction::Retry),
        }
    } else {
        let agent_code =
            if outcome.action == AppStartAction::UpdateApp && raw_code == ACTIVE_CONTRACT_FAILURE {
                "app_update_required"
            } else {
                raw_code
            };
        DaemonError::RelayTransport {
            operation: "app.tools",
            code: agent_code.into(),
            message: outcome.agent_message.into(),
            retryable: matches!(outcome.action, AppStartAction::Retry),
        }
    }
}

fn memory_pressure_unavailable(explicit_person: bool) -> DaemonError {
    app_start_failure_error(Some("app_lifecycle_live_limit"), false, explicit_person)
}
fn user_stopped_unavailable(explicit_person: bool) -> DaemonError {
    app_start_failure_error(Some("app_lifecycle_stopped"), false, explicit_person)
}
fn authority_unavailable(explicit_person: bool) -> DaemonError {
    app_start_failure_error(Some("app_lifecycle_authority"), false, explicit_person)
}
fn app_needs_update_error(explicit_person: bool) -> DaemonError {
    DaemonError::RelayTransport {
        operation: "app.tools",
        code: if explicit_person {
            AppStartAction::UpdateApp.view_error_code().into()
        } else {
            "app_update_required".into()
        },
        message: if explicit_person {
            "This App needs an update to run on this version of Chariox.".into()
        } else {
            "This App needs an update for this version of Chariox. Update it from the Store, then try again.".into()
        },
        retryable: false,
    }
}

// Covers a queued victim suspend/drain plus preparation, startup and both
// 30 s reactivation callbacks. Each callback still has its own shorter cap.
const ON_DEMAND_START: Duration = Duration::from_secs(180);
const EVICTION_RETRY: Duration = Duration::from_secs(1);

impl OnDemandApps<'_> {
    /// Dormant Apps, enabled workers, and failed workers whose backoff elapsed (or
    /// any enabled failed worker when explicitly opened by the person) start on demand.
    /// Pending starts wait for publication; user stops and revoked publishers stay refused.
    async fn lease(
        &self,
        owner: &str,
        installation: &str,
        explicit_person: bool,
    ) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
        use crate::durable_state::app_worker_lifecycle::{StartGate, WorkerPhase};
        use crate::runtime::app_lifecycle::{LifecycleError, StartDisposition};

        let control = self.control;
        if let Some(lease) = control.active_app_lease(owner, installation) {
            return Ok(lease);
        }
        let deadline = tokio::time::Instant::now() + ON_DEMAND_START;
        let mut restart_failed_explicitly = false;
        if control.is_app_dormant(owner, installation) {
            // Even when a dormant catalog is still cached (for example after a background wake
            // tried to start the paused App and crashed into backoff), an explicit person open or
            // press checks the durable status so it restarts immediately instead of waiting.
            // So does an agent's call after Chariox was updated: the refusal of its predecessor is over.
            if let Some(current) = self.app_worker_status(owner, installation).await {
                if explicit_person && !current.desired_running {
                    control.forget_app_dormant(owner, installation);
                    return Err(user_stopped_unavailable(explicit_person));
                }
                if current.desired_running && current.phase == WorkerPhase::Failed {
                    if current.failure.as_deref() == Some(NEWER_APP_FAILURE) {
                        if let Some(error) = self
                            .version_refusal(owner, installation, None, explicit_person)
                            .await
                        {
                            return Err(error);
                        }
                        restart_failed_explicitly = true;
                    }
                    restart_failed_explicitly |= explicit_person;
                }
            }
        } else {
            if let Some(lease) = control
                .wait_for_app_lease(owner, installation, deadline)
                .await
            {
                return Ok(lease);
            }
            let status = self.app_worker_status(owner, installation).await;
            if status
                .as_ref()
                .is_none_or(|s| s.phase == WorkerPhase::Failed || !s.desired_running)
            {
                // Only the package answers here: a Chariox that was updated since may run what
                // its predecessor refused and stored.
                if let Some(error) = self
                    .version_refusal(owner, installation, None, explicit_person)
                    .await
                {
                    return Err(error);
                }
            }
            let now_ms = crate::session::unix_epoch_ms();
            if let Some(ref current) = status {
                if !current.desired_running {
                    return Err(user_stopped_unavailable(explicit_person));
                }
                if current.phase == WorkerPhase::Failed {
                    // The package fits, yet an earlier start was refused for its version: Chariox
                    // was updated since, and the wait of that refusal is over for an agent too.
                    let chariox_caught_up = matches!(
                        current.failure.as_deref(),
                        Some(NEWER_APP_FAILURE | ACTIVE_CONTRACT_FAILURE)
                    );
                    if explicit_person || chariox_caught_up {
                        restart_failed_explicitly = true;
                    } else if !starts_on_demand(Some(current), now_ms) {
                        return Err(app_start_failure_error(
                            current.failure.as_deref(),
                            !current.is_quarantined(),
                            explicit_person,
                        ));
                    }
                }
            } else if !explicit_person {
                return Err(unavailable());
            } else {
                match self.app_start_gate(owner, installation).await {
                    Some(StartGate::Allowed) => {}
                    Some(StartGate::UserStopped) => {
                        return Err(user_stopped_unavailable(explicit_person))
                    }
                    Some(StartGate::Refused) | None => {
                        return Err(authority_unavailable(explicit_person))
                    }
                    Some(StartGate::RestartDeferred | StartGate::Quarantined) => {
                        restart_failed_explicitly = true;
                    }
                }
            }
        }
        let mut started_attempt: Option<String> = None;
        let mut started_again = false;
        let mut polls_without_record = 0;
        let mut next_eviction = tokio::time::Instant::now();
        let mut eviction_queued = false;
        loop {
            if let Some(lease) = control.active_app_lease(owner, installation) {
                return Ok(lease);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(app_start_failure_error(
                    Some("app_lifecycle_deadline"),
                    false,
                    explicit_person,
                ));
            }
            if started_attempt.is_none() {
                let lifecycle = control.lifecycle().clone();
                let store = self.store.clone();
                let (start_owner, start_installation) = (owner.to_owned(), installation.to_owned());
                let handle = tokio::runtime::Handle::current();
                let start_result = tokio::task::spawn_blocking(move || {
                    if restart_failed_explicitly {
                        match store
                            .app_worker_start_gate(&start_owner, &start_installation)
                            .map_err(|_| LifecycleError::Storage)?
                        {
                            StartGate::UserStopped => Err(LifecycleError::Stopped),
                            StartGate::Refused => Err(LifecycleError::Authority),
                            StartGate::Allowed
                            | StartGate::RestartDeferred
                            | StartGate::Quarantined => lifecycle.start_active_blocking(
                                &start_owner,
                                &start_installation,
                                handle,
                            ),
                        }
                    } else {
                        lifecycle.start_on_demand_blocking(
                            &start_owner,
                            &start_installation,
                            handle,
                        )
                    }
                })
                .await
                .map_err(|_| unavailable())?;
                match start_result {
                    Ok(
                        StartDisposition::Starting { attempt }
                        | StartDisposition::Existing { attempt },
                    ) => {
                        started_attempt = Some(attempt);
                    }
                    // Transient contention (a concurrent start, preparation or
                    // admission) clears by itself: retry without evicting.
                    Err(LifecycleError::Busy) => {}
                    // Real memory pressure: pause one LRU background (or non-foreground visible,
                    // or previous foreground visible when a new foreground App is opening) App,
                    // wait for it to drain, then retry starting once memory frees up.
                    Err(LifecycleError::LiveLimit) => {
                        if tokio::time::Instant::now() >= next_eviction {
                            next_eviction = tokio::time::Instant::now() + EVICTION_RETRY;
                            let queued = self
                                .evict_idle_app(owner, installation, explicit_person)
                                .await;
                            let draining = control.lifecycle().has_pending_idle_stop();
                            if !queued && !eviction_queued && !draining {
                                return Err(memory_pressure_unavailable(explicit_person));
                            }
                            eviction_queued = queued || draining;
                        }
                    }
                    Err(LifecycleError::IncompatibleContract) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(app_needs_update_error(explicit_person));
                    }
                    Err(LifecycleError::NeedsNewerChariox) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(app_start_failure_error(
                            Some(NEWER_APP_FAILURE),
                            false,
                            explicit_person,
                        ));
                    }
                    Err(LifecycleError::Stopped) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(user_stopped_unavailable(explicit_person));
                    }
                    Err(LifecycleError::Authority) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(authority_unavailable(explicit_person));
                    }
                    Err(
                        error @ (LifecycleError::RestartDeferred | LifecycleError::Quarantined),
                    ) => {
                        let status = self.app_worker_status(owner, installation).await;
                        let failure = status.as_ref().and_then(|s| s.failure.as_deref());
                        if failure == Some(ACTIVE_CONTRACT_FAILURE) {
                            return Err(app_needs_update_error(explicit_person));
                        }
                        return Err(app_start_failure_error(
                            failure,
                            matches!(error, LifecycleError::RestartDeferred),
                            explicit_person,
                        ));
                    }
                    Err(other) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(app_start_failure_error(
                            Some(&other.to_string()),
                            false,
                            explicit_person,
                        ));
                    }
                }
            } else if !control.lifecycle().has_pending_owner(owner, installation) {
                if let Some(lease) = control.active_app_lease(owner, installation) {
                    return Ok(lease);
                }
                let status = self.app_worker_status(owner, installation).await;
                if status
                    .as_ref()
                    .is_some_and(|status| !status.desired_running)
                {
                    control.forget_app_dormant(owner, installation);
                    return Err(user_stopped_unavailable(explicit_person));
                }
                // The start is over, yet the newest record is not its own: it ended before it
                // could store anything, it was interrupted although the App may run, or another
                // start ran since. Nothing will ever name it.
                let ours = status.as_ref().is_some_and(|status| {
                    started_attempt.as_deref() == Some(&status.attempt)
                        && status.phase != WorkerPhase::Stopped
                });
                polls_without_record = if ours { 0 } else { polls_without_record + 1 };
                let settled = ours || polls_without_record >= 3;
                let failed = status.filter(|status| status.phase == WorkerPhase::Failed);
                if settled && !ours && failed.is_none() {
                    let gate = self.app_start_gate(owner, installation).await;
                    if gate != Some(StartGate::Allowed) || started_again {
                        control.forget_app_dormant(owner, installation);
                        return Err(match gate {
                            Some(StartGate::UserStopped) => {
                                user_stopped_unavailable(explicit_person)
                            }
                            Some(StartGate::Refused) => authority_unavailable(explicit_person),
                            _ => app_start_failure_error(None, false, explicit_person),
                        });
                    }
                    started_again = true;
                    polls_without_record = 0;
                    started_attempt = None;
                }
                if let Some(status) = failed {
                    if settled {
                        control.forget_app_dormant(owner, installation);
                        if let Some(error) = self
                            .version_refusal(owner, installation, Some(&status), explicit_person)
                            .await
                        {
                            return Err(error);
                        }
                        return Err(app_start_failure_error(
                            status.failure.as_deref(),
                            false,
                            explicit_person,
                        ));
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Under real memory pressure, suspend one worker (keeping its state saved
    /// in `Dormant` for automatic resume on reopen) in strict priority order:
    /// 1. Apps with NO visible window on ANY attached client, LRU first (even
    ///    if used more recently than a visible App);
    /// 2. Only when no hidden Apps remain, Apps visible somewhere, LRU first;
    /// 3. The App in front (most recently used visible App for its owner) and
    ///    `target` are NEVER paused during background pressure sweeps; when
    ///    `target` itself is opening in front for its owner, `target` supersedes
    ///    that owner's previous foreground App so opening a new App can free a slot.
    async fn evict_idle_app(&self, owner: &str, installation: &str, explicit_person: bool) -> bool {
        let control = self.control.clone();
        // Only an explicit person open or press may supersede that owner's prior foreground App;
        // background polls (`view_changes`, `view_state`) and wakes never take the foreground
        // just because the target's window happens to be open.
        let target_takes_foreground =
            explicit_person && !owner.is_empty() && !installation.is_empty();
        let mut leases = all_active_app_leases(&control);
        let candidates: Vec<_> = leases
            .iter()
            .map(|lease| {
                let lease_owner = lease.owner().to_owned();
                let lease_installation = lease.catalog().installation_id().to_owned();
                let visible = control.has_visible_app_view(&lease_owner, &lease_installation);
                (
                    lease_owner,
                    lease_installation,
                    lease.last_used_seq(),
                    visible,
                    lease.is_delivering(),
                )
            })
            .collect();
        let store = self.store.clone();
        let target = (owner.to_owned(), installation.to_owned());
        // Workers delivering a wake or with undelivered events are busy; rank
        // only the others so one busy App cannot block eviction of another.
        let Ok(Some((index, was_hidden))) = tokio::task::spawn_blocking(move || {
            let candidates: Vec<_> = candidates
                .iter()
                .map(
                    |(owner, installation, seq, visible, delivering)| EvictionCandidate {
                        owner: owner.as_str(),
                        installation: installation.as_str(),
                        last_used_seq: *seq,
                        has_visible_view: *visible,
                        delivering: *delivering,
                    },
                )
                .collect();
            eviction_victim(
                &candidates,
                (&target.0, &target.1),
                target_takes_foreground,
                |owner, installation| store.has_deliverable_app_events(owner, installation),
            )
            .map(|idx| (idx, !candidates[idx].has_visible_view))
        })
        .await
        else {
            return false;
        };
        let lease = leases.swap_remove(index);
        drop(leases);
        let lifecycle = control.lifecycle().clone();
        let store = self.store.clone();
        let victim_owner = lease.owner().to_owned();
        let catalog = lease.catalog().clone();
        drop(lease);
        let control_for_stop = control.clone();
        let target_owner = owner.to_owned();
        tokio::task::spawn_blocking(move || {
            let installation = catalog.installation_id().to_owned();
            lifecycle.request_idle_stop_blocking(&victim_owner, catalog, || {
                let still_idle = control_for_stop
                    .active_app_lease(&victim_owner, &installation)
                    .is_some_and(|lease| !lease.is_delivering())
                    && !store.has_deliverable_app_events(&victim_owner, &installation);
                if !still_idle {
                    return false;
                }
                if was_hidden {
                    // Do not suspend a Tier-1 pick if the user just opened its window.
                    !control_for_stop.has_visible_app_view(&victim_owner, &installation)
                } else if target_takes_foreground && victim_owner == target_owner {
                    // Explicit person open/press of `target` supersedes this owner's prior foreground App.
                    true
                } else {
                    // Never suspend the App if it moved to the foreground while racing.
                    !is_foreground_visible(&control_for_stop, &victim_owner, &installation)
                }
            })
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false)
    }

    async fn app_start_gate(
        &self,
        owner: &str,
        installation: &str,
    ) -> Option<crate::durable_state::app_worker_lifecycle::StartGate> {
        let store = self.store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || store.app_worker_start_gate(&owner, &installation))
            .await
            .ok()
            .and_then(Result::ok)
    }
    async fn app_worker_status(
        &self,
        owner: &str,
        installation: &str,
    ) -> Option<crate::durable_state::app_worker_lifecycle::WorkerStatus> {
        let store = self.store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || store.app_worker_status(&owner, &installation))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    }

    /// The refusal of an App that does not fit this Chariox, in the words of the side that
    /// needs the update. What the package says now wins over what an earlier start stored:
    /// an updated Chariox runs an App its predecessor refused as too new.
    async fn version_refusal(
        &self,
        owner: &str,
        installation: &str,
        status: Option<&crate::durable_state::app_worker_lifecycle::WorkerStatus>,
        explicit_person: bool,
    ) -> Option<DaemonError> {
        use crate::durable_state::app_active_release::ActiveReleaseError;
        let store = self.store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let refusal = tokio::task::spawn_blocking(move || {
            store.active_app_version_refusal(&owner, &installation)
        })
        .await
        .ok()
        .flatten();
        match refusal {
            Some(ActiveReleaseError::NeedsNewerChariox) => Some(app_start_failure_error(
                Some(NEWER_APP_FAILURE),
                false,
                explicit_person,
            )),
            Some(_) => Some(app_needs_update_error(explicit_person)),
            None => status
                .is_some_and(|s| s.failure.as_deref() == Some(ACTIVE_CONTRACT_FAILURE))
                .then(|| app_needs_update_error(explicit_person)),
        }
    }
}

fn all_active_app_leases(
    control: &AppControlService,
) -> Vec<crate::runtime::app_worker::AppWorkerLease> {
    collect_all_pages(16, 256, |after, limit| {
        control.active_app_leases(after, limit)
    })
}

fn collect_all_pages<T, F>(page_size: usize, max_pages: usize, mut fetch: F) -> Vec<T>
where
    T: LeaseKey,
    F: FnMut(Option<(&str, &str)>, usize) -> Vec<T>,
{
    let mut all = Vec::new();
    let mut cursor: Option<(String, String)> = None;
    for _ in 0..max_pages {
        let after = cursor
            .as_ref()
            .map(|(owner, installation)| (owner.as_str(), installation.as_str()));
        let page = fetch(after, page_size);
        let count = page.len();
        if let Some(last) = page.last() {
            cursor = Some((
                last.lease_owner().to_owned(),
                last.lease_installation().to_owned(),
            ));
        }
        all.extend(page);
        if count < page_size {
            break;
        }
    }
    all
}

trait LeaseKey {
    fn lease_owner(&self) -> &str;
    fn lease_installation(&self) -> &str;
}

impl LeaseKey for crate::runtime::app_worker::AppWorkerLease {
    fn lease_owner(&self) -> &str {
        self.owner()
    }
    fn lease_installation(&self) -> &str {
        self.catalog().installation_id()
    }
}

fn is_foreground_visible(control: &AppControlService, owner: &str, installation: &str) -> bool {
    if !control.has_visible_app_view(owner, installation) {
        return false;
    }
    let leases = all_active_app_leases(control);
    let mut best: Option<(u64, String)> = None;
    for lease in leases {
        if lease.owner() != owner {
            continue;
        }
        let inst = lease.catalog().installation_id();
        if !control.has_visible_app_view(owner, inst) {
            continue;
        }
        let key = (lease.last_used_seq(), inst.to_owned());
        if best.as_ref().is_none_or(|cur| key > *cur) {
            best = Some(key);
        }
    }
    best.is_some_and(|(_, inst)| inst == installation)
}

struct EvictionCandidate<'a> {
    owner: &'a str,
    installation: &'a str,
    last_used_seq: u64,
    has_visible_view: bool,
    delivering: bool,
}

/// Picks one worker to suspend under real memory pressure:
/// 1. Apps with NO visible window on ANY attached client, LRU first (even if
///    used more recently than a visible App);
/// 2. Only when no hidden Apps remain, Apps visible somewhere, LRU first;
/// 3. The App in front (highest `last_used_seq` among visible Apps for its
///    owner) and `target` are NEVER chosen during background pressure sweeps;
///    when `target_takes_foreground` is true, `target` is taking the foreground
///    for `target.0`, so `target.0`'s previous foreground App may be paused to
///    make room for it.
fn eviction_victim(
    candidates: &[EvictionCandidate<'_>],
    target: (&str, &str),
    target_takes_foreground: bool,
    busy: impl Fn(&str, &str) -> bool,
) -> Option<usize> {
    // Identify each owner's foreground visible App (most recently used visible App).
    let mut foreground_by_owner: HashMap<&str, (u64, &str)> = HashMap::new();
    for candidate in candidates {
        if !candidate.has_visible_view {
            continue;
        }
        if target_takes_foreground && candidate.owner == target.0 {
            continue;
        }
        let key = (candidate.last_used_seq, candidate.installation);
        foreground_by_owner
            .entry(candidate.owner)
            .and_modify(|cur| {
                if key > *cur {
                    *cur = key;
                }
            })
            .or_insert(key);
    }
    candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            if (candidate.owner, candidate.installation) == target || candidate.delivering {
                return false;
            }
            if candidate.has_visible_view
                && foreground_by_owner
                    .get(candidate.owner)
                    .is_some_and(|(_, fg)| *fg == candidate.installation)
            {
                return false;
            }
            !busy(candidate.owner, candidate.installation)
        })
        .min_by_key(|(_, candidate)| (candidate.has_visible_view, candidate.last_used_seq))
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate<'a>(
        owner: &'a str,
        installation: &'a str,
        last_used_seq: u64,
        has_visible_view: bool,
    ) -> EvictionCandidate<'a> {
        EvictionCandidate {
            owner,
            installation,
            last_used_seq,
            has_visible_view,
            delivering: false,
        }
    }

    #[test]
    fn pressure_eviction_pauses_hidden_even_when_newer_then_older_visible_and_never_foreground() {
        let idle = |_: &str, _: &str| false;
        // Tier 1: a hidden App used VERY recently (seq 90) is paused BEFORE an old visible App (seq 5).
        let mixed = [
            candidate("alice", "old-visible", 5, true),
            candidate("alice", "front-visible", 50, true),
            candidate("alice", "recent-hidden", 90, false),
            candidate("alice", "older-hidden", 60, false),
        ];
        // Among hidden Apps, LRU (seq 60) goes before newer hidden (seq 90).
        assert_eq!(
            eviction_victim(&mixed, ("alice", "opening"), false, idle),
            Some(3)
        );
        // When older-hidden is busy, recent-hidden (seq 90) STILL goes before old-visible (seq 5)!
        let busy_older = |_: &str, inst: &str| inst == "older-hidden";
        assert_eq!(
            eviction_victim(&mixed, ("alice", "opening"), false, busy_older),
            Some(2)
        );
        // Tier 2: once NO hidden Apps remain, oldest non-foreground visible App goes first.
        let all_visible = [
            candidate("alice", "visible-1", 10, true),
            candidate("alice", "visible-2", 20, true),
            candidate("alice", "in-front", 30, true),
        ];
        assert_eq!(
            eviction_victim(&all_visible, ("alice", "opening"), false, idle),
            Some(0)
        );
        // Tier 3: the App in front (highest seq among visible Apps) is NEVER paused during
        // background pressure sweeps (`target_takes_foreground = false`).
        let only_front = [candidate("alice", "in-front", 30, true)];
        assert_eq!(eviction_victim(&only_front, ("", ""), false, idle), None);
        assert_eq!(
            eviction_victim(&only_front, ("alice", "opening"), false, idle),
            None
        );
        // Row 2225: when a NEW visible App opens in front for the same owner, it supersedes the
        // owner's previous foreground App (e.g. Mail pauses to Dormant so Calendar can start),
        // while another owner's sole foreground App stays protected.
        assert_eq!(
            eviction_victim(&only_front, ("alice", "calendar"), true, idle),
            Some(0)
        );
        let other_owner_front = [candidate("bob", "in-front", 30, true)];
        assert_eq!(
            eviction_victim(&other_owner_front, ("alice", "calendar"), true, idle),
            None
        );
        // Target itself is never chosen.
        assert_eq!(
            eviction_victim(&mixed[2..], ("alice", "older-hidden"), true, idle),
            Some(0)
        );
        assert_eq!(eviction_victim(&[], ("x", "y"), false, idle), None);
    }

    #[test]
    fn paging_enumerates_live_apps_past_the_16_entry_page_limit() {
        #[derive(Clone)]
        struct Entry {
            owner: String,
            installation: String,
            seq: u64,
            visible: bool,
        }
        impl LeaseKey for Entry {
            fn lease_owner(&self) -> &str {
                &self.owner
            }
            fn lease_installation(&self) -> &str {
                &self.installation
            }
        }
        // 18 live Apps: entries 01..=16 are all visible; entry 17 (beyond page 1) is hidden.
        let mut all_entries: Vec<Entry> = (1..=18)
            .map(|i| Entry {
                owner: "alice".into(),
                installation: format!("app-{i:02}"),
                seq: i as u64,
                visible: i <= 16 || i == 18,
            })
            .collect();
        all_entries.sort_by(|a, b| {
            (a.owner.as_str(), a.installation.as_str())
                .cmp(&(b.owner.as_str(), b.installation.as_str()))
        });
        let collected = collect_all_pages(16, 256, |after, limit| {
            all_entries
                .iter()
                .filter(|e| after.is_none_or(|a| (e.owner.as_str(), e.installation.as_str()) > a))
                .take(limit.min(16))
                .cloned()
                .collect()
        });
        assert_eq!(collected.len(), 18, "must collect all entries past page 1");
        let candidates: Vec<_> = collected
            .iter()
            .map(|e| EvictionCandidate {
                owner: e.owner.as_str(),
                installation: e.installation.as_str(),
                last_used_seq: e.seq,
                has_visible_view: e.visible,
                delivering: false,
            })
            .collect();
        let victim = eviction_victim(&candidates, ("alice", "opening"), false, |_, _| false);
        assert_eq!(
            victim.map(|idx| candidates[idx].installation),
            Some("app-17"),
            "hidden app-17 past the 16-entry page boundary must be chosen ahead of visible Apps 01..=16"
        );
    }
}

/// Background/agent on-demand activation starts an enabled worker (including a
/// failed worker once its restart backoff has elapsed, up to quarantine); user
/// stops (`desired_running == false`) never start on demand.
fn starts_on_demand(
    status: Option<&crate::durable_state::app_worker_lifecycle::WorkerStatus>,
    now_ms: u64,
) -> bool {
    use crate::durable_state::app_worker_lifecycle::{restart_allowed, WorkerPhase};
    status.is_some_and(|status| {
        if !status.desired_running {
            return false;
        }
        match status.phase {
            WorkerPhase::Failed => restart_allowed(status, now_ms),
            _ => true,
        }
    })
}

#[cfg(test)]
mod on_demand_tests {
    use super::{
        app_start_failure_error, classify_app_start_failure, starts_on_demand, view_start_error,
        AppStartAction,
    };
    use crate::durable_state::app_worker_lifecycle::{WorkerPhase, WorkerStatus};
    use crate::error::DaemonError;

    fn status(phase: WorkerPhase, desired_running: bool, failures: u32) -> WorkerStatus {
        WorkerStatus {
            generation: 1,
            attempt: "attempt".into(),
            phase,
            desired_running,
            dormant: false,
            failure: (phase == WorkerPhase::Failed).then(|| "app_worker_exited".into()),
            updated_ms: 10_000,
            failures,
        }
    }

    #[test]
    fn failed_workers_restart_on_demand_after_backoff_until_quarantine_but_user_stops_never_do() {
        let now_before_backoff = 10_500;
        let now_after_backoff = 11_000;
        // Stopped by a kernel restart (or never started by recovery): start it.
        assert!(starts_on_demand(
            Some(&status(WorkerPhase::Stopped, true, 0)),
            now_before_backoff
        ));
        // A start that never completed, after the caller waited for it.
        assert!(starts_on_demand(
            Some(&status(WorkerPhase::Starting, true, 0)),
            now_before_backoff
        ));
        assert!(!starts_on_demand(
            Some(&status(WorkerPhase::Stopped, false, 0)),
            now_after_backoff
        ));
        // Background on-demand respects backoff and quarantine.
        assert!(!starts_on_demand(
            Some(&status(WorkerPhase::Failed, true, 1)),
            now_before_backoff
        ));
        assert!(starts_on_demand(
            Some(&status(WorkerPhase::Failed, true, 1)),
            now_after_backoff
        ));
        assert!(!starts_on_demand(
            Some(&status(WorkerPhase::Failed, true, 4)),
            u64::MAX / 2
        ));
        assert!(!starts_on_demand(None, now_after_backoff));
        assert!(classify_app_start_failure(Some("app_worker_exited"), false)
            .agent_message
            .contains("exited unexpectedly"));
        assert!(
            classify_app_start_failure(Some("app_worker_memory_limit"), false)
                .page_sentence
                .contains("memory")
        );
    }

    #[test]
    fn row_2978_person_gets_one_short_plain_sentence_and_action_while_agent_keeps_exact_code() {
        let codes = [
            "app_lifecycle_registration",
            "app_lifecycle_registration_cancelled",
            "app_lifecycle_registration_deadline",
            "app_lifecycle_health",
            "app_lifecycle_startup",
            "app_lifecycle_preparation",
            "app_lifecycle_storage",
            "app_lifecycle_busy",
            "app_lifecycle_live_limit",
            "app_lifecycle_stopped",
            "app_lifecycle_quarantined",
            "app_lifecycle_restart_deferred",
            "app_lifecycle_authority",
            "app_lifecycle_notification",
            "app_lifecycle_notification_not_dispatched",
            "app_lifecycle_supervisor",
            "app_lifecycle_deadline",
            "app_lifecycle_deadline_claim",
            "app_lifecycle_deadline_prepare",
            "app_lifecycle_deadline_commit",
            "app_worker_exited",
            "app_worker_memory_limit",
            "app_worker_custom_memory_oom",
            "app_wasm_runtime",
            "app_wasm_containment",
            "app_wasm_migration_snapshot",
            "app_aot_busy",
            "app_aot_limit",
            "app_aot_store",
            "app_aot_compile",
            "app_aot_integrity",
            "app_aot_incompatible",
            "app_install_node_runtime_unavailable",
            "app_install_node_configured_unusable",
            "app_install_package_incompatible_contract",
            "app_install_package_incompatible_contract_app_older",
            "app_install_package_incompatible_contract_app_newer",
            "app_install_node_package_requires_rebuild",
            "app_update_migration_failed_BAD_ROW",
            "app_lifecycle_unknown_future_code",
        ];
        for code in codes {
            for deferred in [false, true] {
                let outcome = classify_app_start_failure(Some(code), deferred);
                for text in [outcome.page_sentence, outcome.agent_message.as_ref()] {
                    assert!(
                        !text.contains(code)
                            && !text.contains("app_lifecycle_")
                            && !text.contains("app_worker_")
                            && !text.contains("app_wasm_")
                            && !text.contains("app_aot_")
                            && !text.contains("app_install_")
                            && !text.contains("app_update_")
                            && !text.contains('(')
                            && !text.contains("App runtime")
                            && !text.contains("isolate")
                            && !text.contains("set up properly"),
                        "jargon or internal code leaked for {code} (deferred={deferred}): {text}"
                    );
                }
                // Page copy stays one short sentence (button carries the next step).
                assert!(
                    outcome.page_sentence.matches(". ").count() == 0,
                    "page_sentence must stay one short sentence for {code}: {}",
                    outcome.page_sentence
                );
                // Agent copy keeps the next step.
                assert!(
                    outcome.agent_message.contains("Try")
                        || outcome.agent_message.contains("Update")
                        || outcome.agent_message.contains("Start")
                        || outcome.agent_message.contains("Settings")
                        || outcome.agent_message.contains("Store")
                        || outcome.agent_message.contains("Install")
                        || outcome.agent_message.contains("Close")
                        || outcome.agent_message.contains("Wait")
                        || outcome.agent_message.contains("Check"),
                    "missing next step in agent_message for {code} (deferred={deferred}): {}",
                    outcome.agent_message
                );
            }
        }

        // Person gets the structured action code and one short sentence; never guesses an update for an unknown fault.
        match app_start_failure_error(Some("app_lifecycle_registration"), false, true) {
            DaemonError::RelayTransport { code, message, .. } => {
                assert_eq!(code, "APP_START_RETRY");
                assert_eq!(message, "The App did not finish starting.");
            }
            other => panic!("expected RelayTransport for person, got {other:?}"),
        }
        assert_eq!(
            view_start_error("app_lifecycle_unknown_future_code"),
            ("APP_START_RETRY", "The App did not finish starting.")
        );
        assert_eq!(
            view_start_error("app_lifecycle_stopped"),
            ("APP_START_STOPPED", "The App is stopped.")
        );
        assert_eq!(
            view_start_error("app_lifecycle_authority"),
            (
                "APP_START_OPEN_SETTINGS",
                "This App's publisher is not trusted on this machine."
            )
        );
        assert_eq!(
            view_start_error("app_install_package_incompatible_contract_app_newer"),
            (
                "APP_START_UPDATE_MACHINE",
                "Chariox on this machine needs an update to run this App."
            )
        );
        assert_eq!(
            classify_app_start_failure(
                Some("app_install_package_incompatible_contract_app_older"),
                false
            )
            .action,
            AppStartAction::UpdateApp
        );

        // Agent keeps the exact internal failure code in RelayTransport.code while the sentence stays plain.
        match app_start_failure_error(Some("app_lifecycle_registration"), false, false) {
            DaemonError::RelayTransport { code, message, .. } => {
                assert_eq!(code, "app_lifecycle_registration");
                assert!(!message.contains("app_lifecycle_registration"));
                assert!(message.contains("Try starting it again"));
            }
            other => panic!("expected RelayTransport for agent, got {other:?}"),
        }
        match app_start_failure_error(Some("app_worker_exited"), false, false) {
            DaemonError::RelayTransport { code, message, .. } => {
                assert_eq!(code, "app_worker_exited");
                assert!(message.contains("exited unexpectedly"));
            }
            other => panic!("expected RelayTransport for agent, got {other:?}"),
        }
        match app_start_failure_error(
            Some("app_install_package_incompatible_contract"),
            false,
            false,
        ) {
            DaemonError::RelayTransport { code, message, .. } => {
                assert_eq!(code, "app_update_required");
                assert!(message.contains("Update it from the Store"));
            }
            other => panic!("expected RelayTransport for agent, got {other:?}"),
        }
        match app_start_failure_error(Some("app_install_node_runtime_unavailable"), false, false) {
            DaemonError::RelayTransport { code, message, .. } => {
                assert_eq!(code, "app_install_node_runtime_unavailable");
                assert!(message.contains("Install Node.js 22"));
            }
            other => panic!("expected RelayTransport for agent, got {other:?}"),
        }

        // Wire projection via map_kernel_error keeps the structured action code and plain
        // one-sentence message for the person, and preserves the exact internal code for agents.
        let person_mapped = crate::transport::kernel_protocol::map_kernel_error(
            &app_start_failure_error(Some("app_lifecycle_registration"), false, true),
        );
        assert_eq!(person_mapped.code, "APP_START_RETRY");
        assert_eq!(person_mapped.message, "The App did not finish starting.");
        let stopped_mapped = crate::transport::kernel_protocol::map_kernel_error(
            &app_start_failure_error(Some("app_lifecycle_stopped"), false, true),
        );
        assert_eq!(stopped_mapped.code, "APP_START_STOPPED");
        assert_eq!(stopped_mapped.message, "The App is stopped.");
        let authority_mapped = crate::transport::kernel_protocol::map_kernel_error(
            &app_start_failure_error(Some("app_lifecycle_authority"), false, true),
        );
        assert_eq!(authority_mapped.code, "APP_START_OPEN_SETTINGS");
        assert_eq!(
            authority_mapped.message,
            "This App's publisher is not trusted on this machine."
        );
        let machine_update_mapped =
            crate::transport::kernel_protocol::map_kernel_error(&app_start_failure_error(
                Some("app_install_package_incompatible_contract_app_newer"),
                false,
                true,
            ));
        assert_eq!(machine_update_mapped.code, "APP_START_UPDATE_MACHINE");
        assert_eq!(
            machine_update_mapped.message,
            "Chariox on this machine needs an update to run this App."
        );
        let agent_mapped = crate::transport::kernel_protocol::map_kernel_error(
            &app_start_failure_error(Some("app_lifecycle_registration"), false, false),
        );
        assert!(
            agent_mapped.message.contains("app_lifecycle_registration"),
            "agent wire error must preserve exact internal failure code: {}",
            agent_mapped.message
        );
    }

    #[test]
    fn row_2412_start_failure_distinguishes_older_and_newer_app_contract() {
        let contract = |code: &str| {
            let action = classify_app_start_failure(Some(code), false).action;
            let expected = if code.ends_with("_app_newer") {
                AppStartAction::UpdateMachine
            } else {
                AppStartAction::UpdateApp
            };
            assert_eq!(action, expected);
            super::super::store::app_install_failure_reason(code)
        };
        assert_eq!(
            contract("app_install_package_incompatible_contract_app_older"),
            "This App needs an update before it works with this version of Chariox."
        );
        assert_eq!(
            contract("app_install_package_incompatible_contract_app_newer"),
            "This App needs a newer version of Chariox. Update Chariox before installing it."
        );
        assert_eq!(
            contract("app_install_package_incompatible_contract"),
            "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version."
        );
    }

    /// Row 2978: a runner that is missing or breaks is this machine's fault. Both readers hear
    /// what is wrong and the next step; nobody is sent to the Store or told to rebuild the App.
    #[test]
    fn a_broken_runner_names_chariox_and_the_next_step_to_both_readers() {
        let outcome = classify_app_start_failure(Some("app_wasm_runtime"), false);
        assert_eq!(
            outcome.page_sentence,
            "Chariox on this machine cannot run Apps until it is reinstalled."
        );
        assert!(outcome
            .agent_message
            .contains("Chariox on this machine cannot run Apps"));
        assert!(outcome
            .agent_message
            .contains("Reinstall Chariox on this machine"));
        for text in [outcome.page_sentence, outcome.agent_message.as_ref()] {
            assert!(
                !text.contains("Store") && !text.contains("ebuild"),
                "{text}"
            );
        }
    }

    #[test]
    fn app_wasm_runtime_never_claims_machine_needs_update() {
        let outcome = classify_app_start_failure(Some("app_wasm_runtime"), false);
        assert_eq!(outcome.action, AppStartAction::Retry);
        assert!(!outcome.page_sentence.contains("needs an update"));
        assert!(!outcome.agent_message.contains("needs an update"));
    }

    #[test]
    fn app_wasm_containment_never_claims_machine_needs_update() {
        let outcome = classify_app_start_failure(Some("app_wasm_containment"), false);
        assert_eq!(outcome.action, AppStartAction::Retry);
        assert!(!outcome.page_sentence.contains("needs an update"));
        assert!(!outcome.agent_message.contains("needs an update"));
    }

    #[test]
    fn app_install_node_configured_unusable_never_claims_machine_needs_update() {
        let outcome =
            classify_app_start_failure(Some("app_install_node_configured_unusable"), false);
        assert_eq!(outcome.action, AppStartAction::Retry);
        assert!(!outcome.page_sentence.contains("needs an update"));
        assert!(!outcome.agent_message.contains("needs an update"));
    }

    #[test]
    fn app_aot_incompatible_never_claims_machine_needs_update() {
        let outcome = classify_app_start_failure(Some("app_aot_incompatible"), false);
        assert_eq!(outcome.action, AppStartAction::Retry);
        assert!(!outcome.page_sentence.contains("needs an update"));
        assert!(!outcome.agent_message.contains("needs an update"));
    }

    #[test]
    fn node_or_runtime_substring_never_claims_machine_needs_update() {
        for code in ["custom_node_fault", "custom_runtime_fault"] {
            let outcome = classify_app_start_failure(Some(code), false);
            assert_eq!(outcome.action, AppStartAction::Retry);
            assert!(!outcome.page_sentence.contains("needs an update"));
            assert!(!outcome.agent_message.contains("needs an update"));
        }
    }

    #[test]
    fn arbitrary_error_words_fall_through_to_generic_retry() {
        for code in [
            "custom_memory_fault",
            "custom_timeout_fault",
            "custom_deadline_fault",
            "app_worker_custom_memory_oom",
        ] {
            let outcome = classify_app_start_failure(Some(code), false);
            assert_eq!(outcome.action, AppStartAction::Retry);
            assert_eq!(
                outcome.page_sentence, "The App did not finish starting.",
                "word-substring match leaked for {code}"
            );
        }
        for code in [
            "app_lifecycle_deadline",
            "app_lifecycle_registration_deadline",
            "app_lifecycle_deadline_prepare",
            "app_worker_deadline",
            "app_operation_deadline",
        ] {
            let outcome = classify_app_start_failure(Some(code), false);
            assert_eq!(outcome.action, AppStartAction::Retry);
            assert_eq!(outcome.page_sentence, "The App took too long to start.");
        }
    }

    #[test]
    fn older_kernel_contract_or_version_mismatch_keeps_machine_update_sentence() {
        for code in [
            "app_install_package_incompatible_contract_app_newer",
            "app_install_package_incompatible_protocol",
            "app_install_package_incompatible_sdk",
            "app_install_package_unsupported_feature",
        ] {
            let outcome = classify_app_start_failure(Some(code), false);
            assert_eq!(outcome.action, AppStartAction::UpdateMachine);
            assert_eq!(
                outcome.page_sentence,
                "Chariox on this machine needs an update to run this App."
            );
            assert_eq!(
                view_start_error(code),
                (
                    "APP_START_UPDATE_MACHINE",
                    "Chariox on this machine needs an update to run this App."
                )
            );
        }
    }
}
