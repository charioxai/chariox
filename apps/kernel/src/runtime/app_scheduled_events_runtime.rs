//! Kernel integration bridge for durable scheduled & filtered App events.
//!
//! Connects `chariox_app_runtime::scheduled_events::ScheduledEventStore` to the kernel's
//! authoritative signed-release catalog, granted event-generator connections
//! (`docs/APPS_V2_CONTRACTS.md:326`), `app_wakes`, and `app_inbox` delivery paths:
//! - Schedules validate against the installation's active signed incoming event catalog,
//!   persist due occurrences into the durable outbox before advancing `next_fire_at_ms`,
//!   enqueue durable kernel wakes (`app_wakes`) and optional inbox entries (`app_inbox`),
//!   and acknowledge the outbox strictly AFTER durable kernel enqueue succeeds.
//! - Event filter rules enforce signed `capabilities.eventRouting` + granted generator
//!   connection/resource/event checks, and evaluate incoming generator events against
//!   authoritative subscription standing before routing into `app_inbox`.

use chariox_app_package::EventRouting;
use chariox_app_runtime::app_inbox::{InboxError, InboxRoute};
use chariox_app_runtime::managed_state::{Wake, WakeChange};
use chariox_app_runtime::scheduled_events::{
    EventFilterRuleRecord, EventScheduleRecord, ScheduledEventError, SubscriptionStanding,
    UpsertFilterRuleRequest, UpsertScheduleRequest,
};
use serde_json::Value;

use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
use crate::durable_state::app_state::AppStateOperation;
use crate::local::AppRequestErrorCode;
use crate::runtime::app_operation_budget::AppOperationBudget;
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

