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

use chariox_app_package::EventRouting;
use chariox_app_runtime::app_inbox::{InboxError, InboxRoute};
use chariox_app_runtime::scheduled_events::{
    sample_schedule_payload, EventFilterRuleRecord, EventScheduleRecord, RouteFilterDecision,
    ScheduledEventError, SubscriptionStanding, UpsertFilterRuleRequest, UpsertScheduleRequest,
};
use serde_json::Value;

use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
use crate::durable_state::app_worker_lifecycle::StartGate;
use crate::local::AppRequestErrorCode;
use crate::runtime::event_catalog_control::AegsManagementHttpClient;
use crate::runtime::state::{KernelRuntimeState, RouteSpec, RoutingError, RoutingScope};

pub const SCHEDULE_ROUTE_PREFIX: &str = "sched:";
pub const FILTER_ROUTE_PREFIX: &str = "filter:";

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
}

/// Validated generator event context passed when evaluating filtered rules on an incoming
/// event so every rule is checked strictly against its OWN pinned generator binding.
#[derive(Debug, Clone)]
pub struct IncomingGeneratorEvent<'a> {
    pub owner_id: &'a str,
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

impl crate::app::DaemonApp {
    /// Updates authoritative subscription standing for `(owner_id, installation_id)` in the
    /// kernel's durable scheduled-events store.
    pub fn set_app_event_subscription_standing(
        &self,
        owner_id: &str,
        installation_id: &str,
        active: bool,
        now_ms: i64,
    ) -> Result<SubscriptionStanding, AppScheduledEventError> {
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

    /// Synchronizes an installation's durable scheduled/filtered event standing with the
    /// kernel's authoritative installation lifecycle (`InstallationStatus` + `app_worker_start_gate`):
    /// - Uninstalled / inactive installation -> deletes schedules, outbox, rules, and standing.
    /// - User-stopped (paused), publisher-revoked (`Refused`), or quarantined -> sets `active = false`.
    /// - Active & trusted (`StartGate::Allowed`) -> enables standing when no standing row exists yet
    ///   (Stage 1 default) or when explicitly re-enabled by a Start/Restart lifecycle transition
    ///   (`force_reenable_if_allowed = true`), while preserving an explicit subscription revocation
    ///   otherwise.
    pub(crate) async fn sync_app_event_standing_from_lifecycle(
        &self,
        owner_id: &str,
        installation_id: &str,
        force_reenable_if_allowed: bool,
        now_ms: i64,
    ) -> Result<bool, AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let sched_store = self.app_control().scheduled_events()?.clone();
        let owner = owner_id.to_owned();
        let installation = installation_id.to_owned();
        tokio::task::spawn_blocking(move || {
            sync_installation_standing_blocking(
                &durable,
                &sched_store,
                &owner,
                &installation,
                force_reenable_if_allowed,
                now_ms,
            )
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
    }

    async fn sync_all_tracked_event_standings(
        &self,
        now_ms: i64,
    ) -> Result<(), AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let sched_store = self.app_control().scheduled_events()?.clone();
        tokio::task::spawn_blocking(move || {
            let tracked = sched_store.list_tracked_installations()?;
            for (owner, installation) in tracked {
                let _ = sync_installation_standing_blocking(
                    &durable,
                    &sched_store,
                    &owner,
                    &installation,
                    false,
                    now_ms,
                )?;
            }
            Ok::<(), AppScheduledEventError>(())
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
    pub async fn register_app_schedule(
        &self,
        req: UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<EventScheduleRecord, AppScheduledEventError> {
        let sched_store = self.app_control().scheduled_events()?.clone();

        // 1. Validate schedule_id length, cadence, attestation_ref, and per-installation cap
        //    BEFORE touching `app_inbox_routes` so failed calls consume zero route slots.
        let req_check = req.clone();
        tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || sched_store.validate_schedule_request(&req_check, now_ms)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        // 2. Verify active signed release declares `event_name` AND accepts the schedule payload contract.
        let durable = self.durable_state_store().clone();
        let owner = req.owner_id.clone();
        let installation = req.installation_id.clone();
        let event_name = req.event_name.clone();
        let schedule_id = req.schedule_id.clone();
        let route_id = schedule_route_id(&req.schedule_id);
        let existing_route = tokio::task::spawn_blocking({
            let route_id = route_id.clone();
            move || {
                let (_, catalog) = durable
                    .active_app_incoming_catalog(&owner, &installation)
                    .map_err(map_active_release_error)?;
                if catalog.version(&event_name).is_none() {
                    return Err(AppScheduledEventError::UndeclaredEvent(event_name));
                }
                let sample = sample_schedule_payload(&schedule_id, &event_name, now_ms);
                if catalog.validate(&event_name, &sample).is_err() {
                    return Err(AppScheduledEventError::IncompatibleEventSchema(event_name));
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
                    AppInboxOutcome::Route(existing) => Ok(existing),
                    _ => Err(AppScheduledEventError::State(
                        "unexpected app_inbox route outcome".to_string(),
                    )),
                }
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
            move || sched_store.upsert_schedule(req, now_ms)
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

    /// Registers a deterministic event filter rule after:
    /// 1. Validating the filter AST, bounds, and rule cap BEFORE touching `app_inbox_routes`.
    /// 2. Enforcing signed manifest + generator connection/resource/event checks via
    ///    `app_routing_ensure_route` (which also rejects incompatible updates).
    /// 3. Storing the explicit `route_id` association on `app_event_filter_rules` (never
    ///    relying on `filter:` prefix matching).
    pub async fn register_app_filter_rule(
        &self,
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
        let existed_before = {
            let durable = self.durable_state_store().clone();
            let owner = req.owner_id.clone();
            let installation = req.installation_id.clone();
            let rid = route_id.clone();
            tokio::task::spawn_blocking(move || {
                matches!(
                    durable.app_inbox(AppInboxOperation::Route {
                        owner,
                        installation,
                        route_id: rid,
                    }),
                    Ok(AppInboxOutcome::Route(Some(_)))
                )
            })
            .await
            .unwrap_or(false)
        };

        let scope = RoutingScope {
            owner: req.owner_id.clone(),
            installation: req.installation_id.clone(),
            declared,
        };
        let client = AegsManagementHttpClient::default();
        self.app_routing_ensure_route(
            &client,
            &scope,
            RouteSpec {
                route_id: route_id.clone(),
                event: req.target_event.clone(),
                repository: repository.to_string(),
                source_event_type: req.source_event.clone(),
                source_event_version,
            },
        )
        .await?;

        let owner_for_sync = req.owner_id.clone();
        let inst_for_sync = req.installation_id.clone();
        let rid_for_store = route_id.clone();
        let persist_res = tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || sched_store.upsert_filter_rule_with_route(req, Some(&rid_for_store), now_ms)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?;

        let saved = match persist_res {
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
        self.sync_all_tracked_event_standings(now_ms).await?;

        let sched_store = self.app_control().scheduled_events()?.clone();
        let due = tokio::task::spawn_blocking({
            let sched_store = sched_store.clone();
            move || sched_store.poll_due_occurrences(now_ms)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        let mut report = ScheduledDispatchReport {
            polled: due.len(),
            ..ScheduledDispatchReport::default()
        };

        for occ in due {
            // Deliver the declared named incoming event + payload durably and idempotently
            // through `app_inbox` (which deduplicates across both pending and settled rows for
            // `DEDUPE_WINDOW_MS` and triggers `app_inbox_pass` via `request_app_wake_pump`).
            let route_id = schedule_route_id(&occ.schedule_id);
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
                Err(_) => {
                    // NEVER acknowledge on schema failure or transient inbox storage error:
                    // keep the outbox row pending for retry.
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
            }
        }

        Ok(report)
    }

    /// Evaluates whether an AEDS delivery bound to `route_id` is governed by an explicitly
    /// associated filter rule in `app_event_filter_rules`.
    ///
    /// Routes without an explicit filter rule association (including ordinary routes legitimately
    /// named `filter:deploy`) return `RouteFilterDecision::NotFiltered` and deliver normally.
    pub(crate) fn evaluate_route_filter_delivery(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        source_event: &str,
        payload: &Value,
    ) -> Result<RouteFilterDecision, AppScheduledEventError> {
        let store = self.app_control().scheduled_events()?;
        let now_ms = crate::session::unix_epoch_ms() as i64;
        let _ = sync_installation_standing_blocking(
            self.durable_state_store(),
            store,
            owner_id,
            installation_id,
            false,
            now_ms,
        )?;
        Ok(store.evaluate_rule_for_route(
            owner_id,
            installation_id,
            route_id,
            source_event,
            payload,
        )?)
    }

    /// Evaluates an incoming validated generator event against all enabled, subscription-active
    /// filter rules for `(owner_id, source_event)`, verifying EACH matched rule strictly against
    /// its OWN pinned generator binding (generator, connection, repository/resource scope,
    /// source event version, publisher filter, pinned payload schema, and active signed catalog),
    /// and enqueues matched occurrences into `app_inbox` using the ONE stable `event.occurrence_id`.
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
                if !r.admits()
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

fn sync_installation_standing_blocking(
    durable: &crate::durable_state::DurableKernelStateStore,
    sched_store: &chariox_app_runtime::scheduled_events::ScheduledEventStore,
    owner_id: &str,
    installation_id: &str,
    force_reenable_if_allowed: bool,
    now_ms: i64,
) -> Result<bool, AppScheduledEventError> {
    let installation = match durable.get_app_installation(owner_id, installation_id) {
        Ok(rec) => rec,
        Err(_) => {
            sched_store.remove_installation(owner_id, installation_id)?;
            return Ok(false);
        }
    };
    if installation.active.is_none() {
        sched_store.remove_installation(owner_id, installation_id)?;
        return Ok(false);
    }
    if installation.admission_paused {
        let existing = sched_store.subscription_standing(owner_id, installation_id)?;
        if existing.is_none_or(|s| s.active) {
            sched_store.set_subscription_active(owner_id, installation_id, false, now_ms)?;
        }
        return Ok(false);
    }
    let gate = durable
        .app_worker_start_gate(owner_id, installation_id)
        .map_err(|err| AppScheduledEventError::State(format!("app_worker_start_gate: {err:?}")))?;
    match gate {
        StartGate::Allowed => {
            let existing = sched_store.subscription_standing(owner_id, installation_id)?;
            match existing {
                None => {
                    sched_store.set_subscription_active(owner_id, installation_id, true, now_ms)?;
                    Ok(true)
                }
                Some(standing) if !standing.active && force_reenable_if_allowed => {
                    sched_store.set_subscription_active(owner_id, installation_id, true, now_ms)?;
                    Ok(true)
                }
                Some(standing) => Ok(standing.active),
            }
        }
        StartGate::UserStopped | StartGate::Refused | StartGate::Quarantined => {
            let existing = sched_store.subscription_standing(owner_id, installation_id)?;
            if existing.is_none_or(|s| s.active) {
                sched_store.set_subscription_active(owner_id, installation_id, false, now_ms)?;
            }
            Ok(false)
        }
        StartGate::RestartDeferred => {
            Ok(sched_store.is_subscription_active(owner_id, installation_id)?)
        }
    }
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
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use chariox_app_package::{pack, verify, Limits, VerificationPolicy};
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

    /// Builds and installs a signed App whose incoming catalog declares:
    /// - `"scheduled_tick"`: accepts the canonical schedule payload contract
    /// - `"scheduled_alt"`: second compatible incoming event (for incompatible-update tests)
    /// - `"received"`: strict generator event (`additionalProperties: false`, incompatible with schedule payload)
    fn install_scheduled_test_app(
        store: &DurableKernelStateStore,
        owner: &str,
        installation_id: &str,
    ) {
        let (base_bytes, base_pub) =
            crate::durable_state::app_state::fixture_inbox_package_version("1.0.0", 0);
        let verified = verify(
            &base_bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![base_pub.clone()],
            ),
        )
        .unwrap();
        let manifest = verified.manifest().clone();
        let mut files: BTreeMap<String, Vec<u8>> = verified
            .files()
            .map(|(p, b)| (p.to_owned(), b.to_vec()))
            .collect();
        let schedule_schema = json!({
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
        });
        let events_json = serde_json::to_vec(&json!({
            "events": [
                {
                    "name": "changed",
                    "direction": "outgoing",
                    "schemaVersion": 1,
                    "payloadSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["text"],
                        "properties": { "text": { "type": "string" } }
                    }
                },
                {
                    "name": "scheduled_tick",
                    "direction": "incoming",
                    "schemaVersion": 1,
                    "payloadSchema": schedule_schema
                },
                {
                    "name": "scheduled_alt",
                    "direction": "incoming",
                    "schemaVersion": 1,
                    "payloadSchema": schedule_schema
                },
                {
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
                }
            ]
        }))
        .unwrap();
        files.insert("schemas/events.json".into(), events_json);
        let key = SigningKey::from_bytes(&[71; 32]);
        let bytes = pack(&manifest, &files, &key, &Limits::default()).unwrap();
        let publisher = base_pub;
        let verified_new = verify(
            &bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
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
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                owner,
                AppVerifiedInstallationMutation::CreateAndStage {
                    installation_id: installation_id.into(),
                    candidate:
                        chariox_app_runtime::installation::VerifiedInstallCandidate::from_verified(
                            &verified_new,
                            &trust,
                        )
                        .unwrap(),
                    now_ms: 2,
                },
            )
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
                            decision_id: "approve-1".into(),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 3,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 4,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 5,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                owner,
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 6,
                },
            )
            .unwrap();
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_new,
                &bytes,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 1024 * 1024,
                    reserved_bytes: 1024 * 1024,
                    host_reserve_bytes: 1024 * 1024,
                },
            )
            .unwrap();
    }

    fn owner_command(owner: &str, id: &str, request: &LocalDaemonRequest) -> KernelCommand {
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
        assert!(!state
            .app_control()
            .scheduled_events()
            .unwrap()
            .is_subscription_active("alice", "installed")
            .unwrap());
        let while_stopped = state
            .poll_and_dispatch_scheduled_events(t0 + 240_000)
            .await
            .unwrap();
        assert_eq!(while_stopped.polled, 0);
        assert_eq!(while_stopped.inbox_enqueued, 0);

        // 3. Explicit publisher revocation via `AppPublisherMutation::Revoke` keeps standing
        //    disabled even if re-polled.
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Revoke {
                    publisher_id: "com.example".into(),
                    key_id: "state-key".into(),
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
        assert!(!state
            .app_control()
            .scheduled_events()
            .unwrap()
            .is_subscription_active("alice", "installed")
            .unwrap());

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
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::NotFiltered
        );

        // Event accepted for `org/repo-a` MUST match ONLY `rule-a`, NEVER `rule-b` (bound to `org/repo-b`)!
        let ev_repo_a = IncomingGeneratorEvent {
            owner_id: "alice",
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

        // Also test the reverse order: direct delivery to `filter:rule-b` FIRST, then fan-out for
        // `org/repo-b` with the same `occ-shared-2` -> fan-out reports `duplicate == true`!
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

        // And revoking subscription suppresses filtered route evaluation while ordinary
        // `filter:deploy` STILL returns `NotFiltered`!
        state
            .set_app_event_subscription_standing("alice", "installed", false, now + 100)
            .unwrap();
        assert_eq!(
            state
                .evaluate_route_filter_delivery(
                    "alice",
                    "installed",
                    &filter_route_id("rule-a"),
                    "github.pull_request",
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
                    &payload_repo_a,
                )
                .unwrap(),
            RouteFilterDecision::NotFiltered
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
}
