// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-owned App wakes: deliver due wakes to live workers and start stopped
//! workers on demand. The App needs no resident process to wait for a due time.
use super::KernelRuntimeState;
use crate::durable_state::app_wakes::{AppWakeOperation, AppWakeOutcome};
use crate::durable_state::app_worker_lifecycle::StartGate;
use crate::runtime::app_lifecycle::LifecycleError;
use crate::runtime::app_worker::DeliveryError;
use chariox_app_runtime::managed_state::DueWake;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

pub mod cadence;
use cadence::WakeCadence;

pub const PAGE: usize = 8;
/// A wake delivered this long after its due time is reported as overdue.
pub const OVERDUE_AFTER_MS: u64 = 60_000;
pub const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);
/// Waiting wakes step aside for this long so they cannot starve later ones.
pub const START_WAIT_MS: u64 = 2_000;
/// A user-stopped App keeps its wakes until the user starts it again.
pub const STOPPED_WAIT_MS: u64 = 60_000;
/// A worker with no use for this long stops (a tool call, an inbound event or
/// a wake armed during either; see `AppWorkerLease::deliver_wake`). Its tools
/// stay discoverable and its next use or due wake starts it again.
pub const IDLE_AFTER_MS: u64 = 10 * 60_000;

/// Outcome of one on-demand start request for an installation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start {
    /// Starting, admission busy or restart backoff: wait without an attempt.
    Pending,
    /// Every live worker slot is taken: wait without an attempt while the
    /// pass makes room, as a tool call does, by stopping an idle worker.
    AtLiveLimit,
    /// User stop or quarantine: keep work until an explicit Start, without attempts.
    UserStopped,
    /// Revocation, inactive installation or another start failure: bounded attempts.
    Refused,
}

/// What happens to one due item that was not delivered in this pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Settle {
    Delivered,
    /// Wait without spending an attempt.
    Postponed(u64),
    /// Spend one bounded attempt.
    Failed,
}

pub type Installations = BTreeSet<(String, String)>;
pub type DeliveryPlan<T> = (Vec<T>, Vec<(T, Settle)>, Installations);

/// Pure pass planning: deliver to live workers, start each stopped
/// installation at most once, and return deduplicated eviction requests.
pub fn plan<T>(
    due: Vec<T>,
    now_ms: u64,
    key: impl Fn(&T) -> (String, String),
    is_live: impl Fn(&T) -> bool,
    mut start: impl FnMut(&T) -> Start,
) -> DeliveryPlan<T> {
    let mut deliver = Vec::new();
    let mut records = Vec::new();
    let mut at_live_limit = BTreeSet::new();
    let mut started: BTreeMap<(String, String), Start> = BTreeMap::new();
    for item in due {
        if is_live(&item) {
            deliver.push(item);
            continue;
        }
        let outcome = *started.entry(key(&item)).or_insert_with(|| start(&item));
        if outcome == Start::AtLiveLimit {
            at_live_limit.insert(key(&item));
        }
        let settle = match outcome {
            Start::Pending | Start::AtLiveLimit => {
                Settle::Postponed(now_ms.saturating_add(START_WAIT_MS))
            }
            Start::UserStopped => Settle::Postponed(now_ms.saturating_add(STOPPED_WAIT_MS)),
            Start::Refused => Settle::Failed,
        };
        records.push((item, settle));
    }
    (deliver, records, at_live_limit)
}

/// Run both delivery pages before any idle-worker shutdown. Even a slow
/// shutdown cannot block the page's live work, including the inbox page.
pub async fn deliver_before_eviction<F: std::future::Future<Output = ()>>(
    wakes: impl std::future::Future<Output = (bool, Installations)>,
    inbox: impl std::future::Future<Output = (bool, Installations)>,
    mut evict: impl FnMut(String, String) -> F,
) -> bool {
    let (wakes_full, mut at_live_limit) = wakes.await;
    let (inbox_full, inbox_evictions) = inbox.await;
    at_live_limit.extend(inbox_evictions);
    for (owner, installation) in at_live_limit {
        evict(owner, installation).await;
    }
    wakes_full || inbox_full
}