/// Summary of one kernel scheduled-event polling & durable enqueue pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduledDispatchReport {
    pub polled: usize,
    pub wakes_enqueued: usize,
    pub inbox_enqueued: usize,
    pub acked: usize,
    pub deferred: usize,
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

    /// Registers a durable cadence schedule after verifying the installation's active signed
    /// release declares `req.event_name`, and ensures its kernel `app_inbox` route exists.
    pub async fn register_app_schedule(
        &self,
        req: UpsertScheduleRequest,
        now_ms: i64,
    ) -> Result<EventScheduleRecord, AppScheduledEventError> {
        let durable = self.durable_state_store().clone();
        let owner = req.owner_id.clone();
        let installation = req.installation_id.clone();
        let event_name = req.event_name.clone();
        let (_, catalog) = tokio::task::spawn_blocking(move || {
            durable.active_app_incoming_catalog(&owner, &installation)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
        .map_err(map_active_release_error)?;

        if catalog.version(&event_name).is_none() {
            return Err(AppScheduledEventError::UndeclaredEvent(event_name));
        }

        let route_id = schedule_route_id(&req.schedule_id);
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
            match durable.app_inbox(AppInboxOperation::CreateRoute {
                route,
                now_ms: route_now_ms,
            }) {
                Ok(_) | Err(InboxError::Conflict) => Ok(()),
                Err(err) => Err(err),
            }
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))?
        .map_err(|err| AppScheduledEventError::State(format!("app_inbox create route: {err:?}")))?;

        let sched_store = self.app_control().scheduled_events()?.clone();
        tokio::task::spawn_blocking(move || sched_store.upsert_schedule(req, now_ms))
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))?
            .map_err(AppScheduledEventError::from)
    }

    /// Registers a deterministic event filter rule after enforcing the full signed manifest
    /// and generator connection/resource/event checks from `docs/APPS_V2_CONTRACTS.md:326`
    /// via `app_routing_ensure_route`.
    pub async fn register_app_filter_rule(
        &self,
        declared: EventRouting,
        repository: &str,
        source_event_version: u32,
        req: UpsertFilterRuleRequest,
        now_ms: i64,
    ) -> Result<EventFilterRuleRecord, AppScheduledEventError> {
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
                route_id: filter_route_id(&req.rule_id),
                event: req.target_event.clone(),
                repository: repository.to_string(),
                source_event_type: req.source_event.clone(),
                source_event_version,
            },
        )
        .await?;

        let sched_store = self.app_control().scheduled_events()?.clone();
        tokio::task::spawn_blocking(move || sched_store.upsert_filter_rule(req, now_ms))
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))?
            .map_err(AppScheduledEventError::from)
    }

    /// Polls due schedules (persisting occurrences into `app_event_schedule_outbox` before
    /// advancing `next_fire_at_ms`), durably enqueues each unacked occurrence into the
    /// kernel's `app_wakes` (and `app_inbox` when its route schema accepts the payload), and
    /// acknowledges the outbox strictly AFTER durable kernel enqueue succeeds.
    pub async fn poll_and_dispatch_scheduled_events(
        &self,
        now_ms: i64,
    ) -> Result<ScheduledDispatchReport, AppScheduledEventError> {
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
            // 1. Verify active signed release & enqueue a durable kernel wake in `app_wakes`.
            let durable = self.durable_state_store().clone();
            let owner = occ.owner_id.clone();
            let installation = occ.installation_id.clone();
            let wake_id = occ.occurrence_id.clone();
            let due_at_ms = occ.slot_ms.max(0) as u64;
            let revision = format!(
                "sched:{}:missed:{}",
                occ.schedule_id, occ.missed_fires_in_gap
            );
            let wake_res = tokio::task::spawn_blocking(move || {
                let catalog = durable
                    .active_app_event_catalog(&owner, &installation)
                    .map_err(map_active_release_error)?;
                durable
                    .execute_app_state(
                        &owner,
                        catalog,
                        AppStateOperation::Schedule {
                            wakes: vec![WakeChange::Set(Wake {
                                id: wake_id,
                                due_at_ms,
                                revision,
                            })],
                            wakes_count_as_use: false,
                        },
                        AppOperationBudget::from_supervisor(|| false),
                    )
                    .map_err(|err| AppScheduledEventError::State(format!("app_wakes: {err:?}")))?;
                Ok::<(), AppScheduledEventError>(())
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))?;

            if wake_res.is_err() {
                report.deferred += 1;
                continue;
            }
            report.wakes_enqueued += 1;

            // 2. Also accept into the schedule's `app_inbox` route if present and schema-compatible.
            let route_id = schedule_route_id(&occ.schedule_id);
            if self
                .accept_app_inbox_occurrence(
                    &occ.owner_id,
                    &occ.installation_id,
                    &route_id,
                    &occ.occurrence_id,
                    occ.payload.clone(),
                )
                .await
                .is_ok()
            {
                report.inbox_enqueued += 1;
            }

            // 3. Acknowledge the durable outbox row strictly AFTER durable kernel enqueue.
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

        if report.wakes_enqueued > 0 || report.inbox_enqueued > 0 {
            self.request_app_wake_pump();
        }
        Ok(report)
    }

    /// Evaluates whether an AEDS delivery bound to `route_id` should be admitted by a
    /// registered deterministic event filter rule. Non-filtered routes always return `Ok(true)`,
    /// keeping standalone Event Generators and regular inbox routes unaffected.
    pub(crate) fn filter_matches_route_delivery(
        &self,
        owner_id: &str,
        installation_id: &str,
        route_id: &str,
        source_event: &str,
        payload: &Value,
    ) -> Result<bool, AppScheduledEventError> {
        let Some(rule_id) = route_id.strip_prefix(FILTER_ROUTE_PREFIX) else {
            return Ok(true);
        };
        let store = self.app_control().scheduled_events()?;
        let matches = store.evaluate_incoming_event(owner_id, source_event, payload)?;
        Ok(matches
            .iter()
            .any(|m| m.installation_id == installation_id && m.rule_id == rule_id))
    }

    /// Evaluates an incoming generator event against all enabled, subscription-active filter
    /// rules for `(owner_id, source_event)`, verifies each matched installation still holds
    /// the granted connection and signed incoming event declaration, and enqueues matched
    /// occurrences into `app_inbox`.
    pub async fn route_filtered_generator_event(
        &self,
        owner_id: &str,
        generator_id: &str,
        connection_id: &str,
        source_event: &str,
        occurrence_id: &str,
        payload: &Value,
    ) -> Result<Vec<FilteredDispatchReceipt>, AppScheduledEventError> {
        let sched_store = self.app_control().scheduled_events()?.clone();
        let owner_owned = owner_id.to_string();
        let source_owned = source_event.to_string();
        let payload_clone = payload.clone();
        let matches = tokio::task::spawn_blocking(move || {
            sched_store.evaluate_incoming_event(&owner_owned, &source_owned, &payload_clone)
        })
        .await
        .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

        let mut receipts = Vec::new();
        for matched in matches {
            let durable = self.durable_state_store().clone();
            let owner = matched.owner_id.clone();
            let installation = matched.installation_id.clone();
            let gen_id = generator_id.to_string();
            let conn_id = connection_id.to_string();
            let target_event = matched.target_event.clone();
            let route_id = filter_route_id(&matched.rule_id);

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
                        route_id,
                    })
                    .map_err(|err| AppScheduledEventError::State(format!("{err:?}")))?;
                Ok::<bool, AppScheduledEventError>(matches!(
                    route,
                    AppInboxOutcome::Route(Some(r)) if r.admits() && r.event_name == target_event
                ))
            })
            .await
            .map_err(|err| AppScheduledEventError::State(err.to_string()))??;

            if !authorized {
                continue;
            }

            let route_id = filter_route_id(&matched.rule_id);
            let scoped_occ_id = format!("flt:{}:{occurrence_id}", matched.rule_id);
            let duplicate = self
                .accept_app_inbox_occurrence(
                    &matched.owner_id,
                    &matched.installation_id,
                    &route_id,
                    &scoped_occ_id,
                    payload.clone(),
                )
                .await
                .map_err(AppScheduledEventError::Inbox)?;

            receipts.push(FilteredDispatchReceipt {
                owner_id: matched.owner_id,
                installation_id: matched.installation_id,
                rule_id: matched.rule_id,
                route_id,
                target_event: matched.target_event,
                occurrence_id: scoped_occ_id,
                duplicate,
            });
        }
        Ok(receipts)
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
    use std::sync::Arc;

    use chariox_app_runtime::app_inbox::InboxSource;
    use chariox_app_runtime::scheduled_events::{EventFilterExpr, ScheduleLimits, ScheduleSpec};
    use serde_json::json;

    use crate::durable_state::app_connections::ConnectionGrantCommand;
    use crate::durable_state::app_state::fixture_staged_inbox_installation;
    use crate::durable_state::app_wakes::{AppWakeOperation, AppWakeOutcome};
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scheduled_event_registers_against_signed_manifest_enqueues_durable_wake_and_acks_outbox(
    ) {
        let config = DaemonConfig::for_tests();
        let _scratch = Scratch(config.durable_state_path().parent().unwrap().to_owned());
        let app = DaemonApp::bootstrap(config).unwrap();
        let store = app.durable_state_store();
        fixture_staged_inbox_installation(&store, "alice");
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

        // 1. Registering a schedule for an event NOT declared in the signed manifest fails closed.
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

        // 2. Register a valid schedule for the signed incoming event `"received"`.
        let rec = state
            .register_app_schedule(
                UpsertScheduleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    schedule_id: "daily-sync".to_string(),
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
            .unwrap();
        assert_eq!(rec.next_fire_at_ms, t0 + 60_000);

        // 3. Absent subscription standing produces ZERO wakes.
        let idle = state
            .poll_and_dispatch_scheduled_events(t0 + 180_000)
            .await
            .unwrap();
        assert_eq!(idle.polled, 0);
        assert_eq!(idle.wakes_enqueued, 0);

        // 4. Activate authoritative subscription standing -> re-arms without burst, then fires cleanly!
        state
            .set_app_event_subscription_standing("alice", "installed", true, t0 + 180_500)
            .unwrap();
        let no_burst = state
            .poll_and_dispatch_scheduled_events(t0 + 180_500)
            .await
            .unwrap();
        assert_eq!(no_burst.polled, 0);

        let fire_at = t0 + 240_000;
        let dispatched = state
            .poll_and_dispatch_scheduled_events(fire_at)
            .await
            .unwrap();
        assert_eq!(dispatched.polled, 1);
        assert_eq!(dispatched.wakes_enqueued, 1);
        assert_eq!(dispatched.acked, 1);
        assert_eq!(dispatched.deferred, 0);

        // Durable kernel `app_wakes` table now holds the exact scheduled occurrence wake!
        let AppWakeOutcome::Due(wakes) = store
            .app_wakes(AppWakeOperation::Due {
                now_ms: fire_at as u64,
                limit: 10,
            })
            .unwrap()
        else {
            panic!("expected due wakes");
        };
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].owner_id, "alice");
        assert_eq!(wakes[0].installation_id, "installed");
        assert_eq!(wakes[0].wake.id, format!("sched:daily-sync:{fire_at}"));

        // Outbox is cleanly acknowledged after durable wake enqueue.
        assert!(state
            .app_control()
            .scheduled_events()
            .unwrap()
            .list_pending_occurrences()
            .unwrap()
            .is_empty());

        // 5. Revoking subscription suppresses subsequent ticks.
        state
            .set_app_event_subscription_standing("alice", "installed", false, fire_at + 100)
            .unwrap();
        let revoked = state
            .poll_and_dispatch_scheduled_events(fire_at + 300_000)
            .await
            .unwrap();
        assert_eq!(revoked.polled, 0);
        assert_eq!(revoked.wakes_enqueued, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn filtered_generator_event_respects_connection_grant_subscription_and_routes_to_app_inbox(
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

        // 0. `register_app_filter_rule` enforces signed manifest & granted connection checks.
        let declared = EventRouting {
            generator: "github".to_string(),
            incoming: vec!["received".to_string()],
            max_routes: 4,
        };
        let err_undeclared = state
            .register_app_filter_rule(
                declared.clone(),
                "charioxai/chariox",
                1,
                UpsertFilterRuleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "bad-target".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "undeclared".to_string(),
                    filter: EventFilterExpr::Exists {
                        field: "text".to_string(),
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
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "no-grant".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "received".to_string(),
                    filter: EventFilterExpr::Exists {
                        field: "text".to_string(),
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

        // Grant generator connection + create the installation's filtered inbox route.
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
        store
            .app_inbox(AppInboxOperation::CreateRoute {
                route: InboxRoute {
                    route_id: filter_route_id("important-pr"),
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
                        connection_scope: "charioxai/chariox".to_string(),
                        filter_json: "null".to_string(),
                        payload_schema_json: None,
                        manifest_digest: None,
                    }),
                },
                now_ms: now as u64,
            })
            .unwrap();

        sched_store
            .upsert_filter_rule(
                UpsertFilterRuleRequest {
                    owner_id: "alice".to_string(),
                    installation_id: "installed".to_string(),
                    rule_id: "important-pr".to_string(),
                    source_event: "github.pull_request".to_string(),
                    target_event: "received".to_string(),
                    filter: EventFilterExpr::All {
                        clauses: vec![
                            EventFilterExpr::Prefix {
                                field: "text".to_string(),
                                prefix: "PR:".to_string(),
                            },
                            EventFilterExpr::Eq {
                                field: "metadata.priority".to_string(),
                                value: json!("high"),
                            },
                            EventFilterExpr::Eq {
                                field: "repository".to_string(),
                                value: json!("charioxai/chariox"),
                            },
                        ],
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                now,
            )
            .unwrap();

        let matching_payload = json!({
            "text": "PR: fix race",
            "repository": "charioxai/chariox",
            "pull_request": 42,
            "metadata": { "priority": "high" }
        });
        let non_matching_payload = json!({
            "text": "PR: typo",
            "repository": "charioxai/chariox",
            "pull_request": 43,
            "metadata": { "priority": "low" }
        });

        // 1. Without active subscription standing, matching events are NOT routed.
        assert!(state
            .route_filtered_generator_event(
                "alice",
                "github",
                "conn-gh-1",
                "github.pull_request",
                "occ-unsub",
                &matching_payload,
            )
            .await
            .unwrap()
            .is_empty());
        assert!(!state
            .filter_matches_route_delivery(
                "alice",
                "installed",
                &filter_route_id("important-pr"),
                "github.pull_request",
                &matching_payload,
            )
            .unwrap());

        // 2. Activate authoritative subscription standing.
        state
            .set_app_event_subscription_standing("alice", "installed", true, now)
            .unwrap();

        // Non-matching payload is filtered out.
        assert!(state
            .route_filtered_generator_event(
                "alice",
                "github",
                "conn-gh-1",
                "github.pull_request",
                "occ-low",
                &non_matching_payload,
            )
            .await
            .unwrap()
            .is_empty());

        // Ungranted connection ID is refused even when payload & subscription match.
        assert!(state
            .route_filtered_generator_event(
                "alice",
                "github",
                "conn-ungranted",
                "github.pull_request",
                "occ-bad-conn",
                &matching_payload,
            )
            .await
            .unwrap()
            .is_empty());

        // Matching payload on granted connection routes durably into kernel `app_inbox`!
        let receipts = state
            .route_filtered_generator_event(
                "alice",
                "github",
                "conn-gh-1",
                "github.pull_request",
                "occ-1",
                &matching_payload,
            )
            .await
            .unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].target_event, "received");
        assert!(!receipts[0].duplicate);

        // Verify the occurrence is durably stored in kernel `app_inbox` ready for delivery.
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
        assert_eq!(inbox_due[0].route_id, filter_route_id("important-pr"));
        assert_eq!(inbox_due[0].event_name, "received");
        assert_eq!(inbox_due[0].occurrence_id, "flt:important-pr:occ-1");
        assert_eq!(inbox_due[0].payload, matching_payload);

        // Route delivery filter helper matches for filtered route and passes through regular routes.
        assert!(state
            .filter_matches_route_delivery(
                "alice",
                "installed",
                &filter_route_id("important-pr"),
                "github.pull_request",
                &matching_payload,
            )
            .unwrap());
        assert!(!state
            .filter_matches_route_delivery(
                "alice",
                "installed",
                &filter_route_id("important-pr"),
                "github.pull_request",
                &non_matching_payload,
            )
            .unwrap());
        assert!(state
            .filter_matches_route_delivery(
                "alice",
                "installed",
                "regular-owner-route",
                "github.pull_request",
                &non_matching_payload,
            )
            .unwrap());

        // 3. Revoking subscription immediately suppresses subsequent filtered events.
        state
            .set_app_event_subscription_standing("alice", "installed", false, now + 100)
            .unwrap();
        assert!(state
            .route_filtered_generator_event(
                "alice",
                "github",
                "conn-gh-1",
                "github.pull_request",
                "occ-after-revoke",
                &matching_payload,
            )
            .await
            .unwrap()
            .is_empty());
    }
}
