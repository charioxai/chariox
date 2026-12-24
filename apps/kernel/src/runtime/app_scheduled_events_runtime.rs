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

const MAX_SCHEDULE_CAPABILITY_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ScheduleCapabilityCacheKey {
    owner_id: String,
    installation_id: String,
    generation: u64,
    package_digest: String,
    trust_revision: u64,
}

/// Bounded in-memory cache of verified `capabilities.schedules` per
/// `(owner_id, installation_id, generation, package_digest, trust_revision)`.
/// Avoids re-reading and re-verifying whole signed archives on every periodic
/// standing sync or scheduled dispatch pass while automatically invalidating on
/// any generation, package digest, or publisher trust-revision change.
#[derive(Default)]
pub(crate) struct ScheduleCapabilitiesCache {
    entries: Mutex<HashMap<ScheduleCapabilityCacheKey, Option<ScheduleAccess>>>,
    #[cfg(test)]
    verify_count: std::sync::atomic::AtomicUsize,
}

impl ScheduleCapabilitiesCache {
    pub(crate) fn resolve_schedule_capability(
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
        #[cfg(test)]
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

    pub(crate) fn invalidate_owner(&self, owner_id: &str) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.retain(|k, _| k.owner_id != owner_id);
        }
    }

    #[cfg(test)]
    pub(crate) fn verify_count(&self) -> usize {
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
#[cfg(test)]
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
#[cfg(test)]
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
        use crate::app::DaemonAppUpperExt as _;
        let control = self.app_control_service();
        let store = control.scheduled_events()?;
        Ok(store.set_subscription_active(owner_id, installation_id, active, now_ms)?)
    }
}