/// A delivered item completes. A failed one waits without spending an
/// attempt while an update drained its worker (the new generation gets it);
/// any other failure, including the App's own handler error, counts.
/// A pass that filled its page and delivered something asks for another at
/// once: the rest of a backlog (an update's held work, events that arrived
/// while the kernel was down) would otherwise wait a periodic tick per page.
/// A page that only waited asks for nothing, so held work cannot spin.
pub fn page_wants_rerun(page: usize, delivered: usize) -> bool {
    page == PAGE && delivered > 0
}

pub fn after_delivery(delivered: bool, update_pending: bool, now_ms: u64) -> Settle {
    if delivered {
        Settle::Delivered
    } else if update_pending {
        Settle::Postponed(now_ms.saturating_add(START_WAIT_MS))
    } else {
        Settle::Failed
    }
}

pub fn wake_record(wake: DueWake, settle: Settle, now_ms: u64, reason: &str) -> AppWakeOperation {
    match settle {
        Settle::Delivered => AppWakeOperation::Delivered(wake),
        Settle::Postponed(until_ms) => AppWakeOperation::Postponed { wake, until_ms },
        Settle::Failed => AppWakeOperation::Failed {
            wake,
            now_ms,
            reason: reason.to_owned(),
        },
    }
}

impl KernelRuntimeState {
    /// One kernel-owned delivery lane, independent of transport reconciliation.
    /// Each bounded page settles before the next deadline is read. A due
    /// backlog drains immediately, without the maintenance pass throttle.
    pub async fn run_app_wake_scheduler(&self) {
        let Some(_scheduler) = self.app_control().reserve_wake_scheduler() else {
            return;
        };
        let mut cadence = WakeCadence::default();
        loop {
            self.owned.durable_state_store.wait_for_app_wake().await;
            let now_ms = crate::session::unix_epoch_ms();
            if self.app_control().folder_grants().has_pending_enrollment() {
                let folder_grants = self.app_control().folder_grants().clone();
                let _ = tokio::task::spawn_blocking(move || {
                    folder_grants.retry_pending_enrollments();
                })
                .await;
            }
            // Scheduled events share this lane: a stuck pass must not stop App wakes. Delivery is
            // durable and idempotent, so the next pass resumes whatever a timed-out one left.
            let _ = tokio::time::timeout(
                DELIVERY_TIMEOUT,
                self.poll_and_dispatch_scheduled_events(now_ms as i64),
            )
            .await;
            if !self.app_wake_pass(now_ms, &mut cadence).await {
                // A transient read/settlement error must not spin on the same
                // durable item or race its outstanding writer work.
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            tokio::task::yield_now().await;
        }
    }

    /// Coordinator wiring only: one bounded pass per reservation.
    pub fn schedule_app_maintenance_pump(&self) {
        self.begin_app_wake_pump(|pump, now_ms| pump.try_begin(now_ms));
    }

    /// Newly accepted work: deliver it now rather than on the next periodic
    /// tick, which an idle kernel runs only every five seconds.
    pub fn request_app_wake_pump(&self) {
        self.begin_app_wake_pump(|pump, now_ms| pump.try_begin_requested(now_ms));
    }

    pub fn begin_app_wake_pump(
        &self,
        begin: impl FnOnce(
            &crate::runtime::app_wake_pump::AppWakePump,
            u64,
        ) -> Option<crate::runtime::app_wake_pump::WakePass>,
    ) {
        if self.is_shutting_down() {
            return;
        }
        let now_ms = crate::session::unix_epoch_ms();
        if self
            .owned
            .durable_state_store
            .require_writer_healthy()
            .is_err()
        {
            return;
        }
        let Some(pass) = begin(self.app_control().wake_pump(), now_ms) else {
            return;
        };
        struct WakePumpScope {
            // Drop order: `runtime` drops its store handle BEFORE `pass` marks the pump idle.
            runtime: KernelRuntimeState,
            pass: crate::runtime::app_wake_pump::WakePass,
        }
        let mut scope = WakePumpScope {
            runtime: self.clone(),
            pass,
        };
        tokio::spawn(async move {
            let mut now_ms = now_ms;
            loop {
                if scope
                    .runtime
                    .app_control()
                    .folder_grants()
                    .has_pending_enrollment()
                {
                    let folder_grants = scope.runtime.app_control().folder_grants().clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        folder_grants.retry_pending_enrollments();
                    })
                    .await;
                }
                let _ = scope
                    .runtime
                    .poll_and_dispatch_scheduled_events(now_ms as i64)
                    .await;
                let wants_rerun = deliver_before_eviction(
                    async { (false, BTreeSet::new()) },
                    scope.runtime.app_inbox_pass(now_ms),
                    |owner, installation| {
                        let runtime = &scope.runtime;
                        async move {
                            runtime.evict_idle_app(&owner, &installation).await;
                        }
                    },
                )
                .await;
                if wants_rerun {
                    scope.pass.again();
                }
                scope.runtime.stop_idle_apps(now_ms).await;
                if scope.runtime.app_control().wake_pump().prune_due(now_ms) {
                    scope.runtime.prune_dormant_apps().await;
                }
                // Work accepted while this pass ran gets a pass of its own.
                let started_ms = now_ms;
                if !scope.pass.try_rerun(crate::session::unix_epoch_ms()) {
                    break;
                }
                let gap = crate::runtime::app_wake_pump::REQUESTED_GAP_MS
                    .saturating_sub(crate::session::unix_epoch_ms().saturating_sub(started_ms));
                if gap > 0
                    && scope
                        .pass
                        .sleep_unless_stopped(std::time::Duration::from_millis(gap))
                        .await
                {
                    break;
                }
                // Read after the handoff: the rerun's clock is never earlier
                // than an occurrence accepted before it, so that one is due.
                now_ms = crate::session::unix_epoch_ms();
            }
        });
    }

    /// Forget dormant catalogs whose installation may no longer start (revoked,
    /// paused, uninstalled or quarantined), so they leave the catalog and live cap.
    pub async fn prune_dormant_apps(&self) {
        let control = self.app_control().clone();
        let store = self.owned.durable_state_store.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for (owner, installation) in control.dormant_app_keys() {
                if matches!(
                    store.app_worker_start_gate(&owner, &installation),
                    Ok(StartGate::Refused | StartGate::Quarantined)
                ) {
                    control.forget_app_dormant(&owner, &installation);
                }
            }
        })
        .await;
    }

    pub async fn stop_idle_apps(&self, now_ms: u64) {
        let control = self.app_control();
        let idle: Vec<_> = control
            .active_app_leases(None, 16)
            .into_iter()
            .filter(|lease| lease.idle_ms(now_ms) >= IDLE_AFTER_MS)
            .collect();
        for lease in idle {
            let lifecycle = control.lifecycle().clone();
            let owner = lease.owner().to_owned();
            let catalog = lease.catalog().clone();
            drop(lease);
            let current = control.clone();
            let store = self.owned.durable_state_store.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let installation = catalog.installation_id().to_owned();
                lifecycle.request_idle_stop_blocking(&owner, catalog, || {
                    // Undelivered events need the live lease: not idle yet.
                    current
                        .active_app_lease(&owner, &installation)
                        .is_some_and(|lease| {
                            lease.idle_ms(crate::session::unix_epoch_ms()) >= IDLE_AFTER_MS
                        })
                        && !store.has_deliverable_app_events(&owner, &installation)
                        && !store.has_due_app_wakes(
                            &owner,
                            &installation,
                            crate::session::unix_epoch_ms(),
                        )
                })
            })
            .await;
        }
    }

    pub async fn app_wake_pass(&self, now_ms: u64, cadence: &mut WakeCadence) -> bool {
        let store = self.owned.durable_state_store.clone();
        let due = tokio::task::spawn_blocking(move || {
            store.app_wakes(AppWakeOperation::Due {
                now_ms,
                limit: PAGE,
            })
        })
        .await;
        let Ok(Ok(AppWakeOutcome::Due(due))) = due else {
            return false;
        };
        let Ok((deliver, planned, at_live_limit)) = self
            .plan_app_delivery(due, now_ms, |wake| {
                (wake.owner_id.clone(), wake.installation_id.clone())
            })
            .await
        else {
            return false;
        };
        let (deliver, mut records) = cadence.split(
            deliver,
            crate::session::unix_epoch_ms(),
            std::time::Instant::now(),
        );
        records.extend(
            planned
                .into_iter()
                .map(|(wake, settle)| wake_record(wake, settle, now_ms, "the App could not start")),
        );
        let control = self.app_control().clone();
        for wake in deliver {
            let overdue = now_ms.saturating_sub(wake.wake.due_at_ms) > OVERDUE_AFTER_MS;
            // The worker left since planning (drained for an update or
            // stopped): wait for the next one without spending an attempt.
            let Some(lease) = control.active_app_lease(&wake.owner_id, &wake.installation_id)
            else {
                records.push(AppWakeOperation::Postponed {
                    wake,
                    until_ms: now_ms.saturating_add(START_WAIT_MS),
                });
                continue;
            };
            cadence.record_attempt(&wake, std::time::Instant::now());
            let delivered = lease
                .deliver_wake(&wake.wake, overdue, wake.counts_as_use, DELIVERY_TIMEOUT)
                .await;
            // An idle stop began first: nothing reached the App.
            if matches!(delivered, Err(DeliveryError::NotAdmitted)) {
                records.push(AppWakeOperation::Postponed {
                    wake,
                    until_ms: now_ms.saturating_add(START_WAIT_MS),
                });
                continue;
            }
            let update_pending = delivered.is_err()
                && self
                    .app_update_pending(&wake.owner_id, &wake.installation_id)
                    .await;
            let reason = delivered
                .as_ref()
                .err()
                .map(ToString::to_string)
                .unwrap_or_default();
            records.push(wake_record(
                wake,
                after_delivery(delivered.is_ok(), update_pending, now_ms),
                now_ms,
                &reason,
            ));
        }
        let store = self.owned.durable_state_store.clone();
        let recorded = tokio::task::spawn_blocking(move || {
            let mut recorded = true;
            for record in records {
                recorded &= store.app_wakes(record).is_ok();
            }
            recorded
        })
        .await
        .unwrap_or(false);
        for (owner, installation) in at_live_limit {
            self.evict_idle_app(&owner, &installation).await;
        }
        recorded
    }

    /// Splits due work into items for live workers and items that wait,
    /// starting each stopped installation on demand at most once.
    pub async fn plan_app_delivery<T: Send + 'static>(
        &self,
        due: Vec<T>,
        now_ms: u64,
        key: fn(&T) -> (String, String),
    ) -> Result<DeliveryPlan<T>, tokio::task::JoinError> {
        let planning = self.app_control().clone();
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let lifecycle = planning.lifecycle().clone();
            plan(
                due,
                now_ms,
                key,
                |item| {
                    let (owner, installation) = key(item);
                    planning.active_app_lease(&owner, &installation).is_some()
                },
                |item| {
                    let (owner, installation) = key(item);
                    match lifecycle.start_on_demand_blocking(&owner, &installation, handle.clone())
                    {
                        Ok(_) | Err(LifecycleError::Busy | LifecycleError::RestartDeferred) => {
                            Start::Pending
                        }
                        Err(LifecycleError::LiveLimit) => Start::AtLiveLimit,
                        Err(LifecycleError::Stopped) => Start::UserStopped,
                        Err(LifecycleError::Quarantined) => {
                            planning.forget_app_dormant(&owner, &installation);
                            Start::UserStopped
                        }
                        Err(_) => {
                            planning.forget_app_dormant(&owner, &installation);
                            Start::Refused
                        }
                    }
                },
            )
        })
        .await
    }

    /// Whether an update of the installation is staged (not yet committed or
    /// aborted).
    pub async fn app_update_pending(&self, owner: &str, installation: &str) -> bool {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        tokio::task::spawn_blocking(move || {
            store
                .get_app_installation(&owner, &installation)
                .is_ok_and(|installation| installation.pending_generation.is_some())
        })
        .await
        .unwrap_or(false)
    }
}
