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
fn memory_pressure_unavailable() -> DaemonError {
    unavailable_with_message(
        "Not enough free memory to start the App right now. Close another App or try again.",
    )
}
fn user_stopped_unavailable() -> DaemonError {
    unavailable_with_message("The App is stopped. Start it in Settings to use it.")
}
fn authority_unavailable() -> DaemonError {
    unavailable_with_message(
        "This App cannot run because its installation is inactive or its publisher is not trusted.",
    )
}
fn is_node_unavailable_failure(failure: Option<&str>) -> bool {
    matches!(
        failure.map(str::trim),
        Some("app_install_node_runtime_unavailable" | "app_install_node_configured_unusable")
    )
}

fn format_app_start_failure(failure: Option<&str>, deferred: bool) -> String {
    let detail = failure.map(str::trim).filter(|value| !value.is_empty());
    match detail {
        Some(
            code @ ("app_install_node_runtime_unavailable"
            | "app_install_node_configured_unusable"
            | "app_wasm_runtime"
            | "app_wasm_containment"
            | "app_install_node_package_requires_rebuild"
            | "app_install_package_incompatible_contract"
            | "app_install_package_incompatible_contract_app_older"
            | "app_install_package_incompatible_contract_app_newer"
            | "app_aot_incompatible"
            | "app_aot_integrity"
            | "app_aot_compile"
            | "app_aot_busy"
            | "app_aot_limit"
            | "app_aot_store"),
        ) => super::store::app_install_failure_reason(code).into(),
        Some("app_worker_exited") => {
            if deferred {
                "The App stopped unexpectedly and is waiting a moment before restarting. Try again."
                    .into()
            } else {
                "The App failed to start because its process exited unexpectedly.".into()
            }
        }
        Some("app_worker_memory_limit") => "The App ran out of memory while starting.".into(),
        Some("app_lifecycle_authority") => {
            "This App cannot run because its publisher is not trusted.".into()
        }
        Some(reason) if reason.contains("memory") => {
            "The App ran out of memory while starting.".into()
        }
        Some(reason) if reason.contains("timeout") || reason.contains("deadline") => {
            "The App took too long to start. Try again.".into()
        }
        Some(reason) if reason.contains("node") || reason.contains("runtime") => {
            "The App runtime on this machine could not start this App.".into()
        }
        Some(reason) if !reason.contains(' ') && reason.contains('_') => {
            "The App failed to start. Try again.".into()
        }
        Some(reason) => format!("The App failed to start ({reason})."),
        None if deferred => {
            "The App stopped unexpectedly and is waiting a moment before restarting. Try again."
                .into()
        }
        None => "The App failed to start. Try again.".into(),
    }
}

const ACTIVE_CONTRACT_FAILURE: &str = "app_install_package_incompatible_contract";