impl KernelRuntimeState {
    /// Updates authoritative subscription standing for `(owner_id, installation_id)` in the
    /// kernel's durable scheduled-events store.
    #[cfg(test)]
    pub(crate) fn set_app_event_subscription_standing(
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
    pub(crate) async fn remove_app_scheduled_events_for_uninstall(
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
    pub(crate) async fn remove_app_filter_rule_for_route(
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
    pub(crate) async fn sync_app_event_standing_from_lifecycle(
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
    async fn sync_all_tracked_event_standings(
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
    #[cfg(test)]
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
    #[cfg(test)]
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
    pub(crate) fn evaluate_route_filter_delivery(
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
    #[cfg(test)]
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
enum DispatchScheduleGrant {
    Authorized {
        allowed_events: HashSet<String>,
        cap_exceeded_schedule_ids: HashSet<String>,
    },
    Revoked(&'static str),
    TransientUnavailable,
}

fn resolve_dispatch_schedule_grant(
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
fn reconcile_installation_schedules_against_release(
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
        Err(ActiveReleaseError::Untrusted | ActiveReleaseError::Invalid) => Ok(false),
        Err(
            ActiveReleaseError::NotActive
            | ActiveReleaseError::Unavailable
            | ActiveReleaseError::Storage,
        ) => Err(AppScheduledEventError::State(
            "active release capabilities temporarily unavailable".to_string(),
        )),
    }
}

fn sync_installation_standing_blocking(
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

fn map_active_release_error(err: ActiveReleaseError) -> AppScheduledEventError {
    match err {
        ActiveReleaseError::NotActive => AppScheduledEventError::InstallationNotActive,
        other => AppScheduledEventError::State(format!("active release unavailable: {other:?}")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, OnceLock};

    use chariox_app_package::{
        v2, Capabilities, Limits, ScheduleAccess, TrustedPublisher, VerificationPolicy,
        VerifiedApp, VerifiedAppPackage,
    };
    use chariox_app_runtime::app_inbox::InboxSource;
    use chariox_app_runtime::installation::CapabilityApproval;
    use chariox_app_runtime::publisher_trust::TrustDecision;
    use chariox_app_runtime::scheduled_events::{
        EventFilterExpr, ScheduleLimits, ScheduleSpec, MAX_SCHEDULE_ID_LEN,
    };
    use ed25519_dalek::SigningKey;
    use serde_json::json;

    use crate::durable_state::app_connections::ConnectionGrantCommand;
    use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
    use crate::durable_state::app_publishers::AppPublisherMutation;
    use crate::durable_state::app_state::fixture_staged_inbox_installation;
    use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
    use crate::durable_state::DurableKernelStateStore;
    use crate::local::{
        AppWorkerAction, ControlAppWorkerRequest, LocalDaemonRequest, UninstallAppRequest,
    };
    use crate::runtime::command::KernelCommand;
    use crate::runtime::router::CommandRouter;
    use crate::{DaemonApp, DaemonConfig};

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            fn writable(path: &std::path::Path) {
                use std::os::unix::fs::PermissionsExt;
                if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
                    if let Ok(children) = std::fs::read_dir(path) {
                        for child in children.flatten() {
                            writable(&child.path());
                        }
                    }
                }
            }
            writable(&self.0);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn cached_v2_component_1_1() -> &'static [u8] {
        static COMPONENT: OnceLock<Vec<u8>> = OnceLock::new();
        COMPONENT.get_or_init(|| {
            use wit_component::{
                dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding,
            };
            use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

            let root =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/app-wit");
            let mut resolve = Resolve::default();
            resolve.push_dir(root.join("wit")).unwrap();
            let package = resolve
                .packages
                .iter()
                .find(|(_, package)| package.name.to_string() == "chariox:app@1.1.0")
                .map(|(id, _)| id)
                .unwrap();
            let world = resolve.select_world(&[package], Some("app")).unwrap();
            let mut module = dummy_module(
                &resolve,
                world,
                ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
            );
            embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
                .unwrap();
            ComponentEncoder::default()
                .module(&module)
                .unwrap()
                .validate(true)
                .encode()
                .unwrap()
        })
    }

    fn cached_v2_component_1_0() -> &'static [u8] {
        static COMPONENT: OnceLock<Vec<u8>> = OnceLock::new();
        COMPONENT.get_or_init(|| {
            use wit_component::{
                dummy_module, embed_component_metadata, ComponentEncoder, StringEncoding,
            };
            use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

            let root =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/app-wit");
            let mut resolve = Resolve::default();
            resolve.push_dir(root.join("wit")).unwrap();
            let source = std::fs::read_to_string(root.join("tests/fixtures/v1.wit")).unwrap();
            let package = resolve.push_str("probe.wit", &source).unwrap();
            let world = resolve.select_world(&[package], Some("probe")).unwrap();
            let mut module = dummy_module(
                &resolve,
                world,
                ManglingAndAbi::Legacy(LiftLowerAbi::AsyncCallback),
            );
            embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
                .unwrap();
            ComponentEncoder::default()
                .module(&module)
                .unwrap()
                .validate(true)
                .encode()
                .unwrap()
        })
    }

    fn default_schedule_event_payload_schema() -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": [
                "scheduleId",
                "occurrenceId",
                "eventName",
                "slotMs",
                "firedAtMs",
                "missedFires",
                "totalMissedFires",
                "missedFiresTruncated"
            ],
            "properties": {
                "scheduleId": { "type": "string" },
                "occurrenceId": { "type": "string" },
                "eventName": { "type": "string" },
                "slotMs": { "type": "integer" },
                "firedAtMs": { "type": "integer" },
                "missedFires": { "type": "integer" },
                "totalMissedFires": { "type": "integer" },
                "missedFiresTruncated": { "type": "boolean" }
            }
        })
    }

    fn pack_signed_v2_test_app(
        app_id: &str,
        version: &str,
        events_doc: &Value,
        capabilities: Capabilities,
    ) -> (Vec<u8>, TrustedPublisher) {
        let key = SigningKey::from_bytes(&[71; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example".into(),
            key_id: "developer-1".into(),
            public_key: key.verifying_key(),
        };
        let needs_1_1 = capabilities.event_routing.is_some()
            || capabilities.schedules.is_some()
            || capabilities.workspace.is_some();
        let mut manifest: v2::ManifestV2 = serde_json::from_value(json!({
            "schema": v2::APP_SCHEMA_V2,
            "appId": app_id,
            "version": version,
            "publisher": {
                "id": "com.example",
                "keyId": "developer-1",
                "name": "Developer"
            },
            "appContractVersion": v2::APP_CONTRACT_VERSION_V2,
            "resourcePolicy": chariox_app_package::RESOURCE_POLICY,
            "world": if needs_1_1 { v2::APP_WORLD_1_1 } else { v2::APP_WORLD },
            "requiredFeatures": ["wasm-component"],
            "runtime": { "engine": "wasm", "component": "runtime/app.wasm" },
            "build": {
                "language": "fixture",
                "toolchain": "wit-component",
                "sdkVersion": "1.0.0"
            },
            "ui": { "entry": "ui/index.html" },
            "events": "schemas/events.json",
            "capabilities": capabilities
        }))
        .unwrap();
        manifest.required_features = manifest.derive_features();
        let component = if needs_1_1 {
            cached_v2_component_1_1().to_vec()
        } else {
            cached_v2_component_1_0().to_vec()
        };
        let bytes = v2::pack(
            &manifest,
            &BTreeMap::from([
                ("runtime/app.wasm".into(), component),
                (
                    "ui/index.html".into(),
                    b"<!doctype html><p>app</p>".to_vec(),
                ),
                (
                    "schemas/events.json".into(),
                    serde_json::to_vec(events_doc).unwrap(),
                ),
            ]),
            &key,
            &[],
            &Limits::default(),
        )
        .unwrap();
        (bytes, publisher)
    }

    fn install_or_upgrade_verified_v2_package<'a>(
        store: &DurableKernelStateStore,
        owner: &str,
        installation_id: &str,
        bytes: &'a [u8],
        publisher: &TrustedPublisher,
        expected_generation: Option<u64>,
    ) -> VerifiedAppPackage<'a> {
        let verified_new = chariox_app_package::verify_app(
            bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        let version = verified_new.manifest().version.clone();

        // Stage the signed archive in `ReleaseStore` BEFORE committing the installation row
        // (matching production order so active reads never observe an unstaged digest).
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_new,
                bytes,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();

        let _ = store.mutate_app_publisher(
            owner,
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: 0,
                decision: TrustDecision {
                    decision_id: "enroll-sched-test".into(),
                    authority_ref: "kernel-test".into(),
                },
                now_ms: 1,
            },
        );
        let trust = store
            .trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = chariox_app_runtime::installation::VerifiedInstallCandidate::from_verified(
            &verified_new,
            &trust,
        )
        .unwrap();
        let mutation = match expected_generation {
            None => AppVerifiedInstallationMutation::CreateAndStage {
                installation_id: installation_id.into(),
                candidate,
                now_ms: 2,
            },
            Some(expected_generation) => AppVerifiedInstallationMutation::Stage {
                installation_id: installation_id.into(),
                expected_generation,
                candidate,
                now_ms: 10,
            },
        };
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(owner, mutation)
            .unwrap()
        else {
            panic!("expected staged");
        };
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                        approval: CapabilityApproval {
                            decision_id: format!("approve-{installation_id}-{version}"),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 11,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 12,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 13,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                owner,
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 14,
                },
            )
            .unwrap();
        verified_new
    }

    /// Builds and installs (or upgrades when `expected_generation` is `Some`) a signed v2 App whose
    /// incoming catalog and `capabilities.schedules` grant declare:
    /// - `"scheduled_tick"`: uses `scheduled_tick_schema`
    /// - `"scheduled_alt"`: second compatible incoming event (for incompatible-update tests)
    /// - `"received"`: strict generator event (`additionalProperties: false`, incompatible with schedule payload)
    /// - plus any `extra_events` provided by the caller.
    fn install_or_upgrade_scheduled_test_app(
        store: &DurableKernelStateStore,
        owner: &str,
        installation_id: &str,
        version: &str,
        expected_generation: Option<u64>,
        scheduled_tick_schema: Option<Value>,
        extra_events: Vec<Value>,
    ) {
        let default_schedule_schema = default_schedule_event_payload_schema();
        let tick_schema = scheduled_tick_schema.unwrap_or_else(|| default_schedule_schema.clone());
        let mut events = vec![
            json!({
                "name": "changed",
                "direction": "outgoing",
                "schemaVersion": 1,
                "payloadSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["text"],
                    "properties": { "text": { "type": "string" } }
                }
            }),
            json!({
                "name": "scheduled_tick",
                "direction": "incoming",
                "schemaVersion": 1,
                "payloadSchema": tick_schema
            }),
            json!({
                "name": "scheduled_alt",
                "direction": "incoming",
                "schemaVersion": 1,
                "payloadSchema": default_schedule_schema
            }),
            json!({
                "name": "received",
                "direction": "incoming",
                "schemaVersion": 1,
                "payloadSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "text": { "type": "string" },
                        "source": {},
                        "occurred_at": { "type": "string" },
                        "metadata": {},
                        "artifacts": { "type": "array" },
                        "reply_context": {},
                        "data": {},
                        "data_schema": {},
                        "pull_request": { "type": "integer" },
                        "repository": { "type": "string" }
                    }
                }
            }),
        ];
        events.extend(extra_events);
        let incoming_names: Vec<String> = events
            .iter()
            .filter(|ev| ev["direction"].as_str() == Some("incoming"))
            .filter_map(|ev| ev["name"].as_str().map(ToOwned::to_owned))
            .collect();
        let capabilities = Capabilities {
            schedules: Some(ScheduleAccess {
                incoming: incoming_names,
                max_schedules: chariox_app_package::MAX_SCHEDULES,
            }),
            ..Capabilities::default()
        };
        let (bytes, publisher) = pack_signed_v2_test_app(
            "com.example.sched-test",
            version,
            &json!({ "events": events }),
            capabilities,
        );
        install_or_upgrade_verified_v2_package(
            store,
            owner,
            installation_id,
            &bytes,
            &publisher,
            expected_generation,
        );
    }

    pub(crate) fn install_scheduled_test_app(
        store: &DurableKernelStateStore,
        owner: &str,
        installation_id: &str,
    ) {
        install_or_upgrade_scheduled_test_app(
            store,
            owner,
            installation_id,
            "1.0.0",
            None,
            None,
            Vec::new(),
        );
    }

    pub(crate) fn owner_command(
        owner: &str,
        id: &str,
        request: &LocalDaemonRequest,
    ) -> KernelCommand {
        let mut cmd = KernelCommand::from_local_request(id, None, None, request);
        cmd.caller.user_id = Some(owner.into());
        cmd
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_event_validates_contract_syncs_lifecycle_and_delivers_idempotent_named_inbox_event(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                max_schedules_per_installation: 4,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        // 1. Undeclared incoming event fails closed and creates ZERO inbox routes.
        let err = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "bad-ev".to_string(),
                    event_name: "undeclared.tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppScheduledEventError::UndeclaredEvent(_)));

        // 2. Declared event whose signed schema rejects the schedule payload (`received` has
        //    `additionalProperties: false` without schedule fields) fails closed at registration
        //    with ZERO inbox routes created!
        let err_schema = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "bad-schema".to_string(),
                    event_name: "received".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_schema,
            AppScheduledEventError::IncompatibleEventSchema(_)
        ));
        let AppInboxOutcome::Routes(routes_after_fail) = store
            .app_inbox(AppInboxOperation::Routes {
                owner: "alice".into(),
                installation: "installed".into(),
            })
            .unwrap()
        else {
            panic!("expected routes");
        };
        assert!(
            routes_after_fail.is_empty(),
            "failed schedule registration must consume zero route slots"
        );

        // 3. Register a valid schedule for `"scheduled_tick"` — Stage 1 active installation
        //    automatically receives active standing WITHOUT manual test seeding!
        let rec = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "daily-sync".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();
        assert_eq!(rec.next_fire_at_ms, t0 + 60_000);
        assert!(state
            .app_control()
            .scheduled_events()
            .unwrap()
            .is_subscription_active("alice", "installed")
            .unwrap());

        // 4. Fire at t0 + 60_000 -> named incoming event `"scheduled_tick"` lands durably in
        //    `app_inbox` with full schedule payload and outbox is acknowledged!
        let fire_at = t0 + 60_000;
        let dispatched = state
            .poll_and_dispatch_scheduled_events(fire_at)
            .await
            .unwrap();
        assert_eq!(dispatched.polled, 1);
        assert_eq!(dispatched.inbox_enqueued, 1);
        assert_eq!(dispatched.duplicates, 0);
        assert_eq!(dispatched.acked, 1);
        assert_eq!(dispatched.deferred, 0);

        let AppInboxOutcome::Due(inbox_items) = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: crate::session::unix_epoch_ms().saturating_add(60_000),
                limit: 10,
            })
            .unwrap()
        else {
            panic!("expected due inbox items");
        };
        assert_eq!(inbox_items.len(), 1);
        assert_eq!(inbox_items[0].event_name, "scheduled_tick");
        assert_eq!(inbox_items[0].route_id, "sched:daily-sync");
        assert_eq!(
            inbox_items[0].occurrence_id,
            format!("sched:daily-sync:{fire_at}")
        );
        assert_eq!(inbox_items[0].payload["scheduleId"], "daily-sync");
        assert_eq!(inbox_items[0].payload["eventName"], "scheduled_tick");

        // Outbox cleanly acked.
        assert!(state
            .app_control()
            .scheduled_events()
            .unwrap()
            .list_pending_occurrences()
            .unwrap()
            .is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn installation_lifecycle_pause_revoke_and_uninstall_drive_standing_automatically() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "heartbeat".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // 1. Active installation automatically has standing = true and fires on schedule.
        let r1 = state
            .poll_and_dispatch_scheduled_events(t0 + 60_000)
            .await
            .unwrap();
        assert_eq!(r1.inbox_enqueued, 1);

        // 2. Normal user Stop (pause) entry point via `LocalDaemonRequest::ControlAppWorker`
        //    disables standing -> subsequent ticks produce ZERO deliveries!
        let stop_req = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
            installation_id: "installed".into(),
            action: AppWorkerAction::Stop,
        });
        let stop_resp = state
            .execute_app_control_request(
                &owner_command("alice", "cmd-stop-1", &stop_req),
                &stop_req,
            )
            .await
            .expect("handled");
        assert!(matches!(
            stop_resp,
            crate::local::LocalDaemonResponse::AppWorker { .. }
        ));
        let stopped_standing = state
            .app_control()
            .scheduled_events()
            .unwrap()
            .subscription_standing("alice", "installed")
            .unwrap()
            .expect("standing row present");
        assert!(
            stopped_standing.active,
            "worker stop must keep subscription standing active while changing lifecycle"
        );
        assert_eq!(
            stopped_standing.lifecycle_standing,
            LifecycleStanding::UserStopped
        );
        assert!(!stopped_standing.is_eligible());
        let while_stopped = state
            .poll_and_dispatch_scheduled_events(t0 + 240_000)
            .await
            .unwrap();
        assert_eq!(while_stopped.polled, 0);
        assert_eq!(while_stopped.inbox_enqueued, 0);

        // 3. Explicit publisher revocation via `AppPublisherMutation::Revoke` keeps eligibility
        //    disabled (`Refused`) even if re-polled.
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Revoke {
                    publisher_id: "com.example".into(),
                    key_id: "developer-1".into(),
                    expected_revision: 1,
                    decision: TrustDecision {
                        decision_id: "revoke-sched-test".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: (t0 + 250_000) as u64,
                },
            )
            .unwrap();
        let after_revoke = state
            .poll_and_dispatch_scheduled_events(t0 + 300_000)
            .await
            .unwrap();
        assert_eq!(after_revoke.polled, 0);
        let revoked_standing = state
            .app_control()
            .scheduled_events()
            .unwrap()
            .subscription_standing("alice", "installed")
            .unwrap()
            .expect("standing row present");
        assert_eq!(
            revoked_standing.lifecycle_standing,
            LifecycleStanding::Refused
        );
        assert!(!revoked_standing.is_eligible());

        // 4. Normal Uninstall entry point via `LocalDaemonRequest::UninstallApp` removes ALL
        //    schedules, outbox rows, filter rules, and standing rows cleanly!
        let uninstall_req = LocalDaemonRequest::UninstallApp(UninstallAppRequest {
            installation_id: "installed".into(),
            expected_generation: "1".into(),
            delete_data: false,
        });
        let uninstall_resp = state
            .execute_app_control_request(
                &owner_command("alice", "cmd-uninstall-1", &uninstall_req),
                &uninstall_req,
            )
            .await
            .expect("handled");
        assert!(matches!(
            uninstall_resp,
            crate::local::LocalDaemonResponse::AppInstallation { .. }
        ));
        let sched = state.app_control().scheduled_events().unwrap();
        assert!(sched
            .list_schedules("alice", "installed")
            .unwrap()
            .is_empty());
        assert!(sched
            .subscription_standing("alice", "installed")
            .unwrap()
            .is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outbox_handoff_retries_on_inbox_storage_failure_and_deduplicates_replay_across_ack_boundary(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "durable-job".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // Part 1: Inject a transient SQLite failure on `app_inbox` INSERT.
        // Outbox MUST NOT be acknowledged when `app_inbox` enqueue fails!
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_app_inbox_insert_test
                 BEFORE INSERT ON app_inbox
                 BEGIN
                     SELECT RAISE(ABORT, 'simulated transient inbox storage failure');
                 END;",
            )
            .unwrap();
        }

        let fire1 = t0 + 60_000;
        let failed_pass = state
            .poll_and_dispatch_scheduled_events(fire1)
            .await
            .unwrap();
        assert_eq!(failed_pass.polled, 1);
        assert_eq!(failed_pass.inbox_enqueued, 0);
        assert_eq!(failed_pass.acked, 0);
        assert_eq!(failed_pass.deferred, 1);
        // Outbox row MUST remain unacked!
        let pending = state
            .app_control()
            .scheduled_events()
            .unwrap()
            .list_pending_occurrences()
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].occurrence_id,
            format!("sched:durable-job:{fire1}")
        );

        // Drop the failure trigger -> next poll retries, delivers to `app_inbox`, and acks!
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch("DROP TRIGGER fail_app_inbox_insert_test;")
                .unwrap();
        }
        let retry_pass = state
            .poll_and_dispatch_scheduled_events(fire1 + 1_000)
            .await
            .unwrap();
        assert_eq!(retry_pass.polled, 1);
        assert_eq!(retry_pass.inbox_enqueued, 1);
        assert_eq!(retry_pass.acked, 1);
        assert_eq!(retry_pass.deferred, 0);
        assert!(state
            .app_control()
            .scheduled_events()
            .unwrap()
            .list_pending_occurrences()
            .unwrap()
            .is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outbox_replay_across_enqueue_ack_boundary_deduplicates_without_redelivery() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "replay-job".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // Simulate a crash right AFTER durable `app_inbox` acceptance & delivery to the App
        // and BEFORE `ack_occurrence` ran: the occurrence is still unacked in the outbox while
        // `app_inbox` already holds the settled (Delivered) row under `sched:replay-job:<slot>`.
        let fire_at = t0 + 60_000;
        let sched_store = state.app_control().scheduled_events().unwrap().clone();
        let due_raw = sched_store.poll_due_occurrences(fire_at).unwrap();
        assert_eq!(due_raw.len(), 1);
        let occ = &due_raw[0];
        let (generation, _) = store
            .active_app_incoming_catalog(&occ.owner_id, &occ.installation_id)
            .unwrap();
        let AppInboxOutcome::Accepted(chariox_app_runtime::app_inbox::Accepted::New(seq)) = store
            .app_inbox(AppInboxOperation::Accept {
                owner: occ.owner_id.clone(),
                installation: occ.installation_id.clone(),
                route_id: schedule_route_id(&occ.schedule_id),
                occurrence_id: occ.occurrence_id.clone(),
                payload: occ.payload.clone(),
                generation,
                now_ms: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("expected fresh inbox acceptance");
        };
        store
            .app_inbox(AppInboxOperation::Delivered {
                sequence: seq,
                generation,
            })
            .unwrap();

        // Delayed replay runs `poll_and_dispatch_scheduled_events` while the outbox row is unacked:
        // MUST recognize the settled occurrence as a duplicate (zero redelivery!) and ack outbox!
        let replay = state
            .poll_and_dispatch_scheduled_events(fire_at + 5_000)
            .await
            .unwrap();
        assert_eq!(replay.polled, 1);
        assert_eq!(
            replay.inbox_enqueued, 0,
            "replay must NOT create a second inbox item"
        );
        assert_eq!(
            replay.duplicates, 1,
            "replay must recognize settled occurrence as duplicate"
        );
        assert_eq!(
            replay.acked, 1,
            "replay must now cleanly acknowledge the outbox row"
        );
        assert!(sched_store.list_pending_occurrences().unwrap().is_empty());

        // Verify `app_inbox` has ZERO re-enqueued pending items for this occurrence!
        let AppInboxOutcome::Due(remaining) = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: crate::session::unix_epoch_ms().saturating_add(60_000),
                limit: 10,
            })
            .unwrap()
        else {
            panic!("expected due items");
        };
        assert!(
            remaining
                .iter()
                .all(|i| i.occurrence_id != occ.occurrence_id),
            "settled occurrence must NEVER be redelivered on outbox replay"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outbox_replay_beyond_14_day_inbox_dedupe_window_never_duplicates() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "long-downtime".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // 1. Poll due occurrence into outbox, hand off to `app_inbox` and settle (`Delivered`),
        //    then simulate a crash BEFORE `ack_occurrence` ran.
        let fire_at = t0 + 60_000;
        let sched_store = state.app_control().scheduled_events().unwrap().clone();
        let due_raw = sched_store.poll_due_occurrences(fire_at).unwrap();
        assert_eq!(due_raw.len(), 1);
        let occ = &due_raw[0];
        let (generation, _) = store
            .active_app_incoming_catalog(&occ.owner_id, &occ.installation_id)
            .unwrap();
        let accepted_at = crate::session::unix_epoch_ms();
        let AppInboxOutcome::Accepted(chariox_app_runtime::app_inbox::Accepted::New(seq)) = store
            .app_inbox(AppInboxOperation::Accept {
                owner: occ.owner_id.clone(),
                installation: occ.installation_id.clone(),
                route_id: schedule_route_id(&occ.schedule_id),
                occurrence_id: occ.occurrence_id.clone(),
                payload: occ.payload.clone(),
                generation,
                now_ms: accepted_at,
            })
            .unwrap()
        else {
            panic!("expected fresh inbox acceptance");
        };
        store
            .app_inbox(AppInboxOperation::Delivered {
                sequence: seq,
                generation,
            })
            .unwrap();

        // Pause the schedule so after the 15-day shutdown only the unacked historical outbox row
        // is replayed, making the duplicate assertion unmistakable.
        sched_store
            .set_schedule_enabled("alice", "installed", "long-downtime", false, fire_at)
            .unwrap();

        // 2. Advance past the 14-day `DEDUPE_WINDOW_MS` (15 days later) and trigger inbox pruning
        //    so the settled row is physically deleted from `app_inbox`!
        let fifteen_days_ms: u64 = 15 * 86_400_000;
        let after_15_days_u64 = accepted_at.saturating_add(fifteen_days_ms);
        let _ = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: after_15_days_u64,
                limit: 10,
            })
            .unwrap();
        let remaining_rows: i64 = rusqlite::Connection::open(store.path())
            .unwrap()
            .query_row("SELECT COUNT(*) FROM app_inbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            remaining_rows, 0,
            "settled app_inbox row must be pruned after >14 days to exercise post-retention replay"
        );

        // 3. Replay outbox 15 days later -> route-level atomic watermark MUST still recognize
        //    `sched:long-downtime:<fire_at>` as already handed off (0 new inbox rows, 1 duplicate, 1 ack)!
        let replay = state
            .poll_and_dispatch_scheduled_events(fire_at + (fifteen_days_ms as i64))
            .await
            .unwrap();
        assert_eq!(replay.polled, 1);
        assert_eq!(replay.inbox_enqueued, 0);
        assert_eq!(replay.duplicates, 1);
        assert_eq!(replay.acked, 1);
        assert!(sched_store.list_pending_occurrences().unwrap().is_empty());

        let rows_after_replay: i64 = rusqlite::Connection::open(store.path())
            .unwrap()
            .query_row("SELECT COUNT(*) FROM app_inbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            rows_after_replay, 0,
            "replaying an already-handed-off occurrence after 15 days MUST NOT re-insert into app_inbox"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_start_lifts_user_stop_without_reenabling_revoked_subscription() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "sub-check".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // 1. Stop worker -> lifecycle becomes `UserStopped`, subscription `active` stays `true`.
        let stop_req = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
            installation_id: "installed".into(),
            action: AppWorkerAction::Stop,
        });
        let _ = state
            .execute_app_control_request(
                &owner_command("alice", "cmd-stop-sep", &stop_req),
                &stop_req,
            )
            .await
            .expect("handled");
        let sched = state.app_control().scheduled_events().unwrap();
        let s_stopped = sched
            .subscription_standing("alice", "installed")
            .unwrap()
            .unwrap();
        assert!(s_stopped.active);
        assert_eq!(s_stopped.lifecycle_standing, LifecycleStanding::UserStopped);
        assert!(!s_stopped.is_eligible());

        // 2. Start worker -> lifts temporary `UserStopped` back to `Allowed` for subscribed app!
        let start_req = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
            installation_id: "installed".into(),
            action: AppWorkerAction::Start,
        });
        let _ = state
            .execute_app_control_request(
                &owner_command("alice", "cmd-start-sep", &start_req),
                &start_req,
            )
            .await
            .expect("handled");
        let s_started = sched
            .subscription_standing("alice", "installed")
            .unwrap()
            .unwrap();
        assert!(s_started.active);
        assert_eq!(s_started.lifecycle_standing, LifecycleStanding::Allowed);
        assert!(s_started.is_eligible());

        // 3. Explicitly revoke subscription (`active = false`), then run Stop + Start + Restart ->
        //    subscription MUST remain revoked (`active == false`, `is_eligible == false`)!
        state
            .set_app_event_subscription_standing("alice", "installed", false, t0 + 10_000)
            .unwrap();
        for (id, action) in [
            ("cmd-stop-rev", AppWorkerAction::Stop),
            ("cmd-start-rev", AppWorkerAction::Start),
            ("cmd-restart-rev", AppWorkerAction::Restart),
        ] {
            let req = LocalDaemonRequest::ControlAppWorker(ControlAppWorkerRequest {
                installation_id: "installed".into(),
                action,
            });
            let _ = state
                .execute_app_control_request(&owner_command("alice", id, &req), &req)
                .await
                .expect("handled");
        }
        let s_after_restart = sched
            .subscription_standing("alice", "installed")
            .unwrap()
            .unwrap();
        assert!(
            !s_after_restart.active,
            "Start/Restart MUST NEVER re-enable an explicitly revoked subscription"
        );
        assert_eq!(
            s_after_restart.lifecycle_standing,
            LifecycleStanding::Allowed
        );
        assert!(!s_after_restart.is_eligible());
        let report = state
            .poll_and_dispatch_scheduled_events(t0 + 600_000)
            .await
            .unwrap();
        assert_eq!(report.polled, 0);
        assert_eq!(report.inbox_enqueued, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deferred_slot_is_never_acked_as_duplicate_when_later_slot_exists_on_same_route() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "ordered-job".to_string(),
                    event_name: "scheduled_tick".to_string(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        let sched = state.app_control().scheduled_events().unwrap().clone();
        // Seed TWO pending outbox slots A < B on the exact same route.
        let slot_a = t0 + 60_000;
        let slot_b = t0 + 120_000;
        assert_eq!(sched.poll_due_occurrences(slot_a).unwrap().len(), 1);
        assert_eq!(sched.poll_due_occurrences(slot_b).unwrap().len(), 2);
        let occ_a_id = format!("sched:ordered-job:{slot_a}");
        let occ_b_id = format!("sched:ordered-job:{slot_b}");

        // Inject a transient storage error ONLY for slot A's `app_inbox` INSERT (slot B would
        // succeed if head-of-line deferral didn't hold it back!).
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch(&format!(
                "CREATE TRIGGER fail_slot_a_only_test
                 BEFORE INSERT ON app_inbox
                 WHEN NEW.occurrence_id = '{occ_a_id}'
                 BEGIN
                     SELECT RAISE(ABORT, 'simulated transient failure for slot A');
                 END;"
            ))
            .unwrap();
        }

        // Pass 1: slot A fails transiently -> MUST NOT be acked, AND slot B MUST be held back
        // (head-of-line deferral on the same route)!
        let pass1 = state
            .poll_and_dispatch_scheduled_events(slot_b + 1_000)
            .await
            .unwrap();
        assert_eq!(pass1.polled, 2);
        assert_eq!(pass1.inbox_enqueued, 0);
        assert_eq!(pass1.duplicates, 0);
        assert_eq!(pass1.acked, 0);
        assert_eq!(pass1.deferred, 2);
        assert_eq!(sched.list_pending_occurrences().unwrap().len(), 2);

        // Even if slot B had somehow reached `app_inbox` first, exact per-slot receipts in
        // `app_inbox_scheduled_receipts` MUST NEVER cause slot A to be treated as a duplicate!
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch("DROP TRIGGER fail_slot_a_only_test;")
                .unwrap();
        }
        let pending_b = sched
            .list_pending_occurrences()
            .unwrap()
            .into_iter()
            .find(|o| o.occurrence_id == occ_b_id)
            .unwrap();
        let (generation, _) = store
            .active_app_incoming_catalog("alice", "installed")
            .unwrap();
        let AppInboxOutcome::Accepted(chariox_app_runtime::app_inbox::Accepted::New(_)) = store
            .app_inbox(AppInboxOperation::Accept {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: schedule_route_id("ordered-job"),
                occurrence_id: occ_b_id.clone(),
                payload: pending_b.payload.clone(),
                generation,
                now_ms: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("expected slot B accepted first into app_inbox");
        };

        // Pass 2 (retry): slot A MUST still be enqueued as NEW (not masked as duplicate by slot B!),
        // slot B recognized as duplicate, and BOTH outbox rows acked!
        let pass2 = state
            .poll_and_dispatch_scheduled_events(slot_b + 2_000)
            .await
            .unwrap();
        assert_eq!(pass2.polled, 2);
        assert_eq!(
            pass2.inbox_enqueued, 1,
            "deferred slot A must be delivered as a fresh inbox item (never silently acked as duplicate)"
        );
        assert_eq!(pass2.duplicates, 1);
        assert_eq!(pass2.acked, 2);
        assert_eq!(pass2.deferred, 0);
        assert!(sched.list_pending_occurrences().unwrap().is_empty());

        // Confirm BOTH slot A and slot B exist in `app_inbox`!
        let occ_ids: Vec<String> = {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            let mut stmt = conn
                .prepare("SELECT occurrence_id FROM app_inbox ORDER BY occurrence_id ASC")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert!(occ_ids.contains(&occ_a_id), "slot A must be in app_inbox");
        assert!(occ_ids.contains(&occ_b_id), "slot B must be in app_inbox");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transient_installation_read_failure_preserves_schedules_outbox_rules_and_standing() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        install_scheduled_test_app(&store, "alice", "healthy");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        for (inst, sched_id) in [("installed", "survive-fault"), ("healthy", "healthy-job")] {
            state
                .register_app_schedule(
                    UpsertScheduleRequest {
                        owner_id: "alice".to_string(),
                        installation_id: inst.to_string(),
                        schedule_id: sched_id.to_string(),
                        event_name: "scheduled_tick".to_string(),
                        spec: ScheduleSpec::Interval {
                            interval_ms: 60_000,
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    t0,
                )
                .await
                .unwrap();
        }
        let sched = state.app_control().scheduled_events().unwrap().clone();
        // Seed a pending outbox row AND a filter rule on `"installed"` so all 4 tables are populated.
        let fire_at = t0 + 60_000;
        let seeded = sched.poll_due_occurrences(fire_at).unwrap();
        assert_eq!(seeded.len(), 2);
        sched
            .upsert_filter_rule_with_route(
                UpsertFilterRuleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "survive-rule".to_string(),
                    source_event: "github.push".to_string(),
                    target_event: "received".to_string(),
                    filter: EventFilterExpr::Exists {
                        field: "text".to_string(),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some("filter:survive-rule"),
                t0,
            )
            .unwrap();

        // Inject a non-NotFound installation lookup failure (`InstallationError::Encoding`) ONLY
        // on `"installed"` while `"healthy"` remains completely healthy!
        let saved_active_json: String = {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            let orig: String = conn
                .query_row(
                    "SELECT active_json FROM app_installations
                     WHERE owner_id = 'alice' AND installation_id = 'installed'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            conn.execute(
                "UPDATE app_installations SET active_json = '{corrupt'
                 WHERE owner_id = 'alice' AND installation_id = 'installed'",
                [],
            )
            .unwrap();
            orig
        };

        // Pass 1 MUST NOT abort: `"healthy"` fires and lands in `app_inbox` while `"installed"`
        // is skipped (`skipped_installations == 1`) with ALL its durable records preserved!
        let partial = state
            .poll_and_dispatch_scheduled_events(fire_at + 1_000)
            .await
            .unwrap();
        assert_eq!(partial.skipped_installations, 1);
        assert_eq!(
            partial.inbox_enqueued, 1,
            "healthy installation must still fire despite another installation's read failure"
        );
        assert_eq!(partial.acked, 1);

        // Every durable record for `"installed"` MUST survive the transient read failure!
        assert_eq!(sched.list_schedules("alice", "installed").unwrap().len(), 1);
        let still_pending = sched.list_pending_occurrences().unwrap();
        assert_eq!(still_pending.len(), 1);
        assert_eq!(still_pending[0].installation_id, "installed");
        assert_eq!(
            sched.list_filter_rules("alice", "installed").unwrap().len(),
            1
        );
        assert!(sched
            .subscription_standing("alice", "installed")
            .unwrap()
            .is_some());

        // Restore `"installed"`'s row -> next pass recovers and delivers its preserved outbox row!
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute(
                "UPDATE app_installations SET active_json = ?1
                 WHERE owner_id = 'alice' AND installation_id = 'installed'",
                rusqlite::params![saved_active_json],
            )
            .unwrap();
        }
        let recovered = state
            .poll_and_dispatch_scheduled_events(fire_at + 2_000)
            .await
            .unwrap();
        assert_eq!(recovered.skipped_installations, 0);
        assert_eq!(recovered.polled, 1);
        assert_eq!(recovered.inbox_enqueued, 1);
        assert_eq!(recovered.acked, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn schedule_rejects_pinned_dynamic_schema_at_registration_and_settles_post_update_schema_break_terminally(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        // Install v1 with extra incoming events whose schemas pin `slotMs` (`const: t0`) and
        // `missedFires` (`const: 0`), which would pass a single-sample check at `now_ms = t0`!
        let pinned_slot_event = json!({
            "name": "pinned_slot_tick",
            "direction": "incoming",
            "schemaVersion": 1,
            "payloadSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "scheduleId", "occurrenceId", "eventName",
                    "slotMs", "firedAtMs", "missedFires",
                    "totalMissedFires", "missedFiresTruncated"
                ],
                "properties": {
                    "scheduleId": { "type": "string" },
                    "occurrenceId": { "type": "string" },
                    "eventName": { "type": "string" },
                    "slotMs": { "const": t0 },
                    "firedAtMs": { "type": "integer" },
                    "missedFires": { "type": "integer" },
                    "totalMissedFires": { "type": "integer" },
                    "missedFiresTruncated": { "type": "boolean" }
                }
            }
        });
        let pinned_missed_event = json!({
            "name": "pinned_missed_tick",
            "direction": "incoming",
            "schemaVersion": 1,
            "payloadSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "scheduleId", "occurrenceId", "eventName",
                    "slotMs", "firedAtMs", "missedFires",
                    "totalMissedFires", "missedFiresTruncated"
                ],
                "properties": {
                    "scheduleId": { "type": "string" },
                    "occurrenceId": { "type": "string" },
                    "eventName": { "type": "string" },
                    "slotMs": { "type": "integer" },
                    "firedAtMs": { "type": "integer" },
                    "missedFires": { "const": 0 },
                    "totalMissedFires": { "type": "integer" },
                    "missedFiresTruncated": { "type": "boolean" }
                }
            }
        });
        let capped_total_missed_event = json!({
            "name": "capped_total_missed_tick",
            "direction": "incoming",
            "schemaVersion": 1,
            "payloadSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": [
                    "scheduleId", "occurrenceId", "eventName",
                    "slotMs", "firedAtMs", "missedFires",
                    "totalMissedFires", "missedFiresTruncated"
                ],
                "properties": {
                    "scheduleId": { "type": "string" },
                    "occurrenceId": { "type": "string" },
                    "eventName": { "type": "string" },
                    "slotMs": { "type": "integer" },
                    "firedAtMs": { "type": "integer" },
                    "missedFires": { "type": "integer" },
                    "totalMissedFires": { "type": "integer", "maximum": 100 },
                    "missedFiresTruncated": { "type": "boolean" }
                }
            }
        });
        install_or_upgrade_scheduled_test_app(
            &store,
            "alice",
            "installed",
            "1.0.0",
            None,
            None,
            vec![
                pinned_slot_event,
                pinned_missed_event,
                capped_total_missed_event,
            ],
        );

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 1_000,
                ..ScheduleLimits::default()
            })
            .unwrap();

        // (a) Registration MUST reject schemas that pin `slotMs`/`missedFires` to constants OR
        //     cap `totalMissedFires` (`maximum: 100`) so future valid ticks can never be discarded!
        for (sched_id, ev_name) in [
            ("pin-slot", "pinned_slot_tick"),
            ("pin-missed", "pinned_missed_tick"),
            ("cap-missed", "capped_total_missed_tick"),
        ] {
            let err = state
                .register_app_schedule(
                    UpsertScheduleRequest {
                        owner_id: "alice".into(),
                        installation_id: "installed".into(),
                        schedule_id: sched_id.into(),
                        event_name: ev_name.into(),
                        spec: ScheduleSpec::Interval {
                            interval_ms: 60_000,
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    t0,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, AppScheduledEventError::IncompatibleEventSchema(_)),
                "expected IncompatibleEventSchema for {ev_name}, got {err:?}"
            );
        }

        // (b) Register a valid schedule on v1 `scheduled_tick`, then upgrade the App to v2 where
        //     `scheduled_tick` requires `"v2OnlyField"` -> dispatch MUST settle the incompatible
        //     occurrence terminally (not defer forever and grow the outbox)!
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "upgrade-break".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        let breaking_v2_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["v2OnlyField"],
            "properties": { "v2OnlyField": { "type": "string" } }
        });
        install_or_upgrade_scheduled_test_app(
            &store,
            "alice",
            "installed",
            "2.0.0",
            Some(1),
            Some(breaking_v2_schema),
            Vec::new(),
        );

        let fire_at = t0 + 60_000;
        let report = state
            .poll_and_dispatch_scheduled_events(fire_at)
            .await
            .unwrap();
        assert_eq!(report.polled, 1);
        assert_eq!(report.inbox_enqueued, 0);
        assert_eq!(report.deferred, 0);
        assert_eq!(report.terminal_failed, 1);

        let sched = state.app_control().scheduled_events().unwrap();
        assert!(
            sched.list_pending_occurrences().unwrap().is_empty(),
            "terminally failed incompatible payload must not stay pending in outbox"
        );
        let failures = sched
            .list_terminal_failed_occurrences("alice", "installed")
            .unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].reason, "incompatible_event_schema");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn schedule_registration_validates_before_route_creation_and_rejects_incompatible_updates(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        state
            .app_control()
            .init_scheduled_events_with_limits(ScheduleLimits {
                min_interval_ms: 60_000,
                max_schedules_per_installation: 1,
                ..ScheduleLimits::default()
            })
            .unwrap();

        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        // 1. Over-length `schedule_id` (> 96 bytes, e.g. 97 or 110) and too-short interval MUST
        //    fail BEFORE creating any inbox route (consuming zero route slots).
        for bad_req in [
            UpsertScheduleRequest {
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                schedule_id: "x".repeat(MAX_SCHEDULE_ID_LEN + 1),
                event_name: "scheduled_tick".into(),
                spec: ScheduleSpec::Interval {
                    interval_ms: 60_000,
                },
                enabled: true,
                attestation_ref: None,
            },
            UpsertScheduleRequest {
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                schedule_id: "x".repeat(110),
                event_name: "scheduled_tick".into(),
                spec: ScheduleSpec::Interval {
                    interval_ms: 60_000,
                },
                enabled: true,
                attestation_ref: None,
            },
            UpsertScheduleRequest {
                owner_id: "alice".into(),
                installation_id: "installed".into(),
                schedule_id: "too-fast".into(),
                event_name: "scheduled_tick".into(),
                spec: ScheduleSpec::Interval { interval_ms: 5_000 },
                enabled: true,
                attestation_ref: None,
            },
        ] {
            assert!(state.register_app_schedule(bad_req, t0).await.is_err());
        }
        let AppInboxOutcome::Routes(routes) = store
            .app_inbox(AppInboxOperation::Routes {
                owner: "alice".into(),
                installation: "installed".into(),
            })
            .unwrap()
        else {
            panic!("expected routes");
        };
        assert!(
            routes.is_empty(),
            "rejected schedule registrations must consume zero inbox route slots"
        );

        // 2. Exact 96-byte `schedule_id` succeeds (takes the 1 allowed schedule slot).
        let max_id = "s".repeat(MAX_SCHEDULE_ID_LEN);
        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: max_id.clone(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // 3. Second schedule hitting `ScheduleLimitExceeded` MUST NOT create an orphan inbox route!
        let err_cap = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "over-cap".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_cap,
            AppScheduledEventError::Scheduled(ScheduledEventError::ScheduleLimitExceeded { .. })
        ));
        let AppInboxOutcome::Routes(routes_after_cap) = store
            .app_inbox(AppInboxOperation::Routes {
                owner: "alice".into(),
                installation: "installed".into(),
            })
            .unwrap()
        else {
            panic!("expected routes");
        };
        assert_eq!(routes_after_cap.len(), 1);

        // 4. Incompatible update changing `event_name` from `"scheduled_tick"` to `"scheduled_alt"`
        //    MUST be rejected with `RouteConflict` WITHOUT mutating either the route or schedule!
        let err_conflict = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: max_id.clone(),
                    event_name: "scheduled_alt".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 120_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0 + 1_000,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_conflict,
            AppScheduledEventError::RouteConflict(_)
        ));
        let schedules = state
            .app_control()
            .scheduled_events()
            .unwrap()
            .list_schedules("alice", "installed")
            .unwrap();
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].event_name, "scheduled_tick");
        assert_eq!(schedules[0].interval_ms, Some(60_000));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn filtered_delivery_isolates_repositories_deduplicates_both_paths_and_preserves_filter_prefixed_ordinary_routes(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        fixture_staged_inbox_installation(&store, "alice");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let sched_store = state.app_control().scheduled_events().unwrap().clone();
        let now: i64 = crate::session::unix_epoch_ms() as i64;

        // Grant one GitHub connection used by TWO different repositories on the same connection.
        store
            .app_connection_grant(ConnectionGrantCommand::Grant {
                owner: "alice".to_string(),
                installation: "installed".to_string(),
                generator_id: "github".to_string(),
                connection_id: "conn-gh-1".to_string(),
                event_owner_id: "alice".to_string(),
                now_ms: now as u64,
            })
            .unwrap();

        // 1. Ordinary route legitimately named `filter:deploy` (with NO associated filter rule!).
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: "filter:deploy".to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: false,
                    app_managed: false,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: now as u64,
            })
            .unwrap();

        // 2. Two filtered routes on the SAME connection (`conn-gh-1`), one bound to `org/repo-a`
        //    and one bound to `org/repo-b`! Both rules match `priority == "high"`.
        for (rule_id, repo) in [("rule-a", "org/repo-a"), ("rule-b", "org/repo-b")] {
            let route_id = filter_route_id(rule_id);
            store
                .app_inbox(AppInboxOperation::CreateRoute {
                    route: InboxRoute {
                        route_id: route_id.clone(),
                        owner_id: "alice".to_string(),
                        installation_id: "installed".to_string(),
                        event_name: "received".to_string(),
                        source_event_type: "github.pull_request".to_string(),
                        source_event_version: 1,
                        active: true,
                        paused: false,
                        app_managed: true,
                        source: Some(InboxSource {
                            generator_id: "github".to_string(),
                            connection_id: "conn-gh-1".to_string(),
                            connection_scope: repo.to_string(),
                            filter_json: "null".to_string(),
                            payload_schema_json: None,
                            manifest_digest: None,
                        }),
                    },
                    now_ms: now as u64,
                })
                .unwrap();
            sched_store
                .upsert_filter_rule_with_route(
                    UpsertFilterRuleRequest {
                        owner_id: "alice".to_string(),
                        installation_id: "installed".to_string(),
                        rule_id: rule_id.to_string(),
                        source_event: "github.pull_request".to_string(),
                        target_event: "received".to_string(),
                        filter: EventFilterExpr::Eq {
                            field: "metadata.priority".to_string(),
                            value: json!("high"),
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    Some(&route_id),
                    now,
                )
                .unwrap();
        }

        let payload_repo_a = json!({
            "text": "PR on repo A",
            "repository": "org/repo-a",
            "pull_request": 7,
            "metadata": { "priority": "high" }
        });

        // Ordinary route legitimately named `filter:deploy` MUST return `NotFiltered` (never dropped!).
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    "filter:deploy",
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::NotFiltered
        );

        let binding_rule_a = chariox_app_runtime::app_inbox::route_binding_id(
            "alice",
            "installed",
            &filter_route_id("rule-a"),
        );
        let binding_rule_b = chariox_app_runtime::app_inbox::route_binding_id(
            "alice",
            "installed",
            &filter_route_id("rule-b"),
        );

        // Event accepted for `org/repo-a` addressed to `rule-a`'s binding MUST match ONLY `rule-a`,
        // NEVER `rule-b` (bound to `org/repo-b`)!
        let ev_repo_a = IncomingGeneratorEvent {
            owner_id: "alice",
            binding_id: &binding_rule_a,
            generator_id: "github",
            connection_id: "conn-gh-1",
            connection_scope: "org/repo-a",
            source_event: "github.pull_request",
            source_event_version: 1,
            publisher_filter_json: "null",
            occurrence_id: "occ-shared-1",
            raw_data: None,
            payload: &payload_repo_a,
        };
        let receipts_a = state
            .route_filtered_generator_event(&ev_repo_a)
            .await
            .unwrap();
        assert_eq!(receipts_a.len(), 1);
        assert_eq!(receipts_a[0].rule_id, "rule-a");
        assert_eq!(receipts_a[0].route_id, filter_route_id("rule-a"));
        assert_eq!(receipts_a[0].occurrence_id, "occ-shared-1");
        assert!(!receipts_a[0].duplicate);

        // Delivery-time ungranted connection negative assertion: an ungranted connection MUST
        // produce zero receipts in `route_filtered_generator_event` AND be suppressed by
        // `evaluate_route_filter_delivery` even when payload & subscription match!
        let ev_ungranted_conn = IncomingGeneratorEvent {
            connection_id: "conn-ungranted",
            occurrence_id: "occ-bad-conn",
            ..ev_repo_a.clone()
        };
        assert!(state
            .route_filtered_generator_event(&ev_ungranted_conn)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    &filter_route_id("rule-a"),
                    "github.pull_request",
                    Some(("github", "conn-ungranted")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::Suppressed
        );

        // Wrong source_event_version (v2 != pinned v1) or wrong publisher filter MUST NOT match!
        let ev_wrong_ver = IncomingGeneratorEvent {
            source_event_version: 2,
            occurrence_id: "occ-wrong-ver",
            ..ev_repo_a.clone()
        };
        assert!(state
            .route_filtered_generator_event(&ev_wrong_ver)
            .await
            .unwrap()
            .is_empty());
        let ev_wrong_pub_filter = IncomingGeneratorEvent {
            publisher_filter_json: r#"{"branch":"main"}"#,
            occurrence_id: "occ-wrong-pub",
            ..ev_repo_a.clone()
        };
        assert!(state
            .route_filtered_generator_event(&ev_wrong_pub_filter)
            .await
            .unwrap()
            .is_empty());

        // Now deliver the EXACT SAME occurrence (`occ-shared-1`) directly on `filter:rule-a`'s
        // own binding path -> MUST deduplicate cleanly (`duplicate == true`) with ZERO duplicates!
        assert!(matches!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    &filter_route_id("rule-a"),
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::Matched(_)
        ));
        let direct_dup = state
            .accept_app_inbox_occurrence(
                "alice",
                "installed",
                &filter_route_id("rule-a"),
                "occ-shared-1",
                payload_repo_a.clone(),
            )
            .await
            .unwrap();
        assert!(
            direct_dup,
            "same occurrence arriving via direct binding and fan-out must deduplicate on one stable ID"
        );

        // Verify `app_inbox` contains ONLY ONE item for `filter:rule-a` and ZERO for `filter:rule-b`!
        let AppInboxOutcome::Due(inbox_due) = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: crate::session::unix_epoch_ms().saturating_add(60_000),
                limit: 10,
            })
            .unwrap()
        else {
            panic!("expected due inbox items");
        };
        assert_eq!(inbox_due.len(), 1);
        assert_eq!(inbox_due[0].route_id, filter_route_id("rule-a"));
        assert_eq!(inbox_due[0].occurrence_id, "occ-shared-1");

        // Also test the reverse order: direct delivery to `filter:rule-b` FIRST, then
        // `route_filtered_generator_event` for `rule-b`'s binding with the same `occ-shared-2`
        // -> reports `duplicate == true`!
        let payload_repo_b = json!({
            "text": "PR on repo B",
            "repository": "org/repo-b",
            "pull_request": 8,
            "metadata": { "priority": "high" }
        });
        let direct_b = state
            .accept_app_inbox_occurrence(
                "alice",
                "installed",
                &filter_route_id("rule-b"),
                "occ-shared-2",
                payload_repo_b.clone(),
            )
            .await
            .unwrap();
        assert!(!direct_b);
        let ev_repo_b = IncomingGeneratorEvent {
            owner_id: "alice",
            binding_id: &binding_rule_b,
            generator_id: "github",
            connection_id: "conn-gh-1",
            connection_scope: "org/repo-b",
            source_event: "github.pull_request",
            source_event_version: 1,
            publisher_filter_json: "null",
            occurrence_id: "occ-shared-2",
            raw_data: None,
            payload: &payload_repo_b,
        };
        let receipts_b = state
            .route_filtered_generator_event(&ev_repo_b)
            .await
            .unwrap();
        assert_eq!(receipts_b.len(), 1);
        assert_eq!(receipts_b[0].rule_id, "rule-b");
        assert!(receipts_b[0].duplicate);

        // 1. Test subscription revocation FIRST while the connection grant (`conn-gh-1`) is LIVE
        //    so the grant check cannot mask the subscription check!
        state
            .set_app_event_subscription_standing("alice", "installed", false, now + 100)
            .unwrap();
        let ev_while_unsubscribed = IncomingGeneratorEvent {
            occurrence_id: "occ-while-unsubscribed",
            ..ev_repo_a.clone()
        };
        assert!(
            state
                .route_filtered_generator_event(&ev_while_unsubscribed)
                .await
                .unwrap()
                .is_empty(),
            "revoked subscription must suppress delivery even when connection grant is live"
        );
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    &filter_route_id("rule-a"),
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::Suppressed
        );
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    "filter:deploy",
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::NotFiltered
        );

        // Re-enable subscription standing and confirm delivery matches again while grant is live.
        state
            .set_app_event_subscription_standing("alice", "installed", true, now + 200)
            .unwrap();
        assert!(matches!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    &filter_route_id("rule-a"),
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::Matched(_)
        ));

        // 2. Independently test revoking the connection grant AFTER registration while
        //    subscription standing is ACTIVE -> MUST suppress delivery (0 receipts & Suppressed)!
        store
            .app_connection_grant(ConnectionGrantCommand::Revoke {
                owner: "alice".to_string(),
                installation: "installed".to_string(),
                connection_id: "conn-gh-1".to_string(),
            })
            .unwrap();
        let ev_after_grant_revoke = IncomingGeneratorEvent {
            occurrence_id: "occ-after-grant-revoke",
            ..ev_repo_a.clone()
        };
        assert!(state
            .route_filtered_generator_event(&ev_after_grant_revoke)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    &filter_route_id("rule-a"),
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::Suppressed
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn aeds_delivery_honors_publisher_per_binding_audience_without_cross_binding_fanout() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        fixture_staged_inbox_installation(&store, "alice");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let sched_store = state.app_control().scheduled_events().unwrap().clone();
        let now: i64 = crate::session::unix_epoch_ms() as i64;

        store
            .app_connection_grant(ConnectionGrantCommand::Grant {
                owner: "alice".to_string(),
                installation: "installed".to_string(),
                generator_id: "github".to_string(),
                connection_id: "conn-gh-1".to_string(),
                event_owner_id: "alice".to_string(),
                now_ms: now as u64,
            })
            .unwrap();
        state
            .event_connection_registry()
            .upsert(
                "alice",
                "alice",
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "github".into(),
                    connection_id: "conn-gh-1".into(),
                    status: chariox_event_protocol::AegsConnectionStatus::Ready,
                    metadata: json!({}),
                    expires_at_ms: None,
                    updated_at_ms: now as u64,
                },
            )
            .unwrap();

        // Create TWO otherwise identical bindings on the exact same owner, installation,
        // generator, connection, repository scope, event type, version, and publisher filter:
        // - Ordinary binding A ("ordinary-a", unfiltered)
        // - Filtered binding B ("filter:rule-b", matching filter rule `priority == "high"`)
        for (route_id, app_managed) in [("ordinary-a", false), ("filter:rule-b", true)] {
            store
                .app_inbox(AppInboxOperation::CreateRoute {
                    route: InboxRoute {
                        route_id: route_id.to_string(),
                        owner_id: "alice".to_string(),
                        installation_id: "installed".to_string(),
                        event_name: "received".to_string(),
                        source_event_type: "github.pull_request".to_string(),
                        source_event_version: 1,
                        active: true,
                        paused: false,
                        app_managed,
                        source: Some(InboxSource {
                            generator_id: "github".to_string(),
                            connection_id: "conn-gh-1".to_string(),
                            connection_scope: "org/shared-repo".to_string(),
                            filter_json: "null".to_string(),
                            payload_schema_json: None,
                            manifest_digest: None,
                        }),
                    },
                    now_ms: now as u64,
                })
                .unwrap();
        }
        sched_store
            .upsert_filter_rule_with_route(
                UpsertFilterRuleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "rule-b".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "received".to_string(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".to_string(),
                        value: json!("high"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some("filter:rule-b"),
                now,
            )
            .unwrap();

        // Resolve the real AEDS delivery binding ID for ordinary binding A.
        let resumes = state.event_delivery_resumes("kernel-1", "default").unwrap();
        let claim_a = resumes[0]
            .routes
            .iter()
            .find(|c| c.endpoint_id == "ordinary-a")
            .expect("ordinary-a claim present");
        let binding_a_aeds = claim_a.binding_id.clone();

        // Publish ONE occurrence through `accept_app_event_delivery` addressed ONLY to binding A.
        let envelope = chariox_event_protocol::EventDeliveryEnvelope {
            delivery_id: "del-audience-1".into(),
            binding_id: binding_a_aeds,
            event_type: "github.pull_request".into(),
            event_type_version: 1,
            occurrence_id: "occ-audience-1".into(),
            occurred_at: "2026-12-03T12:00:00.000Z".into(),
            prompt: "PR addressed only to ordinary binding A".into(),
            data: None,
            artifacts: Vec::new(),
            metadata: json!({ "priority": "high" }),
            reply_context: None,
            expires_at_ms: u64::MAX,
        };
        let state_for_delivery = state.clone();
        tokio::task::spawn_blocking(move || {
            state_for_delivery.accept_app_event_delivery(envelope, "kernel-1", "default")
        })
        .await
        .unwrap()
        .unwrap();

        // `app_inbox` MUST contain ONLY binding A's delivery; filtered binding B MUST receive ZERO!
        let AppInboxOutcome::Due(inbox_items) = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: crate::session::unix_epoch_ms().saturating_add(60_000),
                limit: 10,
            })
            .unwrap()
        else {
            panic!("expected due inbox items");
        };
        assert_eq!(inbox_items.len(), 1);
        assert_eq!(inbox_items[0].route_id, "ordinary-a");
        assert!(
            inbox_items.iter().all(|i| i.route_id != "filter:rule-b"),
            "filtered binding B must receive ZERO deliveries when AEDS addressed only ordinary binding A"
        );

        // Even calling `route_filtered_generator_event` with ordinary binding A's binding_id
        // MUST produce zero receipts for filtered binding B.
        let ordinary_a_binding =
            chariox_app_runtime::app_inbox::route_binding_id("alice", "installed", "ordinary-a");
        let ev_for_a = IncomingGeneratorEvent {
            owner_id: "alice",
            binding_id: &ordinary_a_binding,
            generator_id: "github",
            connection_id: "conn-gh-1",
            connection_scope: "org/shared-repo",
            source_event: "github.pull_request",
            source_event_version: 1,
            publisher_filter_json: "null",
            occurrence_id: "occ-audience-2",
            raw_data: None,
            payload: &json!({
                "text": "PR addressed only to A",
                "metadata": { "priority": "high" }
            }),
        };
        assert!(state
            .route_filtered_generator_event(&ev_for_a)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn incomplete_filter_registration_cannot_bypass_filter_and_route_removal_clears_filter_for_reuse(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        fixture_staged_inbox_installation(&store, "alice");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let sched_store = state.app_control().scheduled_events().unwrap().clone();
        let now: i64 = crate::session::unix_epoch_ms() as i64;

        store
            .app_connection_grant(ConnectionGrantCommand::Grant {
                owner: "alice".to_string(),
                installation: "installed".to_string(),
                generator_id: "github".to_string(),
                connection_id: "conn-gh-1".to_string(),
                event_owner_id: "alice".to_string(),
                now_ms: now as u64,
            })
            .unwrap();
        state
            .event_connection_registry()
            .upsert(
                "alice",
                "alice",
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "github".into(),
                    connection_id: "conn-gh-1".into(),
                    status: chariox_event_protocol::AegsConnectionStatus::Ready,
                    metadata: json!({}),
                    expires_at_ms: None,
                    updated_at_ms: now as u64,
                },
            )
            .unwrap();

        // (a) Incomplete filter registration (route created `paused = true`, crash before rule row
        //     is persisted): route MUST NOT admit deliveries or bypass filtering!
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: "filter:half-created".to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: true,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: now as u64,
            })
            .unwrap();
        let resumes = state.event_delivery_resumes("kernel-1", "default").unwrap();
        let half_claim = resumes[0]
            .routes
            .iter()
            .find(|c| c.endpoint_id == "filter:half-created")
            .expect("claim present");
        assert!(
            !half_claim.active,
            "paused incomplete filter route must not be advertised as active"
        );
        let half_env = chariox_event_protocol::EventDeliveryEnvelope {
            delivery_id: "del-half-1".into(),
            binding_id: half_claim.binding_id.clone(),
            event_type: "github.pull_request".into(),
            event_type_version: 1,
            occurrence_id: "occ-half-1".into(),
            occurred_at: "2026-12-03T12:00:00.000Z".into(),
            prompt: "should be refused while paused".into(),
            data: None,
            artifacts: Vec::new(),
            metadata: json!({ "priority": "low" }),
            reply_context: None,
            expires_at_ms: u64::MAX,
        };
        let state_for_half = state.clone();
        tokio::task::spawn_blocking(move || {
            state_for_half.accept_app_event_delivery(half_env, "kernel-1", "default")
        })
        .await
        .unwrap()
        .unwrap();
        let AppInboxOutcome::Due(due_after_half) = store
            .app_inbox(AppInboxOperation::Due {
                now_ms: crate::session::unix_epoch_ms().saturating_add(60_000),
                limit: 10,
            })
            .unwrap()
        else {
            panic!("expected due items");
        };
        assert!(
            due_after_half.is_empty(),
            "incomplete paused filter route must refuse deliveries (zero unfiltered bypass)"
        );

        // (b) Remove a filtered route via `app_routing_remove_route`, then reuse the EXACT SAME
        //     `route_id` for an ordinary unfiltered route -> must NOT inherit the old filter rule!
        let reuse_route_id = "filter:reuse-me";
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: reuse_route_id.to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: false,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: now as u64,
            })
            .unwrap();
        sched_store
            .upsert_filter_rule_with_route(
                UpsertFilterRuleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "reuse-me".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "received".to_string(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".to_string(),
                        value: json!("high"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some(reuse_route_id),
                now,
            )
            .unwrap();
        let low_payload = json!({
            "text": "low priority PR",
            "metadata": { "priority": "low" }
        });
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    reuse_route_id,
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &low_payload,
                )
                .unwrap(),
            RouteFilterDecision::Suppressed
        );

        let scope = RoutingScope {
            owner: "alice".to_string(),
            installation: "installed".to_string(),
            declared: EventRouting {
                generator: "github".to_string(),
                incoming: vec!["received".to_string()],
                max_routes: 4,
            },
        };
        state
            .app_routing_remove_route(&scope, reuse_route_id)
            .await
            .unwrap();
        assert!(
            sched_store
                .list_filter_rules("alice", "installed")
                .unwrap()
                .is_empty(),
            "app_routing_remove_route must delete the associated filter rule"
        );

        // Recreate an ordinary unfiltered route with the EXACT SAME `route_id`!
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: reuse_route_id.to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: false,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: (now + 1_000) as u64,
            })
            .unwrap();
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    reuse_route_id,
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &low_payload,
                )
                .unwrap(),
            RouteFilterDecision::NotFiltered
        );
        let dup = state
            .accept_app_inbox_occurrence(
                "alice",
                "installed",
                reuse_route_id,
                "occ-reused-ordinary",
                low_payload.clone(),
            )
            .await
            .unwrap();
        assert!(!dup);

        // (c) Simulate failed filter-rule cleanup (or crash) after route removal: remove the route
        //     directly in `app_inbox` WITHOUT deleting its rule row, then recreate an ordinary
        //     route with the EXACT SAME `route_id` -> new `route_instance_id` MUST NOT inherit the
        //     stale filter rule and MUST auto-purge it!
        let stale_route_id = "filter:stale-cleanup";
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: stale_route_id.to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: false,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: (now + 2_000) as u64,
            })
            .unwrap();
        let AppInboxOutcome::RouteInstance(Some((_, inst_v1))) = store
            .app_inbox(AppInboxOperation::RouteInstance {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: stale_route_id.into(),
            })
            .unwrap()
        else {
            panic!("expected route instance v1");
        };
        sched_store
            .upsert_filter_rule_with_route_instance(
                UpsertFilterRuleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "stale-cleanup".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "received".to_string(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".to_string(),
                        value: json!("high"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some(stale_route_id),
                Some(&inst_v1),
                false,
                now + 2_000,
            )
            .unwrap();
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    stale_route_id,
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &low_payload,
                )
                .unwrap(),
            RouteFilterDecision::Suppressed
        );
        // Simulate route removal committing while rule cleanup fails/crashes!
        store
            .app_inbox(AppInboxOperation::RemoveRoute {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: stale_route_id.into(),
            })
            .unwrap();
        assert_eq!(
            sched_store
                .list_filter_rules("alice", "installed")
                .unwrap()
                .len(),
            1,
            "stale rule deliberately left behind to simulate failed cleanup"
        );
        // Recreate an ordinary unfiltered route with the EXACT SAME `route_id` (gets new instance_id).
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: stale_route_id.to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: false,
                    app_managed: false,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: (now + 3_000) as u64,
            })
            .unwrap();
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    stale_route_id,
                    "github.pull_request",
                    Some(("github", "conn-gh-1")),
                    &low_payload,
                )
                .unwrap(),
            RouteFilterDecision::NotFiltered,
            "new ordinary route reusing route_id must never inherit stale filter rule from dead instance"
        );
        assert!(
            sched_store
                .list_filter_rules("alice", "installed")
                .unwrap()
                .is_empty(),
            "stale rule from dead route instance must be automatically purged"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupted_filter_registration_resumes_at_both_boundaries_while_intentional_pause_stays_paused(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        fixture_staged_inbox_installation(&store, "alice");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let sched_store = state.app_control().scheduled_events().unwrap().clone();
        let now: i64 = crate::session::unix_epoch_ms() as i64;

        store
            .app_connection_grant(ConnectionGrantCommand::Grant {
                owner: "alice".to_string(),
                installation: "installed".to_string(),
                generator_id: "github".to_string(),
                connection_id: "conn-gh-1".to_string(),
                event_owner_id: "alice".to_string(),
                now_ms: now as u64,
            })
            .unwrap();

        let declared = EventRouting {
            generator: "github".to_string(),
            incoming: vec!["received".to_string()],
            max_routes: 8,
        };
        let scope = RoutingScope {
            owner: "alice".to_string(),
            installation: "installed".to_string(),
            declared: declared.clone(),
        };

        // Boundary 1: interrupted AFTER creating paused route (`paused = true`), BEFORE writing
        // filter rule -> retrying `register_app_filter_rule` MUST persist rule and activate route!
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: "filter:resume-b1".to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: true,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: now as u64,
            })
            .unwrap();

        let resumed_b1 = state
            .register_app_filter_rule(
                declared.clone(),
                "org/repo-a",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "resume-b1".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".into(),
                        value: json!("high"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now + 100,
            )
            .await
            .unwrap();
        assert!(!resumed_b1.pending_activation);
        assert!(resumed_b1.route_instance_id.is_some());
        let AppInboxOutcome::Route(Some(route_b1)) = store
            .app_inbox(AppInboxOperation::Route {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: "filter:resume-b1".into(),
            })
            .unwrap()
        else {
            panic!("expected route b1");
        };
        assert!(
            !route_b1.paused && route_b1.admits(),
            "retrying after Boundary 1 interruption must activate the route"
        );

        // Boundary 2: interrupted AFTER writing rule with `pending_activation = true`, BEFORE
        // unpausing route -> retrying `register_app_filter_rule` MUST activate route and clear flag!
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: "filter:resume-b2".to_string(),
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    event_name: "received".to_string(),
                    source_event_type: "github.pull_request".to_string(),
                    source_event_version: 1,
                    active: true,
                    paused: true,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".to_string(),
                        connection_id: "conn-gh-1".to_string(),
                        connection_scope: "org/repo-a".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: (now + 200) as u64,
            })
            .unwrap();
        let AppInboxOutcome::RouteInstance(Some((_, inst_b2))) = store
            .app_inbox(AppInboxOperation::RouteInstance {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: "filter:resume-b2".into(),
            })
            .unwrap()
        else {
            panic!("expected route instance b2");
        };
        sched_store
            .upsert_filter_rule_with_route_instance(
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "resume-b2".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".into(),
                        value: json!("high"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some("filter:resume-b2"),
                Some(&inst_b2),
                true,
                now + 200,
            )
            .unwrap();

        let resumed_b2 = state
            .register_app_filter_rule(
                declared.clone(),
                "org/repo-a",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "resume-b2".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".into(),
                        value: json!("high"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now + 300,
            )
            .await
            .unwrap();
        assert!(!resumed_b2.pending_activation);
        let AppInboxOutcome::Route(Some(route_b2)) = store
            .app_inbox(AppInboxOperation::Route {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: "filter:resume-b2".into(),
            })
            .unwrap()
        else {
            panic!("expected route b2");
        };
        assert!(
            !route_b2.paused && route_b2.admits(),
            "retrying after Boundary 2 interruption must activate the route"
        );

        // Intentional pause: now pause the ALREADY-ACTIVATED route via `app_routing_set_route_active(false)`
        // and update its filter via `register_app_filter_rule` -> MUST STAY PAUSED!
        state
            .app_routing_set_route_active(&scope, "filter:resume-b2", false)
            .await
            .unwrap();
        let updated_paused = state
            .register_app_filter_rule(
                declared,
                "org/repo-a",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "resume-b2".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Eq {
                        field: "metadata.priority".into(),
                        value: json!("critical"),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now + 400,
            )
            .await
            .unwrap();
        assert!(!updated_paused.pending_activation);
        let AppInboxOutcome::Route(Some(route_b2_after)) = store
            .app_inbox(AppInboxOperation::Route {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: "filter:resume-b2".into(),
            })
            .unwrap()
        else {
            panic!("expected route b2 after update");
        };
        assert!(
            route_b2_after.paused && !route_b2_after.admits(),
            "updating an intentionally paused already-activated filter route MUST NOT unpause it"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn filter_rule_registration_enforces_signed_manifest_and_validates_before_creating_routes(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        fixture_staged_inbox_installation(&store, "alice");
        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let now: i64 = crate::session::unix_epoch_ms() as i64;

        let declared = EventRouting {
            generator: "github".to_string(),
            incoming: vec!["received".to_string()],
            max_routes: 4,
        };
        // Invalid empty filter rejected BEFORE routing/connection checks!
        let err_bad_filter = state
            .register_app_filter_rule(
                declared.clone(),
                "charioxai/chariox",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "bad-ast".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Glob {
                        field: "text".into(),
                        pattern: String::new(),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_bad_filter,
            AppScheduledEventError::Scheduled(ScheduledEventError::InvalidFilter(_))
        ));

        let err_undeclared = state
            .register_app_filter_rule(
                declared.clone(),
                "charioxai/chariox",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "bad-target".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "undeclared".into(),
                    filter: EventFilterExpr::Exists {
                        field: "text".into(),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_undeclared,
            AppScheduledEventError::Routing("EVENT_NOT_DECLARED")
        ));

        let err_no_grant = state
            .register_app_filter_rule(
                declared,
                "charioxai/chariox",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "no-grant".into(),
                    source_event: "github.pull_request".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Exists {
                        field: "text".into(),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_no_grant,
            AppScheduledEventError::Routing("CONNECTION_NOT_GRANTED")
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn packaged_app_schedules_and_filter_rules_enforce_signed_manifest_grants_through_broker()
    {
        use crate::runtime::app_backend_broker;
        use crate::runtime::app_event_routing_broker::{RoutingHost, RoutingHostSlot};
        use crate::runtime::app_http::{FixtureVault, HttpContext, HttpLimits};
        use crate::runtime::event_catalog_control::AegsManagementHttpClient;
        use chariox_app_runtime::worker_peer::{BrokerCancellation, BrokerRequest};
        use chariox_app_runtime::worker_process::test_fixture::{Fixture as NativeFixture, Mode};
        use tokio::sync::Semaphore;

        let schedule_schema = default_schedule_event_payload_schema();
        let events_doc = json!({
            "events": [
                {
                    "name": "scheduled_tick",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": schedule_schema
                },
                {
                    "name": "scheduled_alt",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": default_schedule_event_payload_schema()
                },
                {
                    "name": "received",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "text": { "type": "string" },
                            "priority": { "type": "string" }
                        },
                        "required": ["text"]
                    }
                }
            ]
        });

        let (bytes_both, publisher) = pack_signed_v2_test_app(
            "com.example.packaged-both",
            "1.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 1,
                }),
                event_routing: Some(EventRouting {
                    generator: "github".into(),
                    incoming: vec!["received".into()],
                    max_routes: 4,
                }),
                ..Capabilities::default()
            },
        );
        let (bytes_routing_only, _) = pack_signed_v2_test_app(
            "com.example.packaged-routing-only",
            "1.0.0",
            &events_doc,
            Capabilities {
                event_routing: Some(EventRouting {
                    generator: "github".into(),
                    incoming: vec!["received".into()],
                    max_routes: 4,
                }),
                ..Capabilities::default()
            },
        );
        let (bytes_schedules_only, _) = pack_signed_v2_test_app(
            "com.example.packaged-schedules-only",
            "1.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 2,
                }),
                ..Capabilities::default()
            },
        );
        let (bytes_neither, _) = pack_signed_v2_test_app(
            "com.example.packaged-neither",
            "1.0.0",
            &events_doc,
            Capabilities::default(),
        );

        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        let now: i64 = crate::session::unix_epoch_ms() as i64;

        // Install EACH compiled v2 package's own verified catalog and archive into the kernel.
        let verified_both = install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "inst-both",
            &bytes_both,
            &publisher,
            None,
        );
        let verified_routing_only = install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "inst-routing-only",
            &bytes_routing_only,
            &publisher,
            None,
        );
        let verified_schedules_only = install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "inst-schedules-only",
            &bytes_schedules_only,
            &publisher,
            None,
        );
        let verified_neither = install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "inst-neither",
            &bytes_neither,
            &publisher,
            None,
        );

        store
            .app_connection_grant(ConnectionGrantCommand::Grant {
                owner: "alice".into(),
                installation: "inst-both".into(),
                generator_id: "github".into(),
                connection_id: "conn-gh-1".into(),
                event_owner_id: "alice".into(),
                now_ms: now as u64,
            })
            .unwrap();
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: "filter:rule-1".into(),
                    owner_id: "alice".into(),
                    installation_id: "inst-both".into(),
                    event_name: "received".into(),
                    source_event_type: "github.pull_request".into(),
                    source_event_version: 1,
                    active: true,
                    paused: true,
                    app_managed: true,
                    source: Some(InboxSource {
                        generator_id: "github".into(),
                        connection_id: "conn-gh-1".into(),
                        connection_scope: "org/repo-a".into(),
                        filter_json: "null".into(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: now as u64,
            })
            .unwrap();

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        let host = Arc::new(RoutingHost {
            state: state.clone(),
            management: AegsManagementHttpClient::default(),
        });
        let slot = RoutingHostSlot::default();
        slot.attach(&host);

        let native = Arc::new(
            tokio::task::spawn_blocking(NativeFixture::compile)
                .await
                .unwrap()
                .unwrap(),
        );
        let handle = tokio::runtime::Handle::current();

        let mut _signals = Vec::new();
        let mut broker_req = |method: &str, params: serde_json::Value| {
            let (signal, cancellation) = BrokerCancellation::fixture();
            _signals.push(signal);
            BrokerRequest {
                id: format!("req-{method}"),
                method: method.into(),
                params,
                deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(10),
                cancellation,
                callers: vec![],
                open_calls: vec![],
            }
        };

        // Helper wiring the production `app_backend_broker::broker(...)` against a real
        // spawned worker process + verified v2 package + active kernel catalog.
        let build_broker = |inst_id: &str, verified: &VerifiedAppPackage| {
            let catalog = store.active_app_event_catalog("alice", inst_id).unwrap();
            let (process, observed) = native
                .spawn_for_generation_blocking(
                    Mode::Ready,
                    verified,
                    catalog.installation_id(),
                    catalog.generation(),
                )
                .unwrap();
            let delegate = app_backend_broker::broker(
                store.clone(),
                "alice".into(),
                catalog,
                Arc::new(Semaphore::new(8)),
                &process,
                verified,
                HttpContext {
                    limits: Arc::new(HttpLimits::default()),
                    runtime: handle.clone(),
                    vault: Arc::new(FixtureVault(None)),
                },
                Default::default(),
                slot.clone(),
                crate::runtime::app_folder_grants::AppFolderGrantsControl::new(
                    store.path().with_extension("app-folder-grants.sqlite"),
                ),
            )
            .unwrap();
            (delegate, process, observed)
        };

        // 1. Packaged App WITH both `capabilities.schedules` (maxSchedules=1, incoming=["scheduled_tick"])
        //    and `capabilities.eventRouting` exercises the full production broker for schedules + filters.
        {
            let (broker_both, process_both, observed_both) =
                build_broker("inst-both", &verified_both);

            let sched_ok = broker_both
                .handle(broker_req(
                    "schedules.upsert_schedule",
                    json!({
                        "scheduleId": "digest-1",
                        "eventName": "scheduled_tick",
                        "spec": { "kind": "interval", "interval_ms": 60_000 },
                        "enabled": true,
                        "attestationRef": null
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(sched_ok["scheduleId"], "digest-1");
            assert_eq!(sched_ok["eventName"], "scheduled_tick");
            assert_eq!(sched_ok["enabled"], true);
            let next_fire_ms = sched_ok["nextFireAtMs"].as_i64().unwrap();

            // `schedules.list_schedules` returns the registered schedule.
            let listed = broker_both
                .handle(broker_req("schedules.list_schedules", json!({})))
                .await
                .unwrap();
            let schedules = listed["schedules"].as_array().unwrap();
            assert_eq!(schedules.len(), 1);
            assert_eq!(schedules[0]["scheduleId"], "digest-1");

            // Advancing time past `next_fire_ms` delivers the scheduled event into the App's inbox
            // and validates cleanly against the package's OWN `schemas/events.json`!
            let dispatched = state
                .poll_and_dispatch_scheduled_events(next_fire_ms + 1_000)
                .await
                .unwrap();
            assert_eq!(dispatched.inbox_enqueued, 1);
            assert_eq!(dispatched.acked, 1);

            // Undeclared event in `capabilities.schedules.incoming` is refused even though it exists in events.json.
            let err_undeclared = broker_both
                .handle(broker_req(
                    "schedules.upsert_schedule",
                    json!({
                        "scheduleId": "digest-undeclared",
                        "eventName": "scheduled_alt",
                        "spec": { "kind": "interval", "interval_ms": 60_000 },
                        "enabled": true
                    }),
                ))
                .await
                .unwrap_err();
            assert_eq!(err_undeclared.code, "EVENT_NOT_DECLARED");

            // Second schedule exceeds signed `capabilities.schedules.maxSchedules` (= 1).
            let err_limit = broker_both
                .handle(broker_req(
                    "schedules.upsert_schedule",
                    json!({
                        "scheduleId": "digest-2",
                        "eventName": "scheduled_tick",
                        "spec": { "kind": "interval", "interval_ms": 60_000 },
                        "enabled": true
                    }),
                ))
                .await
                .unwrap_err();
            assert_eq!(err_limit.code, "SCHEDULE_LIMIT_EXCEEDED");

            // `schedules.remove_schedule` deletes `digest-1` and frees its slot against `maxSchedules` (= 1).
            let removed = broker_both
                .handle(broker_req(
                    "schedules.remove_schedule",
                    json!({ "scheduleId": "digest-1" }),
                ))
                .await
                .unwrap();
            assert_eq!(removed, json!({}));

            let listed_empty = broker_both
                .handle(broker_req("schedules.list_schedules", json!({})))
                .await
                .unwrap();
            assert_eq!(listed_empty["schedules"].as_array().unwrap().len(), 0);

            // Removing an unknown schedule returns `SCHEDULE_NOT_FOUND`.
            let err_missing = broker_both
                .handle(broker_req(
                    "schedules.remove_schedule",
                    json!({ "scheduleId": "digest-1" }),
                ))
                .await
                .unwrap_err();
            assert_eq!(err_missing.code, "SCHEDULE_NOT_FOUND");

            // Now `digest-2` succeeds in the freed slot!
            let sched_2 = broker_both
                .handle(broker_req(
                    "schedules.upsert_schedule",
                    json!({
                        "scheduleId": "digest-2",
                        "eventName": "scheduled_tick",
                        "spec": { "kind": "interval", "interval_ms": 60_000 },
                        "enabled": true
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(sched_2["scheduleId"], "digest-2");

            // Filter rule registration succeeds through `routing.upsert_filter_rule` and activates the route.
            let rule_ok = broker_both
                .handle(broker_req(
                    "routing.upsert_filter_rule",
                    json!({
                        "ruleId": "rule-1",
                        "repository": "org/repo-a",
                        "sourceEvent": "github.pull_request",
                        "sourceEventVersion": 1,
                        "targetEvent": "received",
                        "filter": { "op": "eq", "field": "priority", "value": "high" },
                        "enabled": true,
                        "attestationRef": null
                    }),
                ))
                .await
                .unwrap();
            assert_eq!(rule_ok["ruleId"], "rule-1");
            assert_eq!(rule_ok["routeId"], "filter:rule-1");
            assert_eq!(rule_ok["enabled"], true);
            assert_eq!(
                state
                    .evaluate_route_filter_delivery(
                        "alice",
                        "inst-both",
                        "filter:rule-1",
                        "github.pull_request",
                        Some(("github", "conn-gh-1")),
                        &json!({ "text": "skip", "priority": "low" }),
                    )
                    .unwrap(),
                RouteFilterDecision::Suppressed
            );
            assert!(matches!(
                state
                    .evaluate_route_filter_delivery(
                        "alice",
                        "inst-both",
                        "filter:rule-1",
                        "github.pull_request",
                        Some(("github", "conn-gh-1")),
                        &json!({ "text": "deliver", "priority": "high" }),
                    )
                    .unwrap(),
                RouteFilterDecision::Matched(matched) if matched.rule_id == "rule-1"
            ));

            drop(process_both);
            assert!(observed_both.was_reaped());
        }

        // 2. Packaged App declaring ONLY `capabilities.eventRouting` (NO `capabilities.schedules`) is REFUSED all schedule methods.
        {
            let (broker_routing_only, process, observed) =
                build_broker("inst-routing-only", &verified_routing_only);
            for (method, params) in [
                (
                    "schedules.upsert_schedule",
                    json!({
                        "scheduleId": "forbidden-sched",
                        "eventName": "scheduled_tick",
                        "spec": { "kind": "interval", "interval_ms": 60_000 },
                        "enabled": true
                    }),
                ),
                ("schedules.list_schedules", json!({})),
                (
                    "schedules.remove_schedule",
                    json!({ "scheduleId": "forbidden-sched" }),
                ),
            ] {
                let err = broker_routing_only
                    .handle(broker_req(method, params))
                    .await
                    .unwrap_err();
                assert_eq!(err.code, "METHOD_UNAVAILABLE", "method {method}");
            }
            drop(process);
            assert!(observed.was_reaped());
        }

        // 3. Packaged App declaring ONLY `capabilities.schedules` (NO `capabilities.eventRouting`) is REFUSED filter rules.
        {
            let (broker_schedules_only, process, observed) =
                build_broker("inst-schedules-only", &verified_schedules_only);
            let err_no_routing_cap = broker_schedules_only
                .handle(broker_req(
                    "routing.upsert_filter_rule",
                    json!({
                        "ruleId": "forbidden-rule",
                        "repository": "org/repo-a",
                        "sourceEvent": "github.pull_request",
                        "sourceEventVersion": 1,
                        "targetEvent": "received",
                        "filter": { "op": "exists", "field": "text" },
                        "enabled": true
                    }),
                ))
                .await
                .unwrap_err();
            assert_eq!(err_no_routing_cap.code, "METHOD_UNAVAILABLE");
            drop(process);
            assert!(observed.was_reaped());
        }

        // 4. Packaged App declaring NEITHER capability is REFUSED both schedules and filter rules.
        {
            let (broker_neither, process, observed) =
                build_broker("inst-neither", &verified_neither);
            assert_eq!(
                broker_neither
                    .handle(broker_req(
                        "schedules.upsert_schedule",
                        json!({
                            "scheduleId": "none-sched",
                            "eventName": "scheduled_tick",
                            "spec": { "kind": "interval", "interval_ms": 60_000 },
                            "enabled": true
                        }),
                    ))
                    .await
                    .unwrap_err()
                    .code,
                "METHOD_UNAVAILABLE"
            );
            assert_eq!(
                broker_neither
                    .handle(broker_req(
                        "routing.upsert_filter_rule",
                        json!({
                            "ruleId": "none-rule",
                            "repository": "org/repo-a",
                            "sourceEvent": "github.pull_request",
                            "sourceEventVersion": 1,
                            "targetEvent": "received",
                            "filter": { "op": "exists", "field": "text" },
                            "enabled": true
                        }),
                    ))
                    .await
                    .unwrap_err()
                    .code,
                "METHOD_UNAVAILABLE"
            );
            drop(process);
            assert!(observed.was_reaped());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upgrade_dropping_schedules_capability_stops_existing_schedules_immediately() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();

        let events_doc = json!({
            "events": [
                {
                    "name": "scheduled_tick",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": default_schedule_event_payload_schema()
                }
            ]
        });
        let (v1_bytes, publisher) = pack_signed_v2_test_app(
            "com.example.revoke-sched",
            "1.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 2,
                }),
                ..Capabilities::default()
            },
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v1_bytes,
            &publisher,
            None,
        );

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "s1".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // v1 fires cleanly on its first slot.
        let r1 = state
            .poll_and_dispatch_scheduled_events(t0 + 60_000)
            .await
            .unwrap();
        assert_eq!(r1.inbox_enqueued, 1);
        assert_eq!(r1.acked, 1);

        // Simulate a due outbox occurrence already persisted right before the upgrade commits.
        let sched_store = state.app_control().scheduled_events().unwrap();
        let pre_upgrade_due = sched_store.poll_due_occurrences(t0 + 120_000).unwrap();
        assert_eq!(pre_upgrade_due.len(), 1);

        // Upgrade to v2 with `capabilities.schedules` removed.
        let (v2_bytes, _) = pack_signed_v2_test_app(
            "com.example.revoke-sched",
            "2.0.0",
            &events_doc,
            Capabilities::default(),
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v2_bytes,
            &publisher,
            Some(1),
        );

        // Dispatch after upgrade MUST NOT enqueue the pre-existing outbox row OR any future slot.
        let r2 = state
            .poll_and_dispatch_scheduled_events(t0 + 120_000)
            .await
            .unwrap();
        assert_eq!(r2.inbox_enqueued, 0);
        assert!(sched_store.list_pending_occurrences().unwrap().is_empty());
        let failures = sched_store
            .list_terminal_failed_occurrences("alice", "installed")
            .unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].reason, "schedule_capability_revoked");

        let schedules = sched_store.list_schedules("alice", "installed").unwrap();
        assert_eq!(schedules.len(), 1);
        assert!(!schedules[0].enabled);

        // Subsequent dispatch ticks stay completely silent.
        let r3 = state
            .poll_and_dispatch_scheduled_events(t0 + 180_000)
            .await
            .unwrap();
        assert_eq!(r3.polled, 0);
        assert_eq!(r3.inbox_enqueued, 0);

        // Registering a new schedule on v2 is rejected because the signed capability was dropped.
        let err = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "s2".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0 + 180_000,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AppScheduledEventError::Routing("METHOD_UNAVAILABLE")
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upgrade_removing_one_declared_schedule_event_stops_only_that_schedule() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();

        let events_doc = json!({
            "events": [
                {
                    "name": "scheduled_tick",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": default_schedule_event_payload_schema()
                },
                {
                    "name": "scheduled_alt",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": default_schedule_event_payload_schema()
                }
            ]
        });
        let (v1_bytes, publisher) = pack_signed_v2_test_app(
            "com.example.narrow-events",
            "1.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into(), "scheduled_alt".into()],
                    max_schedules: 4,
                }),
                ..Capabilities::default()
            },
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v1_bytes,
            &publisher,
            None,
        );

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        for (id, ev) in [("s-tick", "scheduled_tick"), ("s-alt", "scheduled_alt")] {
            state
                .register_app_schedule(
                    UpsertScheduleRequest {
                        owner_id: "alice".into(),
                        installation_id: "installed".into(),
                        schedule_id: id.into(),
                        event_name: ev.into(),
                        spec: ScheduleSpec::Interval {
                            interval_ms: 60_000,
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    t0,
                )
                .await
                .unwrap();
        }

        // Both fire on v1.
        let r1 = state
            .poll_and_dispatch_scheduled_events(t0 + 60_000)
            .await
            .unwrap();
        assert_eq!(r1.inbox_enqueued, 2);

        // Upgrade to v2 removing `scheduled_alt` from `capabilities.schedules.incoming`
        // (even though `scheduled_alt` remains declared in `schemas/events.json`).
        let (v2_bytes, _) = pack_signed_v2_test_app(
            "com.example.narrow-events",
            "2.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 4,
                }),
                ..Capabilities::default()
            },
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v2_bytes,
            &publisher,
            Some(1),
        );

        // Only `s-tick` fires on v2; `s-alt` is disabled and never fires again.
        let r2 = state
            .poll_and_dispatch_scheduled_events(t0 + 120_000)
            .await
            .unwrap();
        assert_eq!(r2.inbox_enqueued, 1);

        let schedules = state
            .list_app_schedules("alice", "installed")
            .await
            .unwrap();
        let tick = schedules
            .iter()
            .find(|s| s.schedule_id == "s-tick")
            .unwrap();
        let alt = schedules.iter().find(|s| s.schedule_id == "s-alt").unwrap();
        assert!(tick.enabled);
        assert!(!alt.enabled);

        let r3 = state
            .poll_and_dispatch_scheduled_events(t0 + 180_000)
            .await
            .unwrap();
        assert_eq!(r3.inbox_enqueued, 1);

        // Attempting to re-register `s-alt` is refused because `scheduled_alt` is no longer in `schedules.incoming`.
        let err = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "s-alt".into(),
                    event_name: "scheduled_alt".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0 + 180_000,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppScheduledEventError::UndeclaredEvent(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upgrade_lowering_max_schedules_enforces_cap_deterministically() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();

        let events_doc = json!({
            "events": [
                {
                    "name": "scheduled_tick",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": default_schedule_event_payload_schema()
                }
            ]
        });
        let (v1_bytes, publisher) = pack_signed_v2_test_app(
            "com.example.lower-cap",
            "1.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 3,
                }),
                ..Capabilities::default()
            },
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v1_bytes,
            &publisher,
            None,
        );

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        for (offset, id) in [(0, "s-first"), (1, "s-second"), (2, "s-third")] {
            state
                .register_app_schedule(
                    UpsertScheduleRequest {
                        owner_id: "alice".into(),
                        installation_id: "installed".into(),
                        schedule_id: id.into(),
                        event_name: "scheduled_tick".into(),
                        spec: ScheduleSpec::Interval {
                            interval_ms: 60_000,
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    t0 + offset,
                )
                .await
                .unwrap();
        }

        // All 3 schedules fire on v1.
        let r1 = state
            .poll_and_dispatch_scheduled_events(t0 + 60_002)
            .await
            .unwrap();
        assert_eq!(r1.inbox_enqueued, 3);

        // Upgrade to v2 lowering `maxSchedules` from 3 -> 1.
        let (v2_bytes, _) = pack_signed_v2_test_app(
            "com.example.lower-cap",
            "2.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 1,
                }),
                ..Capabilities::default()
            },
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v2_bytes,
            &publisher,
            Some(1),
        );

        // Only the earliest schedule (`s-first`) remains enabled and fires; `s-second` and `s-third` stop.
        let r2 = state
            .poll_and_dispatch_scheduled_events(t0 + 120_002)
            .await
            .unwrap();
        assert_eq!(r2.inbox_enqueued, 1);

        let schedules = state
            .list_app_schedules("alice", "installed")
            .await
            .unwrap();
        assert_eq!(schedules.len(), 3);
        assert!(
            schedules
                .iter()
                .find(|s| s.schedule_id == "s-first")
                .unwrap()
                .enabled
        );
        assert!(
            !schedules
                .iter()
                .find(|s| s.schedule_id == "s-second")
                .unwrap()
                .enabled
        );
        assert!(
            !schedules
                .iter()
                .find(|s| s.schedule_id == "s-third")
                .unwrap()
                .enabled
        );

        let r3 = state
            .poll_and_dispatch_scheduled_events(t0 + 180_002)
            .await
            .unwrap();
        assert_eq!(r3.inbox_enqueued, 1);

        // Re-enabling `s-second` while `s-first` is enabled fails against the lowered cap (= 1).
        let err_reenable = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "s-second".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0 + 180_002,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err_reenable,
            AppScheduledEventError::Scheduled(ScheduledEventError::ScheduleLimitExceeded {
                max: 1
            })
        ));

        // Removing all 3 old schedules frees the slot so a fresh schedule succeeds under `maxSchedules = 1`.
        for id in ["s-first", "s-second", "s-third"] {
            state
                .remove_app_schedule("alice", "installed", id)
                .await
                .unwrap();
        }
        let replacement = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "s-replacement".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0 + 180_004,
            )
            .await
            .unwrap();
        assert_eq!(replacement.schedule_id, "s-replacement");
        assert!(replacement.enabled);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn publisher_revoke_and_reenroll_preserves_schedules_and_uses_capability_cache() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();

        let events_doc = json!({
            "events": [
                {
                    "name": "scheduled_tick",
                    "schemaVersion": 1,
                    "direction": "incoming",
                    "payloadSchema": default_schedule_event_payload_schema()
                }
            ]
        });
        let (v1_bytes, publisher) = pack_signed_v2_test_app(
            "com.example.revoke-resume",
            "1.0.0",
            &events_doc,
            Capabilities {
                schedules: Some(ScheduleAccess {
                    incoming: vec!["scheduled_tick".into()],
                    max_schedules: 2,
                }),
                ..Capabilities::default()
            },
        );
        install_or_upgrade_verified_v2_package(
            &store,
            "alice",
            "installed",
            &v1_bytes,
            &publisher,
            None,
        );

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "s1".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // Multiple periodic dispatch passes reuse the verified capability cache with 1 archive verify.
        let r1 = state
            .poll_and_dispatch_scheduled_events(t0 + 60_000)
            .await
            .unwrap();
        assert_eq!(r1.inbox_enqueued, 1);
        let r2 = state
            .poll_and_dispatch_scheduled_events(t0 + 120_000)
            .await
            .unwrap();
        assert_eq!(r2.inbox_enqueued, 1);
        let cache = state.app_control().schedule_capabilities_cache();
        assert_eq!(
            cache.verify_count(),
            1,
            "repeated sync & dispatch passes on unchanged (gen, digest, trust_revision) must hit cache"
        );

        // Seed an unacked outbox occurrence right before temporarily revoking the publisher.
        let sched_store = state.app_control().scheduled_events().unwrap();
        let pre_revoke_due = sched_store.poll_due_occurrences(t0 + 180_000).unwrap();
        assert_eq!(pre_revoke_due.len(), 1);

        // Temporarily revoke the publisher -> standing moves to Refused and dispatch stops,
        // WITHOUT disabling schedules or terminally settling/wiping pending outbox rows!
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Revoke {
                    publisher_id: publisher.publisher_id.clone(),
                    key_id: publisher.key_id.clone(),
                    expected_revision: 1,
                    decision: TrustDecision {
                        decision_id: "temp-revoke".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: (t0 + 180_500) as u64,
                },
            )
            .unwrap();

        let while_revoked = state
            .poll_and_dispatch_scheduled_events(t0 + 181_000)
            .await
            .unwrap();
        assert_eq!(while_revoked.inbox_enqueued, 0);
        assert_eq!(while_revoked.terminal_failed, 0);
        assert_eq!(
            sched_store
                .subscription_standing("alice", "installed")
                .unwrap()
                .unwrap()
                .lifecycle_standing,
            LifecycleStanding::Refused
        );
        let schedules_while_revoked = sched_store.list_schedules("alice", "installed").unwrap();
        assert_eq!(schedules_while_revoked.len(), 1);
        assert!(
            schedules_while_revoked[0].enabled,
            "temporary publisher revocation must NOT disable durable schedules"
        );
        assert!(
            sched_store
                .list_terminal_failed_occurrences("alice", "installed")
                .unwrap()
                .is_empty(),
            "temporary publisher revocation must NOT terminally settle pending outbox rows"
        );

        // Re-enroll the publisher (trust revision 2 -> 3): cache invalidates automatically,
        // standing resumes to Allowed, and BOTH the preserved pending outbox row and subsequent
        // slots deliver cleanly!
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Enroll {
                    publisher: publisher.clone(),
                    expected_revision: 2,
                    decision: TrustDecision {
                        decision_id: "reenroll-publisher".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: (t0 + 182_000) as u64,
                },
            )
            .unwrap();

        let resumed_outbox = state
            .poll_and_dispatch_scheduled_events(t0 + 183_000)
            .await
            .unwrap();
        assert_eq!(resumed_outbox.inbox_enqueued, 1);
        assert_eq!(resumed_outbox.acked, 1);
        assert_eq!(
            cache.verify_count(),
            2,
            "re-enrolling publisher bumps trust_revision and triggers exactly one fresh verify"
        );

        let resumed_next = state
            .poll_and_dispatch_scheduled_events(t0 + 240_000)
            .await
            .unwrap();
        assert_eq!(resumed_next.inbox_enqueued, 1);
        assert_eq!(resumed_next.acked, 1);
        assert_eq!(cache.verify_count(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transient_active_trust_error_on_active_installation_preserves_schedules_and_outbox() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let _hold_wake_pump = state
            .app_control()
            .wake_pump()
            .try_begin_requested(0)
            .unwrap();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "survive-trust-err".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        let sched = state.app_control().scheduled_events().unwrap().clone();
        let fire_at = t0 + 60_000;
        let seeded = sched.poll_due_occurrences(fire_at).unwrap();
        assert_eq!(seeded.len(), 1);
        sched
            .upsert_filter_rule_with_route(
                UpsertFilterRuleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    rule_id: "survive-rule".into(),
                    source_event: "github.push".into(),
                    target_event: "received".into(),
                    filter: EventFilterExpr::Exists {
                        field: "text".into(),
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                Some("filter:survive-rule"),
                t0,
            )
            .unwrap();

        // Simulate `active_app_release_trust_binding` returning `NotActive` while
        // `get_app_installation` still sees `active.is_some()` by temporarily moving
        // the `app_installation_stage_trust` row aside.
        let saved_trust_row: (
            String,
            i64,
            i64,
            String,
            String,
            String,
            String,
            i64,
            String,
        ) = {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            let row = conn
                .query_row(
                    "SELECT installation_id, generation, base_generation, owner_id,
                            package_digest, publisher_id, key_id, trust_revision,
                            public_key_fingerprint
                     FROM app_installation_stage_trust
                     WHERE owner_id = 'alice' AND installation_id = 'installed'
                     LIMIT 1",
                    [],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                        ))
                    },
                )
                .unwrap();
            conn.execute(
                "DELETE FROM app_installation_stage_trust
                 WHERE owner_id = 'alice' AND installation_id = 'installed'",
                [],
            )
            .unwrap();
            row
        };

        // Sync MUST treat this as transient (skip installation), NEVER calling `remove_installation`!
        let skipped = state
            .poll_and_dispatch_scheduled_events(fire_at + 1_000)
            .await
            .unwrap();
        assert_eq!(skipped.skipped_installations, 1);
        assert_eq!(skipped.inbox_enqueued, 0);
        assert_eq!(sched.list_schedules("alice", "installed").unwrap().len(), 1);
        assert!(sched.list_schedules("alice", "installed").unwrap()[0].enabled);
        assert_eq!(sched.list_pending_occurrences().unwrap().len(), 1);
        assert_eq!(
            sched.list_filter_rules("alice", "installed").unwrap().len(),
            1
        );
        assert!(sched
            .subscription_standing("alice", "installed")
            .unwrap()
            .is_some());

        // Restore the trust binding row -> next pass delivers the preserved outbox occurrence!
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute(
                "INSERT INTO app_installation_stage_trust (
                    installation_id, generation, base_generation, owner_id,
                    package_digest, publisher_id, key_id, trust_revision,
                    public_key_fingerprint
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    saved_trust_row.0,
                    saved_trust_row.1,
                    saved_trust_row.2,
                    saved_trust_row.3,
                    saved_trust_row.4,
                    saved_trust_row.5,
                    saved_trust_row.6,
                    saved_trust_row.7,
                    saved_trust_row.8,
                ],
            )
            .unwrap();
        }
        let recovered = state
            .poll_and_dispatch_scheduled_events(fire_at + 2_000)
            .await
            .unwrap();
        assert_eq!(recovered.skipped_installations, 0);
        assert_eq!(recovered.inbox_enqueued, 1);
        assert_eq!(recovered.acked, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remove_app_schedule_removes_route_before_schedule_so_retry_leaves_no_orphan() {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        install_scheduled_test_app(&store, "alice", "installed");

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();
        let t0: i64 = crate::session::unix_epoch_ms() as i64;

        state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".into(),
                    installation_id: "installed".into(),
                    schedule_id: "retry-rm".into(),
                    event_name: "scheduled_tick".into(),
                    spec: ScheduleSpec::Interval {
                        interval_ms: 60_000,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                t0,
            )
            .await
            .unwrap();

        // Inject a transient failure on `DELETE FROM app_inbox_routes`.
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_route_delete
                 BEFORE DELETE ON app_inbox_routes
                 BEGIN
                     SELECT RAISE(ABORT, 'injected route delete failure');
                 END;",
            )
            .unwrap();
        }

        let err = state
            .remove_app_schedule("alice", "installed", "retry-rm")
            .await
            .unwrap_err();
        assert!(matches!(err, AppScheduledEventError::State(_)));

        // Because route removal runs BEFORE schedule deletion, the schedule row MUST still exist
        // so retrying after the transient failure succeeds and leaves ZERO orphaned `sched:` route.
        let sched = state.app_control().scheduled_events().unwrap();
        assert_eq!(sched.list_schedules("alice", "installed").unwrap().len(), 1);

        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch("DROP TRIGGER fail_route_delete;")
                .unwrap();
        }

        state
            .remove_app_schedule("alice", "installed", "retry-rm")
            .await
            .unwrap();
        assert!(sched
            .list_schedules("alice", "installed")
            .unwrap()
            .is_empty());
        let route_after = store
            .app_inbox(AppInboxOperation::Route {
                owner: "alice".into(),
                installation: "installed".into(),
                route_id: schedule_route_id("retry-rm"),
            })
            .unwrap();
        assert!(
            matches!(route_after, AppInboxOutcome::Route(None)),
            "schedule route must be completely removed after retry"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cloud_enrollment_migrates_scheduled_events_sidecar_and_preserves_filter_rules_and_schedules(
    ) {
        let mut config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let t0: i64 = crate::session::unix_epoch_ms() as i64;
        let fire_at = t0 + 60_000;

        // 1. Set up a local installation with a schedule, pending outbox row, filter rule,
        //    and subscription standing under `"local"`, then drop the kernel to simulate restart.
        {
            let app = DaemonApp::bootstrap(config.clone()).unwrap();
            let store = app.durable_state_store();
            install_scheduled_test_app(&store, "local", "installed");

            let router =
                CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
            let state = router.runtime_state();
            state
                .register_app_schedule(
                    UpsertScheduleRequest {
                        owner_id: "local".into(),
                        installation_id: "installed".into(),
                        schedule_id: "enroll-sched".into(),
                        event_name: "scheduled_tick".into(),
                        spec: ScheduleSpec::Interval {
                            interval_ms: 60_000,
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    t0,
                )
                .await
                .unwrap();

            // Create a pending outbox row by polling due schedules directly on the sidecar store.
            let sched_store = state.app_control().scheduled_events().unwrap();
            let due = sched_store.poll_due_occurrences(fire_at + 1_000).unwrap();
            assert_eq!(due.len(), 1);

            // Grant the connection and create a filtered inbox route + filter rule under `"local"`.
            store
                .app_connection_grant(ConnectionGrantCommand::Grant {
                    owner: "local".into(),
                    installation: "installed".into(),
                    generator_id: "github".into(),
                    connection_id: "conn-1".into(),
                    event_owner_id: "local".into(),
                    now_ms: t0 as u64,
                })
                .unwrap();
            store
                .app_inbox(AppInboxOperation::CreateRoute {
                    route: InboxRoute {
                        route_id: "filter:enroll-rule".into(),
                        owner_id: "local".into(),
                        installation_id: "installed".into(),
                        event_name: "scheduled_tick".into(),
                        source_event_type: "github.pull_request".into(),
                        source_event_version: 1,
                        active: true,
                        paused: false,
                        app_managed: true,
                        source: Some(InboxSource {
                            generator_id: "github".into(),
                            connection_id: "conn-1".into(),
                            connection_scope: "org/repo".into(),
                            filter_json: "null".into(),
                            payload_schema_json: None,
                            manifest_digest: None,
                        }),
                    },
                    now_ms: t0 as u64,
                })
                .unwrap();
            let route_instance_id = match store
                .app_inbox(AppInboxOperation::RouteInstance {
                    owner: "local".into(),
                    installation: "installed".into(),
                    route_id: "filter:enroll-rule".into(),
                })
                .unwrap()
            {
                AppInboxOutcome::RouteInstance(Some((_, inst_id))) => Some(inst_id),
                other => panic!("expected RouteInstance, got {other:?}"),
            };
            sched_store
                .upsert_filter_rule_with_route_instance(
                    UpsertFilterRuleRequest {
                        owner_id: "local".into(),
                        installation_id: "installed".into(),
                        rule_id: "enroll-rule".into(),
                        source_event: "github.pull_request".into(),
                        target_event: "scheduled_tick".into(),
                        filter: EventFilterExpr::Eq {
                            field: "priority".into(),
                            value: json!("high"),
                        },
                        enabled: true,
                        attestation_ref: None,
                    },
                    Some("filter:enroll-rule"),
                    route_instance_id.as_deref(),
                    false,
                    t0,
                )
                .unwrap();
        }

        // 2. Restart with Cloud enrollment configured BEFORE `scheduled_events()` is lazily opened.
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "cloud-owner-932".into(),
            realm_id: "realm".into(),
            kernel_id: Some(config.daemon_id.clone()),
            ..Default::default()
        });
        let app = DaemonApp::bootstrap(config).unwrap();
        // Second call verifies idempotency and cache invalidation.
        app.enroll_existing_local_state().unwrap();

        let router =
            CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 4);
        let state = router.runtime_state();

        // 3. Immediately after enrollment, filter rules MUST evaluate under the enrolled owner
        //    (never bypassed as `NotFiltered`).
        let dropped = state
            .evaluate_route_filter_delivery(
                "cloud-owner-932",
                "installed",
                "filter:enroll-rule",
                "github.pull_request",
                Some(("github", "conn-1")),
                &json!({"priority": "low"}),
            )
            .unwrap();
        assert!(
            matches!(dropped, RouteFilterDecision::Suppressed),
            "non-matching delivery must be suppressed after enrollment, got {dropped:?}"
        );
        let matched = state
            .evaluate_route_filter_delivery(
                "cloud-owner-932",
                "installed",
                "filter:enroll-rule",
                "github.pull_request",
                Some(("github", "conn-1")),
                &json!({"priority": "high"}),
            )
            .unwrap();
        assert!(
            matches!(matched, RouteFilterDecision::Matched(_)),
            "matching delivery must match migrated rule after enrollment, got {matched:?}"
        );

        // 4. Maintenance standing sync MUST NOT wipe schedules, outbox items, or filter rules.
        let skipped = state
            .sync_all_tracked_event_standings(fire_at + 2_000)
            .await
            .unwrap();
        assert!(
            skipped.is_empty(),
            "enrolled installation must remain valid"
        );

        let sched_store = state.app_control().scheduled_events().unwrap();
        assert!(sched_store
            .list_schedules("local", "installed")
            .unwrap()
            .is_empty());
        assert_eq!(
            sched_store
                .list_schedules("cloud-owner-932", "installed")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            sched_store
                .list_filter_rules("cloud-owner-932", "installed")
                .unwrap()
                .len(),
            1
        );
        assert!(sched_store
            .subscription_standing("cloud-owner-932", "installed")
            .unwrap()
            .is_some_and(|s| s.is_eligible()));
        let pending = sched_store.list_pending_occurrences().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].owner_id, "cloud-owner-932");
    }
}
