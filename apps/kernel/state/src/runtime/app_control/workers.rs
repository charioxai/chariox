// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Bounded discovery of actual activated process owners. These weak projections
//! never keep a process alive or grant an agent permission to invoke its tools.
use super::AppControlService;
use crate::runtime::app_worker::{ActivatedApp, AppWorkerError, AppWorkerLease};
use chariox_app_runtime::app_outbox::EventCatalog;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

const MAX_PROJECTIONS: usize = 64;
/// Bound on remembered (agent, App) listing omissions.
const MAX_UNLISTED: usize = 4096;
type Key = (String, String);
struct Dormant {
    catalog: Arc<EventCatalog>,
    configuration: serde_json::Value,
    suspended: bool,
}
/// Live worker projections, plus the verified catalogs of Apps stopped while
/// idle. A dormant catalog keeps tools discoverable; invoking one starts the
/// App on demand. Current generation and signer are rechecked before use.
/// The third part remembers which agents' tool listings left a bound App
/// out; the fourth signals when such an App starts.
#[derive(Clone, Default)]
pub struct ActiveWorkers(
    Arc<Mutex<BTreeMap<Key, ActivatedApp>>>,
    Arc<Mutex<BTreeMap<Key, Dormant>>>,
    Arc<Mutex<Unlisted>>,
    Arc<tokio::sync::Notify>,
);

/// Agents whose App tool listing left out a bound App (it neither ran nor
/// could start then). When that App starts, they are due a catalog refresh,
/// once per omission.
#[derive(Default)]
struct Unlisted {
    by_app: BTreeMap<Key, BTreeSet<String>>,
    len: usize,
    due: BTreeSet<String>,
    due_owners: BTreeSet<String>,
}

