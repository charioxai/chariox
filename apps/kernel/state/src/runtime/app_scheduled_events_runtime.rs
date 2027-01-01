// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel integration bridge for durable scheduled & filtered App events.
//!
//! Connects `chariox_app_runtime::scheduled_events::ScheduledEventStore` to the kernel's
//! authoritative installation lifecycle (`app_worker_start_gate` / `Uninstall`), signed-release
//! incoming catalog, granted event-generator connections (`docs/APPS_V2_CONTRACTS.md:326`),
//! and durable `app_inbox` delivery lane:
//! - Installation lifecycle hooks keep `app_event_subscriptions` synchronized with active,
//!   paused/stopped, publisher-revoked, and uninstalled states.
//! - Schedules validate ID bounds (`<= 96` bytes so derived occurrence IDs stay `<= 128` bytes),
//!   cadence/limits, and the declared incoming event's signed JSON payload schema BEFORE creating
//!   any inbox route; incompatible updates are rejected without mutating either record.
//! - Outbox dispatch is serialized under one async pump lock, hands off the named incoming event
//!   idempotently into `app_inbox` keyed by deterministic `occurrence_id` (`sched:<id>:<slot_ms>`),
//!   and acknowledges the outbox strictly AFTER durable inbox acceptance succeeds.
//! - Event filter rules store an explicit `route_id` association (never overloading `filter:`
//!   route prefixes), evaluate each rule strictly on its own validated generator binding
//!   (generator, connection, repository/resource, pinned source version, publisher filter, and
//!   pinned schema), and use ONE stable occurrence ID across all delivery paths.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use chariox_app_package::{EventRouting, ScheduleAccess, VerifiedApp};
use chariox_app_runtime::app_inbox::{InboxError, InboxRoute};
use chariox_app_runtime::installation::InstallationError;
use chariox_app_runtime::scheduled_events::{
    sample_schedule_payloads, validate_schedule_event_schema, EventFilterRuleRecord,
    EventScheduleRecord, LifecycleStanding, RouteFilterDecision, ScheduledEventError,
    SubscriptionStanding, UpsertFilterRuleRequest, UpsertScheduleRequest,
};
use serde_json::Value;

use crate::durable_state::app_active_release::{ActiveRelease, ActiveReleaseError};
use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
use crate::durable_state::app_worker_lifecycle::StartGate;
use crate::durable_state::apps::AppRegistryError;
use crate::local::AppRequestErrorCode;
use crate::runtime::event_catalog_control::AegsManagementHttpClient;
use crate::runtime::state::{KernelRuntimeState, RouteSpec, RoutingError, RoutingScope};

pub const SCHEDULE_ROUTE_PREFIX: &str = "sched:";
pub const FILTER_ROUTE_PREFIX: &str = "filter:";

pub const MAX_SCHEDULE_CAPABILITY_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ScheduleCapabilityCacheKey {
    pub owner_id: String,
    pub installation_id: String,
    pub generation: u64,
    pub package_digest: String,
    pub trust_revision: u64,
}

/// Bounded in-memory cache of verified `capabilities.schedules` per
/// `(owner_id, installation_id, generation, package_digest, trust_revision)`.
/// Avoids re-reading and re-verifying whole signed archives on every periodic
/// standing sync or scheduled dispatch pass while automatically invalidating on
/// any generation, package digest, or publisher trust-revision change.
#[derive(Default)]
pub struct ScheduleCapabilitiesCache {
    pub entries: Mutex<HashMap<ScheduleCapabilityCacheKey, Option<ScheduleAccess>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub verify_count: std::sync::atomic::AtomicUsize,
}

impl ScheduleCapabilitiesCache {
    pub fn resolve_schedule_capability(
        &self,
        durable: &crate::durable_state::DurableKernelStateStore,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Option<ScheduleAccess>, ActiveReleaseError> {
        let (binding, trust) =
            durable.active_app_release_trust_binding(owner_id, installation_id)?;
        let key = ScheduleCapabilityCacheKey {
            owner_id: owner_id.to_owned(),
            installation_id: installation_id.to_owned(),
            generation: binding.token().generation,
            package_digest: binding.package_digest().to_owned(),
            trust_revision: trust.revision(),
        };
        if let Ok(guard) = self.entries.lock() {
            if let Some(cached) = guard.get(&key) {
                return Ok(cached.clone());
            }
        }
        let release = ActiveRelease::load(durable.path(), binding, trust)?;
        let verified = release.verify()?;
        let sched_cap = verified.manifest().capabilities.schedules.clone();
        #[cfg(any(test, feature = "test-support"))]
        self.verify_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|k, _| {
                !(k.owner_id == key.owner_id && k.installation_id == key.installation_id)
            });
            if guard.len() >= MAX_SCHEDULE_CAPABILITY_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, sched_cap.clone());
        }
        Ok(sched_cap)
    }

    pub fn invalidate_owner(&self, owner_id: &str) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|k, _| k.owner_id != owner_id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn verify_count(&self) -> usize {
        self.verify_count.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Typed errors returned by the kernel scheduled/filtered event bridge.
#[derive(Debug, thiserror::Error)]
pub enum AppScheduledEventError {
    #[error(transparent)]
    Scheduled(#[from] ScheduledEventError),
    #[error("ROUTING_ERROR: {0}")]
    Routing(&'static str),
    #[error("INBOX_ERROR: {0:?}")]
    Inbox(AppRequestErrorCode),
    #[error("STATE_ERROR: {0}")]
    State(String),
    #[error("UNDECLARED_EVENT: event '{0}' is not declared by the active signed release")]
    UndeclaredEvent(String),
    #[error("INCOMPATIBLE_EVENT_SCHEMA: declared incoming event '{0}' does not accept the schedule payload contract")]
    IncompatibleEventSchema(String),
    #[error("ROUTE_CONFLICT: {0}")]
    RouteConflict(String),
    #[error("INSTALLATION_NOT_ACTIVE: installation has no active signed release")]
    InstallationNotActive,
    #[error("CONNECTION_NOT_GRANTED: generator connection is not granted to this installation")]
    ConnectionNotGranted,
}

impl From<RoutingError> for AppScheduledEventError {
    fn from(err: RoutingError) -> Self {
        Self::Routing(err.code())
    }
}

/// Summary of one kernel scheduled-event polling & durable inbox handoff pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduledDispatchReport {
    pub polled: usize,
    pub inbox_enqueued: usize,
    pub duplicates: usize,
    pub acked: usize,
    pub deferred: usize,
    pub terminal_failed: usize,
    pub skipped_installations: usize,
}

/// Validated generator event context passed when evaluating filtered rules on an incoming
/// event so every rule is checked strictly against its OWN addressed binding and pinned contract.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone)]
pub struct IncomingGeneratorEvent<'a> {
    pub owner_id: &'a str,
    pub binding_id: &'a str,
    pub generator_id: &'a str,
    pub connection_id: &'a str,
    pub connection_scope: &'a str,
    pub source_event: &'a str,
    pub source_event_version: u32,
    pub publisher_filter_json: &'a str,
    pub occurrence_id: &'a str,
    pub raw_data: Option<&'a Value>,
    pub payload: &'a Value,
}

/// Receipt emitted for each installation whose filter rule matched and routed into `app_inbox`.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredDispatchReceipt {
    pub owner_id: String,
    pub installation_id: String,
    pub rule_id: String,
    pub route_id: String,
    pub target_event: String,
    pub occurrence_id: String,
    pub duplicate: bool,
}

