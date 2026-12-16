//! On-demand activation and real memory-pressure LRU suspension, shared by runtime callers.
use crate::{
    durable_state::DurableKernelStateStore, error::DaemonError,
    runtime::app_control::AppControlService,
};
use std::collections::HashMap;
use std::time::Duration;

pub(crate) async fn app_lease_on_demand(
    control: &AppControlService,
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
    OnDemandApps { control, store }
        .lease(owner, installation)
        .await
}
pub(crate) async fn evict_idle_app(
    control: &AppControlService,
    store: &DurableKernelStateStore,
    owner: &str,
    installation: &str,
) -> bool {
    OnDemandApps { control, store }
        .evict_idle_app(owner, installation)
        .await
}
struct OnDemandApps<'a> {
    control: &'a AppControlService,
    store: &'a DurableKernelStateStore,
}
fn unavailable() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "app.tools",
        message: "App operation is not currently available to this agent".into(),
    }
}

// Covers a queued victim suspend/drain plus preparation, startup and both
// 30 s reactivation callbacks. Each callback still has its own shorter cap.
const ON_DEMAND_START: Duration = Duration::from_secs(180);
const EVICTION_RETRY: Duration = Duration::from_secs(1);

impl OnDemandApps<'_> {
    /// Dormant Apps and workers that should run after recovery start on demand.
    /// Pending starts wait for publication; user stops and failures stay refused.
    async fn lease(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<crate::runtime::app_worker::AppWorkerLease, DaemonError> {
        let control = self.control;
        if let Some(lease) = control.active_app_lease(owner, installation) {
            return Ok(lease);
        }
        let deadline = tokio::time::Instant::now() + ON_DEMAND_START;
        if !control.is_app_dormant(owner, installation) {
            if let Some(lease) = control
                .wait_for_app_lease(owner, installation, deadline)
                .await
            {
                return Ok(lease);
            }
            let status = self.app_worker_status(owner, installation).await;
            if !starts_on_demand(status.as_ref()) {
                return Err(unavailable());
            }
        }
        let mut started = false;
        let mut next_eviction = tokio::time::Instant::now();
        let mut eviction_queued = false;
        loop {
            if let Some(lease) = control.active_app_lease(owner, installation) {
                return Ok(lease);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(unavailable());
            }
            if !started {
                let lifecycle = control.lifecycle().clone();
                let (start_owner, start_installation) = (owner.to_owned(), installation.to_owned());
                let handle = tokio::runtime::Handle::current();
                match tokio::task::spawn_blocking(move || {
                    lifecycle.start_on_demand_blocking(&start_owner, &start_installation, handle)
                })
                .await
                .map_err(|_| unavailable())?
                {
                    Ok(_) => started = true,
                    // Transient contention (a concurrent start, preparation or
                    // admission) clears by itself: retry without evicting.
                    Err(crate::runtime::app_lifecycle::LifecycleError::Busy) => {}
                    // Real memory pressure: pause one LRU background (or non-foreground visible)
                    // App, wait for it to drain, then retry starting once memory frees up.
                    Err(crate::runtime::app_lifecycle::LifecycleError::LiveLimit) => {
                        if tokio::time::Instant::now() >= next_eviction {
                            next_eviction = tokio::time::Instant::now() + EVICTION_RETRY;
                            let queued = self.evict_idle_app(owner, installation).await;
                            let draining = control.lifecycle().has_pending_idle_stop();
                            if !queued && !eviction_queued && !draining {
                                return Err(unavailable());
                            }
                            eviction_queued = queued || draining;
                        }
                    }
                    Err(_) => {
                        control.forget_app_dormant(owner, installation);
                        return Err(unavailable());
                    }
                }
            } else if self.app_start_failed(owner, installation).await {
                control.forget_app_dormant(owner, installation);
                return Err(unavailable());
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
    ///    `target`: NEVER paused.
    async fn evict_idle_app(&self, owner: &str, installation: &str) -> bool {
        let control = self.control.clone();
        let mut leases = control.active_app_leases(None, 256);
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

    async fn app_start_failed(&self, owner: &str, installation: &str) -> bool {
        self.app_worker_status(owner, installation)
            .await
            .is_some_and(|status| {
                status.phase == crate::durable_state::app_worker_lifecycle::WorkerPhase::Failed
            })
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
}

fn is_foreground_visible(control: &AppControlService, owner: &str, installation: &str) -> bool {
    if !control.has_visible_app_view(owner, installation) {
        return false;
    }
    let leases = control.active_app_leases(None, 256);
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
///    owner) and `target` are NEVER chosen.
fn eviction_victim(
    candidates: &[EvictionCandidate<'_>],
    target: (&str, &str),
    busy: impl Fn(&str, &str) -> bool,
) -> Option<usize> {
    // Identify each owner's foreground visible App (most recently used visible App).
    let mut foreground_by_owner: HashMap<&str, (u64, &str)> = HashMap::new();
    for candidate in candidates {
        if !candidate.has_visible_view {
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
        assert_eq!(eviction_victim(&mixed, ("alice", "opening"), idle), Some(3));
        // When older-hidden is busy, recent-hidden (seq 90) STILL goes before old-visible (seq 5)!
        let busy_older = |_: &str, inst: &str| inst == "older-hidden";
        assert_eq!(
            eviction_victim(&mixed, ("alice", "opening"), busy_older),
            Some(2)
        );
        // Tier 2: once NO hidden Apps remain, oldest non-foreground visible App goes first.
        let all_visible = [
            candidate("alice", "visible-1", 10, true),
            candidate("alice", "visible-2", 20, true),
            candidate("alice", "in-front", 30, true),
        ];
        assert_eq!(
            eviction_victim(&all_visible, ("alice", "opening"), idle),
            Some(0)
        );
        // Tier 3: the App in front (highest seq among visible Apps) is NEVER paused.
        let only_front = [candidate("alice", "in-front", 30, true)];
        assert_eq!(
            eviction_victim(&only_front, ("alice", "opening"), idle),
            None
        );
        // Target itself is never chosen.
        assert_eq!(
            eviction_victim(&mixed[2..], ("alice", "older-hidden"), idle),
            Some(0)
        );
        assert_eq!(eviction_victim(&[], ("x", "y"), idle), None);
    }
}

/// A worker that should be running but has none starts on demand; a user
/// stop (not desired) or a failed worker (restart backoff, quarantine) never.
fn starts_on_demand(
    status: Option<&crate::durable_state::app_worker_lifecycle::WorkerStatus>,
) -> bool {
    status.is_some_and(|status| {
        status.desired_running
            && status.phase != crate::durable_state::app_worker_lifecycle::WorkerPhase::Failed
    })
}

#[cfg(test)]
mod on_demand_tests {
    use super::starts_on_demand;
    use crate::durable_state::app_worker_lifecycle::{WorkerPhase, WorkerStatus};

    fn status(phase: WorkerPhase, desired_running: bool) -> WorkerStatus {
        WorkerStatus {
            generation: 1,
            attempt: "attempt".into(),
            phase,
            desired_running,
            dormant: false,
            failure: None,
            updated_ms: 1,
            failures: 0,
        }
    }

    #[test]
    fn a_worker_that_should_run_starts_on_demand_but_a_user_stop_or_failure_never_does() {
        // Stopped by a kernel restart (or never started by recovery): start it.
        assert!(starts_on_demand(Some(&status(WorkerPhase::Stopped, true))));
        // A start that never completed, after the caller waited for it.
        assert!(starts_on_demand(Some(&status(WorkerPhase::Starting, true))));
        assert!(!starts_on_demand(Some(&status(
            WorkerPhase::Stopped,
            false
        ))));
        assert!(!starts_on_demand(Some(&status(WorkerPhase::Failed, true))));
        assert!(!starts_on_demand(None));
    }
}