fn app_needs_update_error() -> DaemonError {
    DaemonError::RelayTransport {
        operation: "app.tools",
        code: "app_update_required".into(),
        message: "This App needs an update for this version of Chariox. Update it from the Store, then try again.".into(),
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
            if explicit_person {
                if let Some(current) = self.app_worker_status(owner, installation).await {
                    if !current.desired_running {
                        control.forget_app_dormant(owner, installation);
                        return Err(user_stopped_unavailable());
                    }
                    if current.phase == WorkerPhase::Failed {
                        restart_failed_explicitly = true;
                    }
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
                && self
                    .app_needs_update(owner, installation, status.as_ref())
                    .await
            {
                return Err(app_needs_update_error());
            }
            let now_ms = crate::session::unix_epoch_ms();
            if let Some(ref current) = status {
                if !current.desired_running {
                    return Err(user_stopped_unavailable());
                }
                if current.phase == WorkerPhase::Failed {
                    if explicit_person {
                        restart_failed_explicitly = true;
                    } else if is_node_unavailable_failure(current.failure.as_deref()) {
                        let lifecycle = control.lifecycle().clone();
                        let node_ready =
                            tokio::task::spawn_blocking(move || lifecycle.node_runtime_available())
                                .await
                                .unwrap_or(false);
                        if node_ready {
                            restart_failed_explicitly = true;
                        } else {
                            return Err(unavailable_with_message(format_app_start_failure(
                                current.failure.as_deref(),
                                false,
                            )));
                        }
                    } else if !starts_on_demand(Some(current), now_ms) {
                        return Err(unavailable_with_message(format_app_start_failure(
                            current.failure.as_deref(),
                            !current.is_quarantined(),
                        )));
                    }
                }
            } else if !explicit_person {
                return Err(unavailable());
            } else {
                match self.app_start_gate(owner, installation).await {
                    Some(StartGate::Allowed) => {}
                    Some(StartGate::UserStopped) => return Err(user_stopped_unavailable()),
                    Some(StartGate::Refused) | None => return Err(authority_unavailable()),
                    Some(StartGate::RestartDeferred | StartGate::Quarantined) => {
                        restart_failed_explicitly = true;
                    }
                }
            }
        }
        let mut started_attempt: Option<String> = None;
        let mut next_eviction = tokio::time::Instant::now();
        let mut eviction_queued = false;
        let mut retried_node_recovery = false;
        loop {
            if let Some(lease) = control.active_app_lease(owner, installation) {
                return Ok(lease);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(unavailable_with_message(
                    "The App took too long to start. Try again.",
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
                                return Err(memory_pressure_unavailable());
                            }
                            eviction_queued = queued || draining;
                        }
                    }
                    Err(LifecycleError::IncompatibleContract) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(app_needs_update_error());
                    }
                    Err(LifecycleError::Stopped) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(user_stopped_unavailable());
                    }
                    Err(LifecycleError::Authority) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(authority_unavailable());
                    }
                    Err(
                        error @ (LifecycleError::RestartDeferred | LifecycleError::Quarantined),
                    ) => {
                        let status = self.app_worker_status(owner, installation).await;
                        let failure = status.as_ref().and_then(|s| s.failure.as_deref());
                        if failure == Some(ACTIVE_CONTRACT_FAILURE) {
                            return Err(app_needs_update_error());
                        }
                        if !retried_node_recovery && is_node_unavailable_failure(failure) {
                            let lifecycle = control.lifecycle().clone();
                            let node_ready = tokio::task::spawn_blocking(move || {
                                lifecycle.node_runtime_available()
                            })
                            .await
                            .unwrap_or(false);
                            if node_ready {
                                retried_node_recovery = true;
                                restart_failed_explicitly = true;
                                continue;
                            }
                        }
                        return Err(unavailable_with_message(format_app_start_failure(
                            failure,
                            matches!(error, LifecycleError::RestartDeferred),
                        )));
                    }
                    Err(other) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(unavailable_with_message(format_app_start_failure(
                            Some(&other.to_string()),
                            false,
                        )));
                    }
                }
            } else if !control.lifecycle().has_pending_owner(owner, installation) {
                if let Some(lease) = control.active_app_lease(owner, installation) {
                    return Ok(lease);
                }
                if let Some(status) = self.app_worker_status(owner, installation).await {
                    if !status.desired_running {
                        control.forget_app_dormant(owner, installation);
                        return Err(user_stopped_unavailable());
                    }
                    if status.phase == WorkerPhase::Failed
                        && started_attempt
                            .as_deref()
                            .is_none_or(|attempt| status.attempt == attempt)
                    {
                        control.forget_app_dormant(owner, installation);
                        if self
                            .app_needs_update(owner, installation, Some(&status))
                            .await
                        {
                            return Err(app_needs_update_error());
                        }
                        return Err(unavailable_with_message(format_app_start_failure(
                            status.failure.as_deref(),
                            false,
                        )));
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

    async fn app_needs_update(
        &self,
        owner: &str,
        installation: &str,
        status: Option<&crate::durable_state::app_worker_lifecycle::WorkerStatus>,
    ) -> bool {
        if status.is_some_and(|s| s.failure.as_deref() == Some(ACTIVE_CONTRACT_FAILURE)) {
            return true;
        }
        let store = self.store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || store.active_app_needs_update(&owner, &installation))
            .await
            .unwrap_or(false)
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
    use super::{format_app_start_failure, starts_on_demand};
    use crate::durable_state::app_worker_lifecycle::{WorkerPhase, WorkerStatus};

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
        assert!(format_app_start_failure(Some("app_worker_exited"), false)
            .contains("exited unexpectedly"));
        assert!(
            format_app_start_failure(Some("app_worker_memory_limit"), false).contains("memory")
        );
    }

    #[test]
    fn row_2412_start_failure_distinguishes_older_and_newer_app_contract() {
        assert_eq!(
            format_app_start_failure(
                Some("app_install_package_incompatible_contract_app_older"),
                false
            ),
            "This App needs an update before it works with this version of Chariox."
        );
        assert_eq!(
            format_app_start_failure(
                Some("app_install_package_incompatible_contract_app_newer"),
                false
            ),
            "This App needs a newer version of Chariox. Update Chariox before installing it."
        );
        assert_eq!(
            format_app_start_failure(Some("app_install_package_incompatible_contract"), false),
            "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version."
        );
    }

    #[test]
    fn row_3118_start_failure_uses_plain_node_wording_without_raw_codes() {
        let missing = format_app_start_failure(Some("app_install_node_runtime_unavailable"), false);
        assert_eq!(
            missing,
            "This machine has no Node.js 22 or newer that Chariox can use. Run Chariox Setup's repair on this machine (Setup brings its own) or install Node.js 22 or newer, then try again."
        );
        assert!(!missing.contains("app_"));

        let configured =
            format_app_start_failure(Some("app_install_node_configured_unusable"), false);
        assert!(configured.contains("CHARIOX_NODE_BIN"));
        assert!(!configured.contains("app_"));

        let aot = format_app_start_failure(Some("app_aot_incompatible"), false);
        assert!(!aot.contains("app_aot_incompatible"));
        assert!(!aot.contains("app_"));

        let unknown_code = format_app_start_failure(Some("app_lifecycle_registration"), false);
        assert_eq!(unknown_code, "The App failed to start. Try again.");
        assert!(!unknown_code.contains("app_"));
    }
}