pub trait DaemonAppScheduledEventsExt {
    fn set_app_event_subscription_standing(
        &self,
        owner_id: &str,
        installation_id: &str,
        active: bool,
        now_ms: i64,
    ) -> Result<SubscriptionStanding, AppScheduledEventError>;
}

impl DaemonAppScheduledEventsExt for crate::app::DaemonApp {
    /// Updates authoritative subscription standing for `(owner_id, installation_id)` in the
    /// kernel's durable scheduled-events store.
    fn set_app_event_subscription_standing(
        &self,
        owner_id: &str,
        installation_id: &str,
        active: bool,
        now_ms: i64,
    ) -> Result<SubscriptionStanding, AppScheduledEventError> {
        use crate::runtime::state::DaemonAppStateExt as _;
        let control = self.app_control_service();
        let store = control.scheduled_events()?;
        Ok(store.set_subscription_active(owner_id, installation_id, active, now_ms)?)
    }
}

impl KernelRuntimeState {
    /// Updates authoritative subscription standing for `(owner_id, installation_id)` in the
    /// kernel's durable scheduled-events store.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_app_event_subscription_standing(
        &self,
        owner_id: &str,
        installation_id: &str,
        active: bool,
        now_ms: i64,
    ) -> Result<SubscriptionStanding, AppScheduledEventError> {
        let store = self.app_control().scheduled_events()?;
        Ok(store.set_subscription_active(owner_id, installation_id, active, now_ms)?)
    }

    /// Removes all schedules, outbox entries, filter rules, and subscription standing when an
    /// installation is uninstalled.
    pub async fn remove_app_scheduled_events_for_uninstall(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) {
        let Ok(store) = self.app_control().scheduled_events().cloned() else {
            return;
        };
        let owner = owner_id.to_owned();
        let installation = installation_id.to_owned();
        let _ =
            tokio::task::spawn_blocking(move || store.remove_installation(&owner, &installation))
                .await;
    }

    /// Removes any filter rule explicitly associated with `(owner_id, installation_id, route_id)`
    /// when that inbox route is removed so reusing the route ID never inherits an old filter.
    /// Logs a warning on cleanup error; stale rules are also fenced by durable `route_instance_id`.
    pub async fn remove_app_filter_rule_for_route(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
    ) {
        let store = match self.app_control().scheduled_events() {
            Ok(store) => store.clone(),
            Err(err) => {
                crate::logging::warn_with_fields(
                    "daemon.app_scheduled_events",
                    "failed to open scheduled events store while removing filter rule for route",
                    serde_json::json!({
                        "owner_id": owner_id,
                        "installation_id": installation_id,
                        "route_id": route_id,
                        "error": err.to_string(),
                    }),
                );
                return;
            }
        };
        let owner = owner_id.to_owned();
        let installation = installation_id.to_owned();
        let route = route_id.to_owned();
        let res = tokio::task::spawn_blocking(move || {
            store.delete_filter_rule_by_route(&owner, &installation, &route)
        })
        .await;
        match res {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => crate::logging::warn_with_fields(
                "daemon.app_scheduled_events",
                "failed to delete associated filter rule after route removal",
                serde_json::json!({
                    "owner_id": owner_id,
                    "installation_id": installation_id,
                    "route_id": route_id,
                    "error": err.to_string(),
                }),
            ),
            Err(err) => crate::logging::warn_with_fields(
                "daemon.app_scheduled_events",
                "filter rule cleanup task failed after route removal",
                serde_json::json!({
                    "owner_id": owner_id,
                    "installation_id": installation_id,
                    "route_id": route_id,
                    "error": err.to_string(),
                }),
            ),
        }
    }

    /// Synchronizes an installation's durable lifecycle eligibility (`lifecycle_standing`) with
    /// the kernel's authoritative installation lifecycle (`Installation` + `app_worker_start_gate`)
    /// WITHOUT ever overwriting subscription/entitlement standing (`active`):
    /// - Confirmed `InstallationError::NotFound` or `active.is_none()` -> removes schedules,
    ///   outbox, rules, and standing.
    /// - Transient storage/DB read errors -> propagated without deleting any durable records.
    /// - Admission-paused / `UserStopped` / `Refused` / `Quarantined` -> sets `lifecycle_standing`
    ///   accordingly while preserving `active`.
    /// - `StartGate::Allowed` -> sets `lifecycle_standing = Allowed` (re-arming stale schedules
    ///   without burst when `active == true`, while leaving a revoked subscription revoked).
    pub async fn sync_app_event_standing_from_lifecycle(
        &self,
        owner_id: &str,
        installation_id: &str,
        lift_user_stop: bool,
        now_ms: i64,
    ) -> Result<bool, AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let sched_store = self.app_control().scheduled_events()?.clone();
        let cap_cache = self.app_control().schedule_capabilities_cache().clone();
        let owner = owner_id.to_owned();
        let installation = installation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            sync_installation_standing_blocking(
                &durable,
                &sched_store,
                &cap_cache,
                &owner,
                &installation,
                lift_user_stop,
                now_ms,
            )
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
    }

    /// Syncs tracked installation standings, isolating any transient installation lookup failure
    /// so unreadable installations are skipped (preserving their durable records untouched) while
    /// all healthy installations continue syncing and firing normally.
    pub async fn sync_all_tracked_event_standings(
        &self,
        now_ms: i64,
    ) -> Result<HashSet<(String, String)>, AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let sched_store = self.app_control().scheduled_events()?.clone();
        let cap_cache = self.app_control().schedule_capabilities_cache().clone();
        tokio::task::spawn_blocking(move || {
            let tracked = sched_store.list_tracked_installations()?;
            let mut skipped = HashSet::new();
            for (owner, installation) in tracked {
                if let Err(err) = sync_installation_standing_blocking(
                    &durable,
                    &sched_store,
                    &cap_cache,
                    &owner,
                    &installation,
                    false,
                    now_ms,
                ) {
                    crate::logging::warn_with_fields(
                        "daemon.app_scheduled_events",
                        "skipping installation scheduled event sync due to transient state read failure",
                        serde_json::json!({
                            "owner_id": owner,
                            "installation_id": installation,
                            "error": err.to_string(),
                        }),
                    );
                    skipped.insert((owner, installation));
                }
            }
            Ok::<HashSet<(String, String)>, AppScheduledEventError>(skipped)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
    }

    /// Registers or updates a durable cadence schedule:
    /// 1. Validates `schedule_id` (`<= 96` bytes so derived occurrence/wake IDs stay `<= 128` bytes),
    ///    cadence, limits, and attestation metadata BEFORE mutating any inbox route.
    /// 2. Validates the installation's active signed release declares `req.event_name` AND its
    ///    incoming JSON schema accepts the canonical schedule payload contract.
    /// 3. Rejects incompatible updates (such as pointing an existing schedule route at a different
    ///    incoming event) cleanly without mutating either the route or the schedule.
    /// 4. Rolls back any newly created route if schedule persistence fails.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn register_app_schedule(
        &self,
        req: UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<EventScheduleRecord, AppScheduledEventError> {
        self.register_app_schedule_with_limit(req, None, now_ms)
            .await
    }

    /// Registers or updates a durable cadence schedule, enforcing an optional tighter
    /// per-installation cap declared in the App's signed `capabilities.schedules.maxSchedules`.
    pub async fn register_app_schedule_with_limit(
        &self,
        req: UpsertScheduleRequest,
        max_schedules_cap: Option<usize>,
        now_ms: i64,
    ) -> Result<EventScheduleRecord, AppScheduledEventError> {
        let sched_store = self.app_control().scheduled_events()?.clone();

        // 1. Verify active signed release declares `capabilities.schedules` covering `event_name`
        //    AND its incoming JSON schema accepts the canonical schedule payload contract,
        //    BEFORE mutating any schedule or inbox route.
        let durable = self.durable_state_store().clone();
        let owner = req.owner_id.clone();
        let installation = req.installation_id.clone();
        let event_name = req.event_name.clone();
        let schedule_id = req.schedule_id.clone();
        let route_id = schedule_route_id(&req.schedule_id);
        let (existing_route, manifest_max_schedules) = tokio::task::spawn_blocking({
            let route_id = route_id.clone();
            move || {
                let caps = durable
                    .active_app_connection_capabilities(&owner, &installation)
                    .map_err(map_active_release_error)?;
                let Some(sched_cap) = caps.schedules else {
                    return Err(AppScheduledEventError::Routing("METHOD_UNAVAILABLE"));
                };
                if !sched_cap.incoming.iter().any(|name| name == &event_name) {
                    return Err(AppScheduledEventError::UndeclaredEvent(event_name));
                }
                let manifest_cap = usize::try_from(sched_cap.max_schedules).unwrap_or(usize::MAX);
                let (_, catalog) = durable
                    .active_app_incoming_catalog(&owner, &installation)
                    .map_err(map_active_release_error)?;
                if catalog.version(&event_name).is_none() {
                    return Err(AppScheduledEventError::UndeclaredEvent(event_name));
                }
                if let Some(schema) = catalog.schema(&event_name) {
                    if validate_schedule_event_schema(schema).is_err() {
                        return Err(AppScheduledEventError::IncompatibleEventSchema(event_name));
                    }
                }
                for sample in sample_schedule_payloads(&schedule_id, &event_name, now_ms) {
                    if catalog.validate(&event_name, &sample).is_err() {
                        return Err(AppScheduledEventError::IncompatibleEventSchema(event_name));
                    }
                }
                let route = durable
                    .app_inbox(AppInboxOperation::Route {
                        owner,
                        installation,
                        route_id,
                    })
                    .map_err(|err| {
                        AppScheduledEventError::State(format!("app_inbox route: {err:?}"))
                    })?;
                match route {
                    AppInboxOutcome::Route(existing) => Ok((existing, manifest_cap)),
                    _ => Err(AppScheduledEventError::State(
                        "unexpected app_inbox route outcome".to_string(),
                    )),
                }
            }
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        let effective_cap = Some(match max_schedules_cap {
            Some(cap) => cap.min(manifest_max_schedules),
            None => manifest_max_schedules,
        });

        // 2. Validate schedule_id length, cadence, attestation_ref, and effective per-installation cap
        //    BEFORE touching `app_inbox_routes` so failed calls consume zero route slots.
        let req_check = req.clone();
        tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || {
                sched_store.validate_schedule_request_with_cap(&req_check, now_ms, effective_cap)
            }
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        // 3. Reject incompatible existing route without mutating either the route or schedule.
        let created_route = match existing_route {
            Some(existing) => {
                let compatible = existing.app_managed
                    && existing.source.is_none()
                    && existing.source_event_type == "chariox.schedule"
                    && existing.source_event_version == 1
                    && existing.event_name == req.event_name;
                if !compatible {
                    return Err(AppScheduledEventError::RouteConflict(format!(
                        "existing route '{route_id}' is bound to event '{}', not '{}'",
                        existing.event_name, req.event_name
                    )));
                }
                false
            }
            None => {
                let route = InboxRoute {
                    route_id: route_id.clone(),
                    owner_id: req.owner_id.clone(),
                    installation_id: req.installation_id.clone(),
                    event_name: req.event_name.clone(),
                    source_event_type: "chariox.schedule".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: false,
                    app_managed: true,
                    source: None,
                };
                let durable = self.durable_state_store().clone();
                let route_now_ms = now_ms.max(0) as u64;
                tokio::task::spawn_blocking(move || {
                    durable.app_inbox(AppInboxOperation::CreateRoute {
                        route,
                        now_ms: route_now_ms,
                    })
                })
                .await
                .map_err(|err| AppScheduledEventError::State(err.to_string()))?
                .map_err(|err| match err {
                    InboxError::Conflict => AppScheduledEventError::RouteConflict(format!(
                        "route '{route_id}' already exists with a conflicting shape"
                    )),
                    InboxError::Limit => AppScheduledEventError::Routing("ROUTE_LIMIT"),
                    other => {
                        AppScheduledEventError::State(format!("app_inbox create route: {other:?}"))
                    }
                })?;
                true
            }
        };

        // 4. Persist schedule; roll back newly created route on any persistence error.
        let owner_for_sync = req.owner_id.clone();
        let inst_for_sync = req.installation_id.clone();
        let persist_res = tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || sched_store.upsert_schedule_with_cap(req, now_ms, effective_cap)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?;

        let saved = match persist_res {
            Ok(saved) => saved,
            Err(err) => {
                if created_route {
                    let durable = self.durable_state_store().clone();
                    let rm_owner = owner_for_sync.clone();
                    let rm_inst = inst_for_sync.clone();
                    let rm_route = route_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        durable.app_inbox(AppInboxOperation::RemoveRoute {
                            owner: rm_owner,
                            installation: rm_inst,
                            route_id: rm_route,
                        })
                    })
                    .await;
                }
                return Err(AppScheduledEventError::from(err));
            }
        };

        // 5. Sync initial Stage 1 lifecycle standing if not yet recorded.
        let _ = self
            .sync_app_event_standing_from_lifecycle(&owner_for_sync, &inst_for_sync, false, now_ms)
            .await?;

        Ok(saved)
    }

    /// Removes a durable cadence schedule, its pending outbox rows, and its associated
    /// schedule inbox route (`sched:<schedule_id>`), freeing a slot against `maxSchedules`.
    /// Removes the inbox route BEFORE deleting the schedule row so a transient route-removal
    /// failure remains cleanly retryable and never leaves an orphaned `sched:` route.
    pub async fn remove_app_schedule(
        &self,
        owner_id: &str,
        installation_id: &str,
        schedule_id: &str,
    ) -> Result<(), AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let sched_store = self.app_control().scheduled_events()?.clone();
        let owner = owner_id.to_owned();
        let installation = installation_id.to_owned();
        let sched_id = schedule_id.to_owned();
        let route_id = schedule_route_id(schedule_id);
        tokio::task::spawn_blocking(move || {
            let rec = durable
                .get_app_installation(&owner, &installation)
                .map_err(|err| match err {
                    AppRegistryError::Registry(InstallationError::NotFound) => {
                        AppScheduledEventError::InstallationNotActive
                    }
                    other => AppScheduledEventError::State(format!(
                        "get_app_installation failed: {other}"
                    )),
                })?;
            if rec.active.is_none() {
                return Err(AppScheduledEventError::InstallationNotActive);
            }
            let exists = sched_store
                .list_schedules(&owner, &installation)?
                .iter()
                .any(|s| s.schedule_id == sched_id);
            if !exists {
                return Err(ScheduledEventError::ScheduleNotFound.into());
            }
            match durable.app_inbox(AppInboxOperation::RemoveRoute {
                owner: owner.clone(),
                installation: installation.clone(),
                route_id,
            }) {
                Ok(_) | Err(InboxError::NotFound) => {}
                Err(err) => {
                    return Err(AppScheduledEventError::State(format!(
                        "app_inbox remove schedule route: {err:?}"
                    )));
                }
            }
            sched_store.remove_schedule(&owner, &installation, &sched_id)?;
            Ok(())
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
    }

    /// Lists all durable cadence schedules belonging to `(owner_id, installation_id)` after
    /// verifying the installation is active and reconciling against its signed `capabilities.schedules`.
    pub async fn list_app_schedules(
        &self,
        owner_id: &str,
        installation_id: &str,
    ) -> Result<Vec<EventScheduleRecord>, AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let sched_store = self.app_control().scheduled_events()?.clone();
        let cap_cache = self.app_control().schedule_capabilities_cache().clone();
        let owner = owner_id.to_owned();
        let installation = installation_id.to_owned();
        let now_ms = crate::session::unix_epoch_ms() as i64;
        tokio::task::spawn_blocking(move || {
            let rec = durable
                .get_app_installation(&owner, &installation)
                .map_err(|err| match err {
                    AppRegistryError::Registry(InstallationError::NotFound) => {
                        AppScheduledEventError::InstallationNotActive
                    }
                    other => AppScheduledEventError::State(format!(
                        "get_app_installation failed: {other}"
                    )),
                })?;
            if rec.active.is_none() {
                return Err(AppScheduledEventError::InstallationNotActive);
            }
            if sched_store.has_schedule_state(&owner, &installation)? {
                let _ = reconcile_installation_schedules_against_release(
                    &durable,
                    &sched_store,
                    &cap_cache,
                    &owner,
                    &installation,
                    now_ms,
                )?;
            }
            Ok(sched_store.list_schedules(&owner, &installation)?)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
    }

    /// Registers a deterministic event filter rule after:
    /// 1. Validating the filter AST, bounds, and rule cap BEFORE touching `app_inbox_routes`.
    /// 2. Enforcing signed manifest + generator connection/resource/event checks via
    ///    `app_routing_ensure_route_with_paused`, creating any brand-new route `paused = true`
    ///    so a crash before filter rule persistence can NEVER leave an active unfiltered route.
    /// 3. Storing the explicit `route_id` association on `app_event_filter_rules` BEFORE
    ///    activating (unpausing) the route, rolling back cleanly on any failure.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn register_app_filter_rule(
        &self,
        declared: EventRouting,
        repository: &str,
        source_event_version: u32,
        req: UpsertFilterRuleRequest,
        now_ms: i64,
    ) -> Result<EventFilterRuleRecord, AppScheduledEventError> {
        let client = AegsManagementHttpClient::default();
        self.register_app_filter_rule_with_management(
            &client,
            declared,
            repository,
            source_event_version,
            req,
            now_ms,
        )
        .await
    }

    /// Registers a deterministic event filter rule using the provided AEGS management client.
    pub async fn register_app_filter_rule_with_management(
        &self,
        management: &AegsManagementHttpClient,
        declared: EventRouting,
        repository: &str,
        source_event_version: u32,
        req: UpsertFilterRuleRequest,
        now_ms: i64,
    ) -> Result<EventFilterRuleRecord, AppScheduledEventError> {
        let sched_store = self.app_control().scheduled_events()?.clone();

        // 1. Validate filter AST & limits BEFORE creating/consuming any inbox route slot.
        let req_check = req.clone();
        tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || sched_store.validate_filter_rule_request(&req_check)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        let route_id = filter_route_id(&req.rule_id);
        let existing_route_info = {
            let durable = self.durable_state_store().clone();
            let owner = req.owner_id.clone();
            let installation = req.installation_id.clone();
            let rid = route_id.clone();
            tokio::task::spawn_blocking(move || {
                match durable.app_inbox(AppInboxOperation::RouteInstance {
                    owner,
                    installation,
                    route_id: rid,
                }) {
                    Ok(AppInboxOutcome::RouteInstance(pair)) => Ok(pair),
                    Ok(_) => Err(AppScheduledEventError::State(
                        "unexpected app_inbox route instance outcome".to_string(),
                    )),
                    Err(err) => Err(AppScheduledEventError::State(format!(
                        "app_inbox route instance: {err:?}"
                    ))),
                }
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))??
        };
        let existed_before = existing_route_info.is_some();
        let existing_paused = existing_route_info
            .as_ref()
            .is_some_and(|(route, _)| route.paused);
        let existing_instance_id = existing_route_info
            .as_ref()
            .map(|(_, inst_id)| inst_id.clone());

        // Inspect any existing filter rule bound to `route_id`. If its `route_instance_id`
        // belongs to an earlier removed route instance, treat it as stale and remove it cleanly.
        let existing_rule_for_instance = {
            let sched_store = sched_store.clone();
            let owner = req.owner_id.clone();
            let installation = req.installation_id.clone();
            let rid = route_id.clone();
            let live_inst = existing_instance_id.clone();
            tokio::task::spawn_blocking(move || {
                let rule = sched_store.find_filter_rule_by_route(&owner, &installation, &rid)?;
                match (rule, live_inst.as_deref()) {
                    (Some(r), Some(inst))
                        if r.route_instance_id.as_deref().is_some_and(|b| b != inst) =>
                    {
                        let _ = sched_store.delete_stale_filter_rule_for_route(
                            &owner,
                            &installation,
                            &rid,
                            inst,
                        )?;
                        Ok::<Option<EventFilterRuleRecord>, ScheduledEventError>(None)
                    }
                    (Some(_), None) => {
                        // Route does not exist; clear any stale rule left behind by an interrupted removal.
                        let _ =
                            sched_store.delete_filter_rule_by_route(&owner, &installation, &rid)?;
                        Ok(None)
                    }
                    (r, _) => Ok(r),
                }
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))??
        };

        let scope = RoutingScope {
            owner: req.owner_id.clone(),
            installation: req.installation_id.clone(),
            declared,
        };
        // Create brand-new filter routes `paused = true` so no unfiltered delivery can ever be
        // admitted before the filter rule row is durably persisted.
        self.app_routing_ensure_route_with_paused(
            management,
            &scope,
            RouteSpec {
                route_id: route_id.clone(),
                event: req.target_event.clone(),
                repository: repository.to_string(),
                source_event_type: req.source_event.clone(),
                source_event_version,
            },
            !existed_before,
        )
        .await?;

        // Resolve the authoritative durable route instance ID for the created or existing route.
        let route_instance_id = match existing_instance_id {
            Some(inst) => inst,
            None => {
                let durable = self.durable_state_store().clone();
                let owner = req.owner_id.clone();
                let installation = req.installation_id.clone();
                let rid = route_id.clone();
                tokio::task::spawn_blocking(move || {
                    match durable.app_inbox(AppInboxOperation::RouteInstance {
                        owner,
                        installation,
                        route_id: rid,
                    }) {
                        Ok(AppInboxOutcome::RouteInstance(Some((_, inst)))) => Ok(inst),
                        Ok(_) => Err(AppScheduledEventError::State(
                            "newly created filter route instance missing".to_string(),
                        )),
                        Err(err) => Err(AppScheduledEventError::State(format!(
                            "app_inbox route instance: {err:?}"
                        ))),
                    }
                })
                .await
                .map_err(|err| AppScheduledEventError::State(err.to_string()))??
            }
        };

        // Determine whether this registration must activate (unpause) the route:
        // - Brand-new route (`!existed_before`) -> activate after rule commit.
        // - Interrupted after paused route creation before rule write (`existing_paused && no rule`) -> resume & activate.
        // - Interrupted after rule write before unpause (`existing_paused && rule.pending_activation`) -> resume & activate.
        // - Already-activated route intentionally paused (`existing_paused && !rule.pending_activation`) -> keep paused!
        let should_activate = !existed_before
            || (existing_paused
                && existing_rule_for_instance
                    .as_ref()
                    .is_none_or(|r| r.pending_activation));

        let owner_for_sync = req.owner_id.clone();
        let inst_for_sync = req.installation_id.clone();
        let rule_id_for_act = req.rule_id.clone();
        let rid_for_store = route_id.clone();
        let inst_id_for_store = route_instance_id.clone();
        let persist_res = tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || {
                sched_store.upsert_filter_rule_with_route_instance(
                    req,
                    Some(&rid_for_store),
                    Some(&inst_id_for_store),
                    should_activate,
                    now_ms,
                )
            }
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?;

        let mut saved = match persist_res {
            Ok(saved) => saved,
            Err(err) => {
                if !existed_before {
                    let durable = self.durable_state_store().clone();
                    let rm_owner = owner_for_sync.clone();
                    let rm_inst = inst_for_sync.clone();
                    let rm_route = route_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        durable.app_inbox(AppInboxOperation::RemoveRoute {
                            owner: rm_owner,
                            installation: rm_inst,
                            route_id: rm_route,
                        })
                    })
                    .await;
                }
                return Err(AppScheduledEventError::from(err));
            }
        };

        // Activate the route strictly AFTER the filter rule is durably persisted with
        // `pending_activation = true`, then clear `pending_activation`. If activation fails
        // transiently (or crashes beforehand), `pending_activation = true` remains persisted so
        // retrying `register_app_filter_rule` resumes and activates cleanly.
        if should_activate {
            let durable = self.durable_state_store().clone();
            let unpause_owner = owner_for_sync.clone();
            let unpause_inst = inst_for_sync.clone();
            let unpause_route = route_id.clone();
            let unpause_res = tokio::task::spawn_blocking(move || {
                durable.app_inbox(AppInboxOperation::SetRoutePaused {
                    owner: unpause_owner,
                    installation: unpause_inst,
                    route_id: unpause_route,
                    paused: false,
                })
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))?;

            if let Err(err) = unpause_res {
                return Err(AppScheduledEventError::State(format!(
                    "app_inbox activate filter route: {err:?}"
                )));
            }

            tokio::task::spawn_blocking({
                let sched_store = sched_store.clone();
                let owner = owner_for_sync.clone();
                let inst = inst_for_sync.clone();
                let rule_id = rule_id_for_act.clone();
                move || sched_store.mark_filter_rule_activated(&owner, &inst, &rule_id)
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))??;
            saved.pending_activation = false;
        }

        let _ = self
            .sync_app_event_standing_from_lifecycle(&owner_for_sync, &inst_for_sync, false, now_ms)
            .await?;

        Ok(saved)
    }

    /// Serialized durable outbox handoff for scheduled App events:
    /// 1. Acquires the single `scheduled_dispatch_lock` so concurrent pumps never race on the
    ///    same unacknowledged outbox row.
    /// 2. Syncs tracked installation lifecycle standings (pause/revocation/uninstall).
    /// 3. Polls due schedules (persisting occurrences into `app_event_schedule_outbox` in the
    ///    same transaction that advances `next_fire_at_ms`).
    /// 4. Enqueues each occurrence's declared named incoming event + payload idempotently into
    ///    `app_inbox` keyed by deterministic `occurrence_id` (`sched:<id>:<slot_ms>`).
    /// 5. Acknowledges the outbox strictly AFTER durable `app_inbox` acceptance succeeds; any
    ///    inbox validation or storage error leaves the outbox row unacked for retry.
    pub async fn poll_and_dispatch_scheduled_events(
        &self,
        now_ms: i64,
    ) -> Result<ScheduledDispatchReport, AppScheduledEventError> {
        let _dispatch_guard = self.app_control().scheduled_dispatch_lock().lock().await;
        let skipped_installations = self.sync_all_tracked_event_standings(now_ms).await?;

        let sched_store = self.app_control().scheduled_events()?.clone();
        let skipped_for_poll = skipped_installations.clone();
        let due = tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || sched_store.poll_due_occurrences_excluding(now_ms, &skipped_for_poll)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        let mut report = ScheduledDispatchReport {
            polled: due.len(),
            skipped_installations: skipped_installations.len(),
            ..ScheduledDispatchReport::default()
        };

        // Enforce strict per-route head-of-line ordering on transient errors so a later slot B
        // can NEVER overtake a deferred slot A on the same route.
        let mut blocked_routes: HashSet<(String, String, String)> = HashSet::new();
        // Defense-in-depth: cache each installation's active signed `capabilities.schedules`
        // authorization for this dispatch pass so no due or pre-existing outbox occurrence can
        // ever be delivered after the signed grant, event, or cap was revoked/lowered.
        let mut dispatch_grants: HashMap<(String, String), DispatchScheduleGrant> = HashMap::new();

        for occ in due {
            // Deliver the declared named incoming event + payload durably and idempotently
            // through `app_inbox` (which deduplicates across both pending/settled rows and exact
            // per-slot receipts in `app_inbox_scheduled_receipts`).
            let route_id = schedule_route_id(&occ.schedule_id);
            let route_key = (
                occ.owner_id.clone(),
                occ.installation_id.clone(),
                route_id.clone(),
            );
            if blocked_routes.contains(&route_key) {
                report.deferred += 1;
                continue;
            }
            let inst_key = (occ.owner_id.clone(), occ.installation_id.clone());
            let grant_state = if let Some(cached) = dispatch_grants.get(&inst_key) {
                cached.clone()
            } else {
                let durable = self.durable_state_store().clone();
                let sched_store_check = sched_store.clone();
                let cap_cache = self.app_control().schedule_capabilities_cache().clone();
                let owner_check = occ.owner_id.clone();
                let inst_check = occ.installation_id.clone();
                let resolved = tokio::task::spawn_blocking(move || {
                    resolve_dispatch_schedule_grant(
                        &durable,
                        &sched_store_check,
                        &cap_cache,
                        &owner_check,
                        &inst_check,
                    )
                })
                .await
                .map_err(|err| AppScheduledEventError::State(err.to_string()))?;
                dispatch_grants.insert(inst_key, resolved.clone());
                resolved
            };
            match grant_state {
                DispatchScheduleGrant::TransientUnavailable => {
                    blocked_routes.insert(route_key);
                    report.deferred += 1;
                    continue;
                }
                DispatchScheduleGrant::Revoked(reason) => {
                    let settled = tokio::task::spawn_blocking({
                        let sched_store = sched_store.clone();
                        let owner = occ.owner_id.clone();
                        let installation = occ.installation_id.clone();
                        let occ_id = occ.occurrence_id.clone();
                        move || {
                            sched_store.settle_occurrence_failed(
                                &owner,
                                &installation,
                                &occ_id,
                                reason,
                                now_ms,
                            )
                        }
                    })
                    .await
                    .map_err(|err| AppScheduledEventError::State(err.to_string()))??;
                    if settled {
                        report.terminal_failed += 1;
                    }
                    continue;
                }
                DispatchScheduleGrant::Authorized {
                    allowed_events,
                    cap_exceeded_schedule_ids,
                } => {
                    let refusal = if !allowed_events.contains(&occ.event_name) {
                        Some("schedule_event_undeclared")
                    } else if cap_exceeded_schedule_ids.contains(&occ.schedule_id) {
                        Some("schedule_cap_exceeded")
                    } else {
                        None
                    };
                    if let Some(reason) = refusal {
                        let settled = tokio::task::spawn_blocking({
                            let sched_store = sched_store.clone();
                            let owner = occ.owner_id.clone();
                            let installation = occ.installation_id.clone();
                            let occ_id = occ.occurrence_id.clone();
                            move || {
                                sched_store.settle_occurrence_failed(
                                    &owner,
                                    &installation,
                                    &occ_id,
                                    reason,
                                    now_ms,
                                )
                            }
                        })
                        .await
                        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;
                        if settled {
                            report.terminal_failed += 1;
                        }
                        continue;
                    }
                }
            }
            match self
                .accept_app_inbox_occurrence(
                    &occ.owner_id,
                    &occ.installation_id,
                    &route_id,
                    &occ.occurrence_id,
                    occ.payload.clone(),
                )
                .await
            {
                Ok(duplicate) => {
                    if duplicate {
                        report.duplicates += 1;
                    } else {
                        report.inbox_enqueued += 1;
                    }
                }
                Err(AppRequestErrorCode::InvalidRequest) => {
                    // Post-update incompatible incoming schema or malformed payload:
                    // settle terminally in the outbox with a recorded failure reason so it
                    // does not spin forever or grow the outbox unboundedly.
                    let settled = tokio::task::spawn_blocking({
                        let sched_store = sched_store.clone();
                        let owner = occ.owner_id.clone();
                        let installation = occ.installation_id.clone();
                        let occ_id = occ.occurrence_id.clone();
                        move || {
                            sched_store.settle_occurrence_failed(
                                &owner,
                                &installation,
                                &occ_id,
                                "incompatible_event_schema",
                                now_ms,
                            )
                        }
                    })
                    .await
                    .map_err(|err| AppScheduledEventError::State(err.to_string()))??;
                    if settled {
                        report.terminal_failed += 1;
                    }
                    crate::logging::warn_with_fields(
                        "daemon.app_scheduled_events",
                        "settled scheduled occurrence terminally due to incompatible incoming schema",
                        serde_json::json!({
                            "owner_id": occ.owner_id,
                            "installation_id": occ.installation_id,
                            "schedule_id": occ.schedule_id,
                            "occurrence_id": occ.occurrence_id,
                        }),
                    );
                    continue;
                }
                Err(_) => {
                    // Transient inbox storage error or backpressure (`LimitExceeded`):
                    // NEVER acknowledge; block later slots on this route and keep pending for retry.
                    blocked_routes.insert(route_key);
                    report.deferred += 1;
                    continue;
                }
            }

            let acked = tokio::task::spawn_blocking({
                let sched_store = sched_store.clone();
                let owner = occ.owner_id.clone();
                let installation = occ.installation_id.clone();
                let occ_id = occ.occurrence_id.clone();
                move || sched_store.ack_occurrence(&owner, &installation, &occ_id, now_ms)
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

            if acked {
                report.acked += 1;
                // Strictly AFTER the outbox row is durably acknowledged, prune the exact
                // per-slot receipt so `app_inbox_scheduled_receipts` stays bounded.
                let durable = self.durable_state_store().clone();
                let prune_owner = occ.owner_id.clone();
                let prune_inst = occ.installation_id.clone();
                let prune_route = route_id.clone();
                let prune_slot = occ.slot_ms;
                let _ = tokio::task::spawn_blocking(move || {
                    durable.app_inbox(AppInboxOperation::PruneScheduledReceipt {
                        owner: prune_owner,
                        installation: prune_inst,
                        route_id: prune_route,
                        slot_ms: prune_slot,
                    })
                })
                .await;
            }
        }

        Ok(report)
    }

    /// Evaluates whether an AEDS delivery bound to `route_id` is governed by an explicitly
    /// associated filter rule in `app_event_filter_rules` for the live route instance.
    ///
    /// Routes without an explicit filter rule association (including ordinary routes legitimately
    /// named `filter:deploy`, or routes reusing a previously removed `route_id` whose stale rule
    /// is automatically purged by `route_instance_id` mismatch) return `NotFiltered` immediately.
    /// For filtered routes, also enforces active lifecycle/subscription eligibility and current
    /// connection grant authorization at delivery time.
    pub fn evaluate_route_filter_delivery(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        source_event: &str,
        source_connection: Option<(&str, &str)>,
        payload: &Value,
    ) -> Result<RouteFilterDecision, AppScheduledEventError> {
        let store = self.app_control().scheduled_events()?;
        let current_route_instance =
            match self
                .durable_state_store()
                .app_inbox(AppInboxOperation::RouteInstance {
                    owner: owner_id.to_owned(),
                    installation: installation_id.to_owned(),
                    route_id: route_id.to_owned(),
                }) {
                Ok(AppInboxOutcome::RouteInstance(Some((_, inst_id)))) => Some(inst_id),
                _ => None,
            };
        if !store.has_filter_rule_for_route_instance(
            owner_id,
            installation_id,
            route_id,
            current_route_instance.as_deref(),
        )? {
            return Ok(RouteFilterDecision::NotFiltered);
        }
        let now_ms = crate::session::unix_epoch_ms() as i64;
        let _ = sync_installation_standing_blocking(
            self.durable_state_store(),
            store,
            self.app_control().schedule_capabilities_cache(),
            owner_id,
            installation_id,
            false,
            now_ms,
        )?;
        if let Some((gen_id, conn_id)) = source_connection {
            let grants = self
                .durable_state_store()
                .app_connection_grants(owner_id, installation_id)
                .map_err(|err| AppScheduledEventError::State(err.to_string()))?;
            if !grants
                .iter()
                .any(|g| g.generator_id == gen_id && g.connection_id == conn_id)
            {
                return Ok(RouteFilterDecision::Suppressed);
            }
        }
        Ok(store.evaluate_rule_for_route_instance(
            owner_id,
            installation_id,
            route_id,
            current_route_instance.as_deref(),
            source_event,
            payload,
        )?)
    }

    /// Evaluates an incoming validated generator event against all enabled, eligible filter rules
    /// for `(owner_id, source_event)`, verifying EACH matched rule strictly against its OWN
    /// addressed binding (`event.binding_id == route.binding_id()`), granted connection,
    /// repository/resource scope, source event version, publisher filter, pinned payload schema,
    /// and active signed catalog, and enqueues matched occurrences into `app_inbox` using ONE
    /// stable `event.occurrence_id`.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn route_filtered_generator_event(
        &self,
        event: &IncomingGeneratorEvent<'_>,
    ) -> Result<Vec<FilteredDispatchReceipt>, AppScheduledEventError> {
        let now_ms = crate::session::unix_epoch_ms() as i64;
        self.sync_all_tracked_event_standings(now_ms).await?;

        let sched_store = self.app_control().scheduled_events()?.clone();
        let owner_owned = event.owner_id.to_string();
        let source_owned = event.source_event.to_string();
        let payload_clone = event.payload.clone();
        let matches = tokio::task::spawn_blocking(move || {
            sched_store.evaluate_incoming_event(&owner_owned, &source_owned, &payload_clone)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        let mut receipts = Vec::new();
        for matched in matches {
            let Some(dest_route_id) = matched.route_id.clone() else {
                continue;
            };
            let durable = self.durable_state_store().clone();
            let owner = matched.owner_id.clone();
            let installation = matched.installation_id.clone();
            let binding_id = event.binding_id.to_string();
            let gen_id = event.generator_id.to_string();
            let conn_id = event.connection_id.to_string();
            let conn_scope = event.connection_scope.to_string();
            let src_event = event.source_event.to_string();
            let src_version = event.source_event_version;
            let pub_filter = event.publisher_filter_json.to_string();
            let raw_data = event.raw_data.cloned();
            let target_event = matched.target_event.clone();
            let route_id_check = dest_route_id.clone();

            let authorized = tokio::task::spawn_blocking(move || {
                let grants = durable
                    .app_connection_grants(&owner, &installation)
                    .map_err(|err| AppScheduledEventError::State(err.to_string()))?;
                let has_grant = grants
                    .iter()
                    .any(|g| g.generator_id == gen_id && g.connection_id == conn_id);
                if !has_grant {
                    return Ok(false);
                }
                let (_, catalog) = durable
                    .active_app_incoming_catalog(&owner, &installation)
                    .map_err(map_active_release_error)?;
                if catalog.version(&target_event).is_none() {
                    return Ok(false);
                }
                let route = durable
                    .app_inbox(AppInboxOperation::Route {
                        owner,
                        installation,
                        route_id: route_id_check,
                    })
                    .map_err(|err| AppScheduledEventError::State(format!("{err:?}")))?;
                let AppInboxOutcome::Route(Some(r)) = route else {
                    return Ok(false);
                };
                // Strictly honor the publisher's per-binding audience: a delivery addressed to
                // binding A MUST NEVER be accepted for filtered binding B.
                if r.binding_id() != binding_id
                    || !r.admits()
                    || r.event_name != target_event
                    || r.source_event_type != src_event
                    || r.source_event_version != src_version
                {
                    return Ok(false);
                }
                let Some(dest_source) = r.source.as_ref() else {
                    return Ok(false);
                };
                // Enforce exact binding isolation: repository/resource (`connection_scope`),
                // generator, connection, publisher filter, and pinned publisher payload schema.
                if dest_source.generator_id != gen_id
                    || dest_source.connection_id != conn_id
                    || dest_source.connection_scope != conn_scope
                    || dest_source.filter_json != pub_filter
                {
                    return Ok(false);
                }
                if let Some(schema_json) = dest_source.payload_schema_json.as_deref() {
                    let schema: Value = serde_json::from_str(schema_json).map_err(|_| {
                        AppScheduledEventError::State("stored event schema is invalid".to_string())
                    })?;
                    if chariox_event_protocol::validate_payload(Some(&schema), raw_data.as_ref())
                        .is_err()
                    {
                        return Ok(false);
                    }
                }
                Ok::<bool, AppScheduledEventError>(true)
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

            if !authorized {
                continue;
            }

            // Use ONE stable occurrence ID across direct AEDS binding delivery and fan-out
            // so an occurrence arriving through both paths deduplicates cleanly in `app_inbox`.
            let duplicate = self
                .accept_app_inbox_occurrence(
                    &matched.owner_id,
                    &matched.installation_id,
                    &dest_route_id,
                    event.occurrence_id,
                    event.payload.clone(),
                )
                .await
                .map_err(AppScheduledEventError::Inbox)?;

            receipts.push(FilteredDispatchReceipt {
                owner_id: matched.owner_id,
                installation_id: matched.installation_id,
                rule_id: matched.rule_id,
                route_id: dest_route_id,
                target_event: matched.target_event,
                occurrence_id: event.occurrence_id.to_string(),
                duplicate,
            });
        }
        Ok(receipts)
    }
}

#[derive(Clone)]
pub enum DispatchScheduleGrant {
    Authorized {
        allowed_events: HashSet<String>,
        cap_exceeded_schedule_ids: HashSet<String>,
    },
    Revoked(&'static str),
    TransientUnavailable,
}

pub fn resolve_dispatch_schedule_grant(
    durable: &crate::durable_state::DurableKernelStateStore,
    sched_store: &chariox_app_runtime::scheduled_events::ScheduledEventStore,
    cap_cache: &ScheduleCapabilitiesCache,
    owner_id: &str,
    installation_id: &str,
) -> DispatchScheduleGrant {
    let sched_cap = match cap_cache.resolve_schedule_capability(durable, owner_id, installation_id)
    {
        Ok(Some(sched_cap)) => sched_cap,
        Ok(None) => return DispatchScheduleGrant::Revoked("schedule_capability_revoked"),
        // Non-grant release errors (temporary publisher revocation, invalid/unreadable archive,
        // or transient trust/storage failure) MUST NOT terminally settle outbox rows or wipe
        // schedules: defer delivery cleanly until the release/trust state recovers.
        Err(
            ActiveReleaseError::NotActive
            | ActiveReleaseError::Untrusted
            | ActiveReleaseError::IncompatibleContract
            | ActiveReleaseError::NeedsNewerChariox
            | ActiveReleaseError::Invalid
            | ActiveReleaseError::Unavailable
            | ActiveReleaseError::Storage,
        ) => {
            return DispatchScheduleGrant::TransientUnavailable;
        }
    };
    let max_schedules = usize::try_from(sched_cap.max_schedules).unwrap_or(usize::MAX);
    if max_schedules == 0 {
        return DispatchScheduleGrant::Revoked("schedule_cap_exceeded");
    }
    let allowed_events: HashSet<String> = sched_cap.incoming.into_iter().collect();
    let schedules = match sched_store.list_schedules(owner_id, installation_id) {
        Ok(list) => list,
        Err(_) => return DispatchScheduleGrant::TransientUnavailable,
    };
    // `list_schedules` returns rows in deterministic `(created_at_ms ASC, schedule_id ASC)` order.
    let mut kept_count = 0usize;
    let mut cap_exceeded_schedule_ids = HashSet::new();
    for rec in schedules {
        if rec.enabled && allowed_events.contains(&rec.event_name) {
            if kept_count < max_schedules {
                kept_count += 1;
            } else {
                cap_exceeded_schedule_ids.insert(rec.schedule_id);
            }
        }
    }
    DispatchScheduleGrant::Authorized {
        allowed_events,
        cap_exceeded_schedule_ids,
    }
}

/// Reconciles `(owner_id, installation_id)`'s durable schedules and unacked outbox rows against
/// its active signed release's `capabilities.schedules`.
/// - Only disables schedules / settles outbox when the active release was verified (`Ok(...)`)
///   and its signed `capabilities.schedules` grant shrank or was dropped.
/// - On `Untrusted` / `Invalid`, leaves schedules and outbox untouched and returns `Ok(false)`
///   so standing moves to `Refused` (re-enrolling the publisher resumes cleanly).
/// - On `NotActive` (when `get_app_installation` already confirmed `active.is_some()`),
///   `Unavailable`, or `Storage`, returns `Err(...)` to defer transiently without deleting any
///   durable installation state.
pub fn reconcile_installation_schedules_against_release(
    durable: &crate::durable_state::DurableKernelStateStore,
    sched_store: &chariox_app_runtime::scheduled_events::ScheduledEventStore,
    cap_cache: &ScheduleCapabilitiesCache,
    owner_id: &str,
    installation_id: &str,
    now_ms: i64,
) -> Result<bool, AppScheduledEventError> {
    match cap_cache.resolve_schedule_capability(durable, owner_id, installation_id) {
        Ok(Some(sched_cap)) => {
            let allowed: HashSet<String> = sched_cap.incoming.into_iter().collect();
            let max_schedules = usize::try_from(sched_cap.max_schedules).unwrap_or(usize::MAX);
            sched_store.reconcile_installation_schedule_grant(
                owner_id,
                installation_id,
                Some(&allowed),
                max_schedules,
                now_ms,
            )?;
            Ok(true)
        }
        Ok(None) => {
            sched_store.reconcile_installation_schedule_grant(
                owner_id,
                installation_id,
                None,
                0,
                now_ms,
            )?;
            Ok(true)
        }
        Err(
            ActiveReleaseError::Untrusted
            | ActiveReleaseError::IncompatibleContract
            | ActiveReleaseError::NeedsNewerChariox
            | ActiveReleaseError::Invalid,
        ) => Ok(false),
        Err(
            ActiveReleaseError::NotActive
            | ActiveReleaseError::Unavailable
            | ActiveReleaseError::Storage,
        ) => Err(AppScheduledEventError::State(
            "active release capabilities temporarily unavailable".to_string(),
        )),
    }
}

pub fn sync_installation_standing_blocking(
    durable: &crate::durable_state::DurableKernelStateStore,
    sched_store: &chariox_app_runtime::scheduled_events::ScheduledEventStore,
    cap_cache: &ScheduleCapabilitiesCache,
    owner_id: &str,
    installation_id: &str,
    lift_user_stop: bool,
    now_ms: i64,
) -> Result<bool, AppScheduledEventError> {
    let installation = match durable.get_app_installation(owner_id, installation_id) {
        Ok(rec) => rec,
        Err(AppRegistryError::Registry(InstallationError::NotFound)) => {
            sched_store.remove_installation(owner_id, installation_id)?;
            return Ok(false);
        }
        Err(err) => {
            // Preserve all schedules, outbox entries, filter rules, and standing on transient
            // storage/read failures; defer dispatch cleanly instead of deleting durable state.
            return Err(AppScheduledEventError::State(format!(
                "get_app_installation failed: {err}"
            )));
        }
    };
    if installation.active.is_none() {
        sched_store.remove_installation(owner_id, installation_id)?;
        return Ok(false);
    }
    let mut lifecycle = if installation.admission_paused {
        LifecycleStanding::UserStopped
    } else {
        let gate = durable
            .app_worker_start_gate(owner_id, installation_id)
            .map_err(|err| {
                AppScheduledEventError::State(format!("app_worker_start_gate: {err:?}"))
            })?;
        match gate {
            StartGate::Allowed => LifecycleStanding::Allowed,
            StartGate::UserStopped if lift_user_stop => LifecycleStanding::Allowed,
            StartGate::UserStopped => LifecycleStanding::UserStopped,
            StartGate::Refused => LifecycleStanding::Refused,
            StartGate::Quarantined => LifecycleStanding::Quarantined,
            StartGate::RestartDeferred => {
                return Ok(sched_store.is_delivery_eligible(owner_id, installation_id)?);
            }
        }
    };
    if sched_store.has_schedule_state(owner_id, installation_id)? {
        let release_ok = reconcile_installation_schedules_against_release(
            durable,
            sched_store,
            cap_cache,
            owner_id,
            installation_id,
            now_ms,
        )?;
        if !release_ok {
            lifecycle = LifecycleStanding::Refused;
        }
    }
    let standing =
        sched_store.set_lifecycle_standing(owner_id, installation_id, lifecycle, true, now_ms)?;
    Ok(standing.is_eligible())
}

pub fn schedule_route_id(schedule_id: &str) -> String {
    format!("{SCHEDULE_ROUTE_PREFIX}{schedule_id}")
}

pub fn filter_route_id(rule_id: &str) -> String {
    format!("{FILTER_ROUTE_PREFIX}{rule_id}")
}

pub fn map_active_release_error(err: ActiveReleaseError) -> AppScheduledEventError {
    match err {
        ActiveReleaseError::NotActive => AppScheduledEventError::InstallationNotActive,
        other => AppScheduledEventError::State(format!("active release unavailable: {other:?}")),
    }
}