impl ActiveWorkers {
    pub fn note_unlisted(&self, owner: &str, installation: &str, agent: &str) {
        let Ok(mut unlisted) = self.2.lock() else {
            return;
        };
        let key = (owner.to_owned(), installation.to_owned());
        if unlisted
            .by_app
            .get(&key)
            .is_some_and(|agents| agents.contains(agent))
        {
            return;
        }
        if unlisted.len >= MAX_UNLISTED {
            tracing::debug!(
                installation,
                agent,
                "listing omissions at their bound; this App's start will not refresh the agent"
            );
            return;
        }
        unlisted
            .by_app
            .entry(key)
            .or_default()
            .insert(agent.to_owned());
        unlisted.len += 1;
    }
    pub fn forget_unlisted(&self, owner: &str, installation: &str, agent: &str) {
        let Ok(mut unlisted) = self.2.lock() else {
            return;
        };
        let key = (owner.to_owned(), installation.to_owned());
        let Some(agents) = unlisted.by_app.get_mut(&key) else {
            return;
        };
        if agents.remove(agent) {
            if agents.is_empty() {
                unlisted.by_app.remove(&key);
            }
            unlisted.len -= 1;
        }
    }
    /// The App runs now: agents whose listing left it out are due a refresh; if it was not
    /// already listed via a dormant catalog, the owner's eligible assistants are due one too.
    fn started(&self, key: &Key, was_dormant: bool) {
        let Ok(mut unlisted) = self.2.lock() else {
            return;
        };
        let mut notify = false;
        if let Some(agents) = unlisted.by_app.remove(key) {
            unlisted.len -= agents.len();
            unlisted.due.extend(agents);
            notify = true;
        }
        if !was_dormant {
            unlisted.due_owners.insert(key.0.clone());
            notify = true;
        }
        drop(unlisted);
        if notify {
            self.3.notify_one();
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_unlisted(&self, owner: &str, installation: &str, agent: &str) -> bool {
        self.2
            .lock()
            .unwrap()
            .by_app
            .get(&(owner.to_owned(), installation.to_owned()))
            .is_some_and(|agents| agents.contains(agent))
    }
    pub fn take_due(&self) -> Vec<String> {
        self.2.lock().map_or_else(
            |_| Vec::new(),
            |mut unlisted| std::mem::take(&mut unlisted.due).into_iter().collect(),
        )
    }
    pub fn take_due_owners(&self) -> Vec<String> {
        self.2.lock().map_or_else(
            |_| Vec::new(),
            |mut unlisted| {
                std::mem::take(&mut unlisted.due_owners)
                    .into_iter()
                    .collect()
            },
        )
    }
    pub fn due_signal(&self) -> Arc<tokio::sync::Notify> {
        self.3.clone()
    }
    /// The old owner's Apps now belong to `new`: their idle-stopped entries
    /// follow with their suspension and configuration, and listing omissions
    /// are noted again by the next listing. A catalog captured the old owner's
    /// trust binding, so `rebuild` compiles it again under the new owner; an
    /// entry it cannot rebuild is dropped and discovery seeds it afresh.
    /// Running workers are stopped by the lifecycle, not re-keyed here.
    pub fn enroll_owner(
        &self,
        old: &str,
        new: &str,
        rebuild: impl Fn(&str) -> Option<Arc<EventCatalog>>,
    ) {
        let moved: Vec<_> = match self.1.lock() {
            Ok(mut dormant) => {
                let keys: Vec<_> = dormant
                    .keys()
                    .filter(|(owner, _)| owner == old)
                    .cloned()
                    .collect();
                keys.into_iter()
                    .filter_map(|key| dormant.remove(&key).map(|entry| (key.1, entry)))
                    .collect()
            }
            Err(_) => Vec::new(),
        };
        // The store is read with no registry lock held.
        let rebuilt: Vec<_> = moved
            .into_iter()
            .filter_map(|(installation, mut entry)| {
                entry.catalog = rebuild(&installation)?;
                Some(((new.to_owned(), installation), entry))
            })
            .collect();
        if let Ok(mut dormant) = self.1.lock() {
            for (key, entry) in rebuilt {
                dormant.entry(key).or_insert(entry);
            }
        }
        if let Ok(mut unlisted) = self.2.lock() {
            let forgotten: Vec<_> = unlisted
                .by_app
                .keys()
                .filter(|(owner, _)| owner == old)
                .cloned()
                .collect();
            for key in forgotten {
                if let Some(agents) = unlisted.by_app.remove(&key) {
                    unlisted.len -= agents.len();
                }
            }
        }
    }
    fn is_dormant(&self, owner: &str, installation: &str) -> bool {
        self.1
            .lock()
            .is_ok_and(|dormant| dormant.contains_key(&(owner.to_owned(), installation.to_owned())))
    }
    fn forget_dormant(&self, owner: &str, installation: &str) {
        if let Ok(mut dormant) = self.1.lock() {
            dormant.remove(&(owner.to_owned(), installation.to_owned()));
        }
    }
}

/// Retained by lifecycle threads without retaining AppControl/the lifecycle
/// service itself. This avoids a service->thread->service shutdown cycle.
#[derive(Clone)]
pub struct AppWorkerPublisher {
    workers: ActiveWorkers,
    event_pump: crate::runtime::app_event_pump::AppEventPump,
    handoff: Option<crate::runtime::client_app_views::HandoffSlotHandle>,
    committed_requests: Arc<Mutex<Vec<(String, String)>>>,
}
impl AppWorkerPublisher {
    pub fn new(
        workers: ActiveWorkers,
        event_pump: crate::runtime::app_event_pump::AppEventPump,
    ) -> Self {
        Self {
            workers,
            event_pump,
            handoff: None,
            committed_requests: Arc::new(Mutex::new(Vec::new())),
        }
    }
    pub fn with_handoff(
        mut self,
        handoff: crate::runtime::client_app_views::HandoffSlotHandle,
    ) -> Self {
        self.handoff = Some(handoff);
        self
    }
    pub fn committed_requests_handle(&self) -> Arc<Mutex<Vec<(String, String)>>> {
        self.committed_requests.clone()
    }
    pub fn finalize_handoff_commit(
        &self,
        owner: &str,
        installation: &str,
        committed_generation: u64,
        request_id: Option<&str>,
    ) {
        if let Some(handoff) = self.handoff.as_ref().and_then(|slot| slot.get_existing()) {
            let _ = handoff.commit_handoff_for_request(
                owner,
                installation,
                committed_generation,
                request_id,
            );
        }
        if let Some(request_id) = request_id {
            if let Ok(mut queue) = self.committed_requests.lock() {
                queue.push((owner.to_owned(), request_id.to_owned()));
            }
        }
    }
    pub fn abort_handoff_precommit(
        &self,
        owner: &str,
        installation: &str,
        request_id: &str,
        reason: &str,
    ) {
        if let Some(handoff) = self.handoff.as_ref().and_then(|slot| slot.get_existing()) {
            let _ = handoff.abort_handoff_for_request(owner, installation, request_id, reason);
        }
    }
    pub fn fence_handoff_storage_error(
        &self,
        owner: &str,
        installation: &str,
        request_id: &str,
        reason: &str,
    ) {
        if let Some(handoff) = self.handoff.as_ref().and_then(|slot| slot.get_existing()) {
            let _ = handoff.fence_storage_error(owner, installation, Some(request_id), reason);
        }
    }
    pub fn claim_quiescent_handoff_for_lifecycle(
        &self,
        owner: &str,
        installation: &str,
        request_id: &str,
        base_generation: u64,
        expected_generation: u64,
    ) -> Result<Option<HandoffLifecycleClaim>, crate::runtime::app_lifecycle::LifecycleError> {
        let Some(slot) = &self.handoff else {
            return Ok(None);
        };
        let handoff = slot
            .get_or_reopen()
            .map_err(|_| crate::runtime::app_lifecycle::LifecycleError::Storage)?;
        match handoff
            .claim_quiescent_handoff_for_lifecycle(
                owner,
                installation,
                request_id,
                base_generation,
                expected_generation,
            )
            .map_err(|_| crate::runtime::app_lifecycle::LifecycleError::Storage)?
        {
            crate::runtime::client_app_view_handoff::LifecycleHandoffClaim::Claimed(token) => {
                Ok(Some(HandoffLifecycleClaim {
                    handoff,
                    owner: owner.to_owned(),
                    installation: installation.to_owned(),
                    token,
                    disarmed: false,
                }))
            }
            crate::runtime::client_app_view_handoff::LifecycleHandoffClaim::AlreadyCommitted => {
                Ok(None)
            }
            crate::runtime::client_app_view_handoff::LifecycleHandoffClaim::Busy => {
                Err(crate::runtime::app_lifecycle::LifecycleError::Busy)
            }
        }
    }
    pub(crate) fn require_quiescent_handoff_for_recovery(
        &self,
        owner: &str,
        installation: &str,
        request_id: &str,
        expected_generation: u64,
    ) -> Result<bool, ()> {
        let Some(slot) = &self.handoff else {
            return Ok(true);
        };
        let handoff = slot.get_or_reopen().map_err(|_| ())?;
        handoff
            .is_request_quiescent(owner, installation, request_id, expected_generation)
            .map_err(|_| ())
    }
    pub(crate) fn is_direct_update_blocked_for_recovery(
        &self,
        owner: &str,
        installation: &str,
        request_id: &str,
        expected_generation: u64,
    ) -> Result<bool, ()> {
        let Some(slot) = &self.handoff else {
            return Ok(false);
        };
        let handoff = slot.get_or_reopen().map_err(|_| ())?;
        handoff
            .is_direct_update_blocked(owner, installation, request_id, expected_generation)
            .map_err(|_| ())
    }
    pub fn publish(&self, owner: &str, worker: ActivatedApp) -> Result<(), AppWorkerError> {
        let lease = worker.lease(owner)?;
        let key = (
            lease.owner().to_owned(),
            lease.catalog().installation_id().to_owned(),
        );
        let mut workers = self
            .workers
            .0
            .lock()
            .map_err(|_| AppWorkerError::Unavailable)?;
        workers.retain(|(owner, _), worker| worker.lease(owner).is_ok());
        if workers.contains_key(&key) || workers.len() >= MAX_PROJECTIONS {
            return Err(AppWorkerError::Busy);
        }
        workers.insert(key.clone(), worker);
        drop(workers);
        let was_dormant = self
            .workers
            .1
            .lock()
            .ok()
            .is_some_and(|mut dormant| dormant.remove(&key).is_some());
        self.workers.started(&key, was_dormant);
        self.event_pump.wake();
        Ok(())
    }
    pub fn is_dormant(&self, owner: &str, installation: &str) -> bool {
        self.workers.is_dormant(owner, installation)
    }
    /// Seed a verified release for first-call discovery without claiming it
    /// previously ran or sending a resume callback on its first start.
    pub fn retain_dormant(&self, owner: &str, catalog: Arc<EventCatalog>) -> bool {
        let Ok(mut dormant) = self.workers.1.lock() else {
            return false;
        };
        let key = (owner.to_owned(), catalog.installation_id().to_owned());
        if dormant.contains_key(&key) {
            return true;
        }
        if dormant.len() >= MAX_PROJECTIONS {
            return false;
        }
        dormant.insert(
            key,
            Dormant {
                catalog,
                configuration: serde_json::Value::Null,
                suspended: false,
            },
        );
        true
    }
    pub fn is_suspended(&self, owner: &str, installation: &str) -> bool {
        self.workers.1.lock().is_ok_and(|dormant| {
            dormant
                .get(&(owner.to_owned(), installation.to_owned()))
                .is_some_and(|entry| entry.suspended)
        })
    }
    /// Last notified configuration, retained with the dormant catalog.
    pub fn dormant_configuration(
        &self,
        owner: &str,
        installation: &str,
    ) -> Option<serde_json::Value> {
        self.workers
            .1
            .lock()
            .ok()?
            .get(&(owner.into(), installation.into()))
            .filter(|d| d.suspended)
            .map(|d| d.configuration.clone())
    }
    /// Reserve bounded capacity before draining or invoking App code. Reserved
    /// catalogs remain discoverable while suspension is pending. Configuration
    /// and wake-pump keys remain commit-only until suspension succeeds.
    pub fn reserve_dormant(
        &self,
        owner: &str,
        catalog: Arc<EventCatalog>,
        configuration: serde_json::Value,
    ) -> Option<DormantReservation> {
        let mut dormant = self.workers.1.lock().ok()?;
        let key = (owner.to_owned(), catalog.installation_id().to_owned());
        if dormant.contains_key(&key) || dormant.len() >= MAX_PROJECTIONS {
            return None;
        }
        dormant.insert(
            key.clone(),
            Dormant {
                catalog,
                configuration,
                suspended: false,
            },
        );
        Some(DormantReservation {
            workers: self.workers.clone(),
            key,
            committed: false,
        })
    }
    pub fn forget_dormant(&self, owner: &str, installation: &str) {
        self.workers.forget_dormant(owner, installation);
    }
}

/// Transfers sole pre-spawn ownership of an active update handoff barrier to the
/// lifecycle start holding the per-installation operation guard. Dropping without
/// `disarm()` aborts only this exact claimed barrier.
pub struct HandoffLifecycleClaim {
    handoff: crate::runtime::client_app_view_handoff::ClientAppViewHandoffCoordinator,
    owner: String,
    installation: String,
    token: u64,
    disarmed: bool,
}

impl HandoffLifecycleClaim {
    pub fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for HandoffLifecycleClaim {
    fn drop(&mut self) {
        if !self.disarmed {
            let _ = self.handoff.abort_handoff_for_token(
                &self.owner,
                &self.installation,
                self.token,
                "install_start_failed",
            );
        }
    }
}

/// The owner retains only a capacity reservation, never a registry lock.
pub struct DormantReservation {
    workers: ActiveWorkers,
    key: Key,
    committed: bool,
}
impl DormantReservation {
    pub fn commit(mut self) -> bool {
        let mut dormant = self
            .workers
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = dormant.get_mut(&self.key) else {
            return false;
        };
        entry.suspended = true;
        self.committed = true;
        true
    }
}
impl Drop for DormantReservation {
    fn drop(&mut self) {
        if !self.committed {
            self.workers.forget_dormant(&self.key.0, &self.key.1);
        }
    }
}

impl AppControlService {
    /// Cloud enrollment handed the App records of `old` to `new`.
    /// Migrates live worker projections, durable folder grants/requests, and any
    /// durable scheduled-events sidecar database (opening them even before lazy
    /// initialization when the file already exists on disk), and invalidates cached
    /// capabilities.
    pub fn enroll_owner(&self, old: &str, new: &str) -> Result<(), crate::error::DaemonError> {
        self.folder_grants.enroll_owner(old, new).map_err(|error| {
            crate::error::DaemonError::LocalTransport {
                operation: "app.folder_grants.enroll",
                message: format!("{error:?}"),
            }
        })?;
        if self.scheduled_events.get().is_some() || self.scheduled_events_path().exists() {
            self.scheduled_events()
                .and_then(|store| store.enroll_owner(old, new))
                .map_err(|error| crate::error::DaemonError::LocalTransport {
                    operation: "app.scheduled_events.enroll",
                    message: error.to_string(),
                })?;
        }
        self.schedule_capabilities_cache.invalidate_owner(old);
        self.schedule_capabilities_cache.invalidate_owner(new);
        {
            let mut prompts = self
                .validation_prompts
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (owner, _) in prompts.values_mut() {
                if owner == old {
                    *owner = new.to_owned();
                }
            }
        }
        self.workers.enroll_owner(old, new, |installation| {
            self.store.active_app_event_catalog(new, installation).ok()
        });
        self.lifecycle.release_owner(old);
        Ok(())
    }

    /// The blocking lifecycle owner publishes only after the exact process's
    /// readiness and durable activation proof. It must retain AppWorkerOwner and
    /// serialize replacement for this installation through its complete drain.
    /// This registry provides discovery, not lifecycle admission or resource caps.
    #[cfg(any(test, feature = "test-support"))]
    pub fn publish_app_worker(
        &self,
        owner: &str,
        worker: ActivatedApp,
    ) -> Result<(), AppWorkerError> {
        AppWorkerPublisher::new(self.workers.clone(), self.event_pump.clone())
            .publish(owner, worker)
    }

    pub fn active_app_lease(&self, owner: &str, installation: &str) -> Option<AppWorkerLease> {
        self.workers
            .0
            .lock()
            .ok()?
            .get(&(owner.to_owned(), installation.to_owned()))?
            .lease(owner)
            .ok()
    }

    /// A refused or failed on-demand start withdraws the dormant catalog, so
    /// agents stop seeing tools that cannot start.
    pub fn forget_app_dormant(&self, owner: &str, installation: &str) {
        self.workers.forget_dormant(owner, installation);
    }

    pub fn is_app_dormant(&self, owner: &str, installation: &str) -> bool {
        self.workers.is_dormant(owner, installation)
    }

    pub fn dormant_app_keys(&self) -> Vec<(String, String)> {
        self.workers.1.lock().map_or_else(
            |_| Vec::new(),
            |dormant| {
                dormant
                    .iter()
                    .filter(|(_, d)| d.suspended)
                    .map(|(key, _)| key.clone())
                    .collect()
            },
        )
    }

    /// Dormant (idle-stopped) catalogs for this owner, at most 64.
    pub fn dormant_app_catalogs(&self, owner: &str) -> Vec<Arc<EventCatalog>> {
        self.workers.1.lock().map_or_else(
            |_| Vec::new(),
            |dormant| {
                dormant
                    .iter()
                    .filter(|((key_owner, _), _)| key_owner == owner)
                    .map(|(_, dormant)| dormant.catalog.clone())
                    .collect()
            },
        )
    }

    /// Strict lexicographic cursor; the pump wraps explicitly after a short page.
    /// Bounds apply to returned leases and to the backing registry independently.
    pub fn active_app_leases(
        &self,
        after: Option<(&str, &str)>,
        limit: usize,
    ) -> Vec<AppWorkerLease> {
        let Ok(workers) = self.workers.0.lock() else {
            return Vec::new();
        };
        workers
            .iter()
            .filter(|((owner, installation), _)| {
                after.is_none_or(|after| (owner.as_str(), installation.as_str()) > after)
            })
            .filter_map(|((owner, _), worker)| worker.lease(owner).ok())
            .take(limit.min(16))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_makes_agents_whose_listing_left_the_app_out_due_once() {
        let workers = ActiveWorkers::default();
        let key = |app: &str| ("alice".to_owned(), app.to_owned());
        workers.note_unlisted("alice", "todo", "agent-1");
        workers.note_unlisted("alice", "todo", "agent-1");
        workers.note_unlisted("alice", "docs", "agent-2");
        workers.note_unlisted("alice", "docs", "agent-3");
        // Listed (or revoked) since: no refresh when the App starts.
        workers.forget_unlisted("alice", "docs", "agent-3");
        workers.started(&key("todo"));
        assert_eq!(workers.take_due(), vec!["agent-1".to_owned()]);
        assert!(workers.take_due().is_empty());
        workers.started(&key("todo"));
        assert!(workers.take_due().is_empty());
        workers.started(&key("docs"));
        assert_eq!(workers.take_due(), vec!["agent-2".to_owned()]);
        assert_eq!(workers.2.lock().unwrap().len, 0);
    }
}
