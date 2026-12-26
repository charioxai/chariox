//! Protocol 353 installation inbox. An owner routes one external event type to
//! an App's declared incoming event. Accepted occurrences are durable before
//! the source is acknowledged, then delivered to the App's handler at least
//! once, starting a stopped worker on demand, and waiting through updates.
use super::app_wake_pump_runtime::{
    after_delivery, page_wants_rerun, Settle, DELIVERY_TIMEOUT, PAGE, START_WAIT_MS,
};
use super::KernelRuntimeState;
use crate::durable_state::app_active_release::ActiveReleaseError;
use crate::durable_state::app_inbox::{AppInboxOperation, AppInboxOutcome};
use crate::local::{
    AppInboxRouteSummary, AppRequestErrorCode, CreateAppInboxRouteRequest, LocalDaemonRequest,
    LocalDaemonResponse,
};
use chariox_app_runtime::app_inbox::{
    Accepted, InboxCounts, InboxError, InboxItem, InboxRoute, InboxSource, IncomingCatalog,
};
use serde_json::Value;
use std::collections::BTreeMap;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

pub const MAX_PENDING_INBOX_SETTLEMENTS: usize = 256;

#[derive(Clone, Debug)]
pub enum PendingInboxSettlement {
    Delivered { generation: u64 },
    Failed { now_ms: u64, reason: String },
    Postponed { until_ms: u64 },
    Undeliverable { now_ms: u64 },
    Expired,
}

impl PendingInboxSettlement {
    pub fn into_operation(self, sequence: i64) -> AppInboxOperation {
        match self {
            Self::Delivered { generation } => AppInboxOperation::Delivered {
                sequence,
                generation,
            },
            Self::Failed { now_ms, reason } => AppInboxOperation::Failed {
                sequence,
                now_ms,
                reason,
            },
            Self::Postponed { until_ms } => AppInboxOperation::Postponed { sequence, until_ms },
            Self::Undeliverable { now_ms } => AppInboxOperation::Undeliverable { sequence, now_ms },
            Self::Expired => AppInboxOperation::ExpireClaimed { sequence },
        }
    }

    pub fn from_settle(settle: Settle, generation: u64, now_ms: u64, reason: &str) -> Self {
        match settle {
            Settle::Delivered => Self::Delivered { generation },
            Settle::Postponed(until_ms) => Self::Postponed { until_ms },
            Settle::Failed => Self::Failed {
                now_ms,
                reason: reason.to_owned(),
            },
        }
    }
}

#[derive(Default)]
pub struct PendingSettlementState {
    pub entries: BTreeMap<i64, PendingInboxSettlement>,
    pub reserved: usize,
}

/// RAII reservation of one retry slot in `PendingInboxSettlements` held across
/// claim -> handler -> settlement so a claimed occurrence can never lose its
/// settlement retry record when the queue is saturated.
pub struct SettlementSlotGuard<'a> {
    pub owner: &'a PendingInboxSettlements,
    pub consumed: bool,
}

impl Drop for SettlementSlotGuard<'_> {
    fn drop(&mut self) {
        if !self.consumed {
            let mut state = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.reserved = state.reserved.saturating_sub(1);
        }
    }
}

/// Bounded retry queue for claimed inbox occurrences whose durable settlement
/// transiently failed (e.g. writer queue saturation). Retried on the next pump
/// pass without re-invoking the App handler.
#[derive(Default)]
pub struct PendingInboxSettlements {
    pub state: Mutex<PendingSettlementState>,
    #[cfg(any(test, feature = "test-support"))]
    pub fail_next_settlements: AtomicUsize,
    #[cfg(any(test, feature = "test-support"))]
    pub still_accepted_delay_ms: AtomicU64,
}

impl PendingInboxSettlements {
    pub fn try_reserve(&self) -> Option<SettlementSlotGuard<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.entries.len().saturating_add(state.reserved) >= MAX_PENDING_INBOX_SETTLEMENTS {
            return None;
        }
        state.reserved += 1;
        Some(SettlementSlotGuard {
            owner: self,
            consumed: false,
        })
    }

    pub fn has_capacity(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.len().saturating_add(state.reserved) < MAX_PENDING_INBOX_SETTLEMENTS
    }

    pub fn record_failed_reserved(
        &self,
        mut guard: SettlementSlotGuard<'_>,
        sequence: i64,
        settlement: PendingInboxSettlement,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved = state.reserved.saturating_sub(1);
        guard.consumed = true;
        state.entries.insert(sequence, settlement);
    }

    pub fn record_failed(&self, sequence: i64, settlement: PendingInboxSettlement) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.entries.len() < MAX_PENDING_INBOX_SETTLEMENTS
            || state.entries.contains_key(&sequence)
        {
            state.entries.insert(sequence, settlement);
        }
    }

    pub fn remove(&self, sequence: i64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.remove(&sequence);
    }

    pub fn snapshot(&self) -> Vec<(i64, PendingInboxSettlement)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .iter()
            .map(|(&seq, s)| (seq, s.clone()))
            .collect()
    }

    pub fn has_pending(&self) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .is_empty()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        !self.has_pending()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_injected_settlement_failure(&self) -> bool {
        loop {
            let current = self.fail_next_settlements.load(Ordering::Acquire);
            if current == 0 {
                return false;
            }
            if self
                .fail_next_settlements
                .compare_exchange(current, current - 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
        }
    }
}

/// Where a generator-fed route's payload contract comes from.
pub enum RouteContract {
    /// The generator's current catalog entry, checked on admission.
    Catalog,
    /// The already admitted source of the owner route a copy is made from.
    Inherited(InboxSource),
}

/// Who created a route: the owner, or the App through its `eventRouting` seam.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RouteOrigin {
    Owner,
    App,
}

impl KernelRuntimeState {
    pub async fn app_inbox_request(
        &self,
        owner: String,
        installation: String,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        match request {
            LocalDaemonRequest::CreateAppInboxRoute(request) => {
                self.create_app_inbox_route(
                    &owner,
                    &installation,
                    request,
                    RouteContract::Catalog,
                    RouteOrigin::Owner,
                )
                .await?;
            }
            LocalDaemonRequest::RemoveAppInboxRoute(request) => {
                let route_id = request.route_id;
                self.inbox(AppInboxOperation::RemoveRoute {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    route_id: route_id.clone(),
                })
                .await?;
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                self.remove_app_filter_rule_for_route(&owner, &installation, &route_id)
                    .await;
            }
            LocalDaemonRequest::SetAppInboxRoutePaused(request) => {
                self.inbox(AppInboxOperation::SetRoutePaused {
                    owner: owner.clone(),
                    installation: installation.clone(),
                    route_id: request.route_id,
                    paused: request.paused,
                })
                .await?;
            }
            LocalDaemonRequest::ListAppInboxRoutes(_) => {}
            LocalDaemonRequest::TestAppInboxRoute(request) => {
                let duplicate = self
                    .accept_app_inbox_occurrence(
                        &owner,
                        &installation,
                        &request.route_id,
                        &request.occurrence_id,
                        request.payload,
                    )
                    .await?;
                return Ok(LocalDaemonResponse::AppInboxOccurrenceAccepted {
                    installation_id: installation,
                    route_id: request.route_id,
                    occurrence_id: request.occurrence_id,
                    duplicate,
                });
            }
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        }
        let AppInboxOutcome::Routes(routes) = self
            .inbox(AppInboxOperation::Routes {
                owner,
                installation: installation.clone(),
            })
            .await?
        else {
            return Err(AppRequestErrorCode::StorageUnavailable);
        };
        Ok(LocalDaemonResponse::AppInboxRoutes {
            installation_id: installation,
            routes: routes.into_iter().map(summary).collect(),
        })
    }

    /// Admits one route. A generator-fed route pins the payload schema and
    /// publisher manifest it was admitted against; a deployment copy keeps the
    /// contract of the owner's route it was made from, so the copy never
    /// re-resolves the publisher.
    pub async fn create_app_inbox_route(
        &self,
        owner: &str,
        installation: &str,
        request: CreateAppInboxRouteRequest,
        contract: RouteContract,
        origin: RouteOrigin,
    ) -> Result<(), AppRequestErrorCode> {
        self.create_app_inbox_route_with_paused(
            owner,
            installation,
            request,
            contract,
            origin,
            false,
        )
        .await
    }

    pub async fn create_app_inbox_route_with_paused(
        &self,
        owner: &str,
        installation: &str,
        request: CreateAppInboxRouteRequest,
        contract: RouteContract,
        origin: RouteOrigin,
        paused: bool,
    ) -> Result<(), AppRequestErrorCode> {
        let (_, catalog) = self.incoming_catalog(owner, installation).await?;
        if catalog.version(&request.event_name).is_none() {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        let (payload_schema_json, manifest_digest) = match (&request.connection, contract) {
            (None, _) => (None, None),
            (Some(connection), RouteContract::Catalog) => {
                self.catalog_source_contract(
                    &connection.generator_id,
                    &request.source_event_type,
                    request.source_event_version,
                )
                .await?
            }
            (Some(_), RouteContract::Inherited(source)) => {
                (source.payload_schema_json, source.manifest_digest)
            }
        };
        let route = InboxRoute {
            route_id: request.route_id,
            owner_id: owner.to_owned(),
            installation_id: installation.to_owned(),
            event_name: request.event_name,
            source_event_type: request.source_event_type,
            source_event_version: request.source_event_version,
            active: true,
            paused,
            app_managed: origin == RouteOrigin::App,
            source: request.connection.map(|connection| InboxSource {
                generator_id: connection.generator_id,
                connection_id: connection.connection_id,
                connection_scope: connection.connection_scope,
                filter_json: connection.filter.to_string(),
                payload_schema_json,
                manifest_digest,
            }),
        };
        let now_ms = crate::session::unix_epoch_ms();
        self.inbox(AppInboxOperation::CreateRoute { route, now_ms })
            .await
            .map(|_| ())
    }

    /// The payload schema and manifest digest the generator currently
    /// publishes for one event version, after checking its examples.
    pub async fn catalog_source_contract(
        &self,
        generator_id: &str,
        event_type: &str,
        event_version: u32,
    ) -> Result<(Option<String>, Option<String>), AppRequestErrorCode> {
        let detail = crate::runtime::event_catalog_control::event_generator_detail(
            &self.owned.config_projection,
            generator_id,
            None,
        )
        .await
        .map_err(|_| AppRequestErrorCode::InvalidRequest)?;
        let event = detail
            .events
            .iter()
            .find(|event| event.event_type == event_type && event.version == event_version)
            .ok_or(AppRequestErrorCode::InvalidRequest)?;
        chariox_event_protocol::validate_payload_definition(
            event.payload_schema.as_ref(),
            &event.examples,
        )
        .map_err(|_| AppRequestErrorCode::InvalidRequest)?;
        Ok((
            event.payload_schema.as_ref().map(Value::to_string),
            Some(detail.summary.manifest_digest),
        ))
    }

    /// Records one source occurrence after validating it against the active
    /// release's signed incoming schema. The source may acknowledge once this
    /// returns; delivery to the App happens later. Returns whether the same
    /// occurrence was already accepted.
    pub async fn accept_app_inbox_occurrence(
        &self,
        owner: &str,
        installation: &str,
        route_id: &str,
        occurrence_id: &str,
        payload: Value,
    ) -> Result<bool, AppRequestErrorCode> {
        let AppInboxOutcome::Route(route) = self
            .inbox(AppInboxOperation::Route {
                owner: owner.to_owned(),
                installation: installation.to_owned(),
                route_id: route_id.to_owned(),
            })
            .await?
        else {
            return Err(AppRequestErrorCode::StorageUnavailable);
        };
        let route = route.ok_or(AppRequestErrorCode::NotFound)?;
        let (generation, catalog) = self.incoming_catalog(owner, installation).await?;
        catalog
            .validate(&route.event_name, &payload)
            .map_err(|_| AppRequestErrorCode::InvalidRequest)?;
        let accepted = match self
            .inbox(AppInboxOperation::Accept {
                owner: owner.to_owned(),
                installation: installation.to_owned(),
                route_id: route_id.to_owned(),
                occurrence_id: occurrence_id.to_owned(),
                payload,
                generation,
                now_ms: crate::session::unix_epoch_ms(),
            })
            .await
        {
            Ok(accepted) => accepted,
            Err(AppRequestErrorCode::LimitExceeded) => {
                // Wake the drain loop immediately so a full inbox starts clearing under backpressure.
                self.request_app_wake_pump();
                return Err(AppRequestErrorCode::LimitExceeded);
            }
            Err(error) => return Err(error),
        };
        self.request_app_wake_pump();
        self.schedule_app_event_pump();
        Ok(matches!(
            accepted,
            AppInboxOutcome::Accepted(Accepted::Duplicate(_))
        ))
    }

    /// One bounded delivery pass, run with the wake pass; true when it filled
    /// its page and delivered something, or still has failed settlements to retry.
    pub async fn app_inbox_pass(
        &self,
        now_ms: u64,
    ) -> (bool, super::app_wake_pump_runtime::Installations) {
        let pass_started = std::time::Instant::now();
        let current_now_ms = || {
            now_ms
                .saturating_add(pass_started.elapsed().as_millis() as u64)
                .max(crate::session::unix_epoch_ms())
        };
        // Retry any previously failed durable settlements first without re-invoking handlers.
        let has_pending_settlements = self.flush_pending_app_inbox_settlements().await;
        // Stop claiming new occurrences while the failed-settlement retry queue is saturated
        // so a claimed row can never lose its settlement retry record.
        if !self.owned.pending_app_inbox_settlements.has_capacity() {
            return (true, Default::default());
        }
        let store = self.owned.durable_state_store.clone();
        let due_now_ms = current_now_ms();
        let due = tokio::task::spawn_blocking(move || {
            store.app_inbox(AppInboxOperation::Due {
                now_ms: due_now_ms,
                limit: PAGE,
            })
        })
        .await;
        let Ok(Ok(AppInboxOutcome::Due(due))) = due else {
            return (has_pending_settlements, Default::default());
        };
        if due.is_empty() {
            return (has_pending_settlements, Default::default());
        }
        let page = due.len();
        let mut delivered_count = 0;
        let plan_now_ms = current_now_ms();
        let Ok((deliver, planned, at_live_limit)) = self
            .plan_app_delivery(due, plan_now_ms, |item: &InboxItem| {
                (item.owner_id.clone(), item.installation_id.clone())
            })
            .await
        else {
            return (has_pending_settlements, Default::default());
        };
        let planned_records: Vec<_> = planned
            .into_iter()
            .map(|(item, settle)| {
                record(
                    item.sequence,
                    settle,
                    0,
                    plan_now_ms,
                    "the App could not start",
                )
            })
            .collect();
        if !planned_records.is_empty() {
            let store = self.owned.durable_state_store.clone();
            let _ = tokio::task::spawn_blocking(move || {
                for op in planned_records {
                    let _ = store.app_inbox(op);
                }
            })
            .await;
        }
        let control = self.app_control().clone();
        for item in deliver {
            // The worker left since planning: wait for the next one.
            let Some(lease) = control.active_app_lease(&item.owner_id, &item.installation_id)
            else {
                let op = AppInboxOperation::Postponed {
                    sequence: item.sequence,
                    until_ms: current_now_ms().saturating_add(START_WAIT_MS),
                };
                let store = self.owned.durable_state_store.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = store.app_inbox(op);
                })
                .await;
                continue;
            };
            // Validate generation/schema BEFORE claiming so a slow release load
            // cannot hold an in-flight claim across the occurrence's deadline.
            if lease.catalog().generation() != item.accepted_generation
                && !self.still_accepted(&item).await
            {
                self.settle_app_inbox_item(
                    item.sequence,
                    PendingInboxSettlement::Undeliverable {
                        now_ms: current_now_ms(),
                    },
                )
                .await;
                continue;
            }
            // Reserve retry capacity BEFORE claiming so settlement failure can never drop
            // this occurrence's retry record.
            let Some(settlement_slot) = self.owned.pending_app_inbox_settlements.try_reserve()
            else {
                break;
            };
            // Claim and check expiry with a fresh clock inside the durable writer
            // immediately before invoking the handler.
            let claim_store = self.owned.durable_state_store.clone();
            let claim_sequence = item.sequence;
            let claimed = tokio::task::spawn_blocking(move || {
                claim_store.app_inbox(AppInboxOperation::ClaimDelivery {
                    sequence: claim_sequence,
                    base_now_ms: now_ms,
                    base_instant: pass_started,
                })
            })
            .await;
            let Ok(Ok(AppInboxOutcome::Claimed(Some(expires_at_ms)))) = claimed else {
                continue;
            };
            // Enforce the occurrence deadline at dispatch AND through the worker peer's queue;
            // once dispatched to the worker, the full DELIVERY_TIMEOUT applies to execution.
            let dispatch_now_ms = current_now_ms();
            let Some(remaining_ms) = expires_at_ms
                .checked_sub(dispatch_now_ms)
                .filter(|&ms| ms > 0)
            else {
                self.settle_app_inbox_item_reserved(
                    item.sequence,
                    PendingInboxSettlement::Expired,
                    settlement_slot,
                )
                .await;
                continue;
            };
            let dispatch_deadline =
                tokio::time::Instant::now() + std::time::Duration::from_millis(remaining_ms);
            let delivered = lease
                .deliver_event(&item, DELIVERY_TIMEOUT, Some(dispatch_deadline))
                .await;
            if matches!(
                delivered,
                Err(crate::runtime::app_worker::DeliveryError::DispatchExpired)
            ) {
                self.settle_app_inbox_item_reserved(
                    item.sequence,
                    PendingInboxSettlement::Expired,
                    settlement_slot,
                )
                .await;
                continue;
            }
            delivered_count += usize::from(delivered.is_ok());
            let update_pending = delivered.is_err()
                && self
                    .app_update_pending(&item.owner_id, &item.installation_id)
                    .await;
            let reason = delivered
                .as_ref()
                .err()
                .map(ToString::to_string)
                .unwrap_or_default();
            let settle_now_ms = current_now_ms();
            let settle = after_delivery(delivered.is_ok(), update_pending, settle_now_ms);
            let settlement = PendingInboxSettlement::from_settle(
                settle,
                lease.catalog().generation(),
                settle_now_ms,
                &reason,
            );
            self.settle_app_inbox_item_reserved(item.sequence, settlement, settlement_slot)
                .await;
        }
        (
            page_wants_rerun(page, delivered_count)
                || self.owned.pending_app_inbox_settlements.has_pending(),
            at_live_limit,
        )
    }

    pub async fn settle_app_inbox_item_reserved(
        &self,
        sequence: i64,
        settlement: PendingInboxSettlement,
        slot: SettlementSlotGuard<'_>,
    ) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self
            .owned
            .pending_app_inbox_settlements
            .take_injected_settlement_failure()
        {
            self.owned
                .pending_app_inbox_settlements
                .record_failed_reserved(slot, sequence, settlement);
            return false;
        }
        let store = self.owned.durable_state_store.clone();
        let op = settlement.clone().into_operation(sequence);
        let result = tokio::task::spawn_blocking(move || store.app_inbox(op)).await;
        match result {
            Ok(Ok(_)) | Ok(Err(InboxError::NotFound)) => {
                self.owned.pending_app_inbox_settlements.remove(sequence);
                drop(slot);
                true
            }
            _ => {
                self.owned
                    .pending_app_inbox_settlements
                    .record_failed_reserved(slot, sequence, settlement);
                false
            }
        }
    }

    pub async fn settle_app_inbox_item(
        &self,
        sequence: i64,
        settlement: PendingInboxSettlement,
    ) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self
            .owned
            .pending_app_inbox_settlements
            .take_injected_settlement_failure()
        {
            self.owned
                .pending_app_inbox_settlements
                .record_failed(sequence, settlement);
            return false;
        }
        let store = self.owned.durable_state_store.clone();
        let op = settlement.clone().into_operation(sequence);
        let result = tokio::task::spawn_blocking(move || store.app_inbox(op)).await;
        match result {
            Ok(Ok(_)) | Ok(Err(InboxError::NotFound)) => {
                self.owned.pending_app_inbox_settlements.remove(sequence);
                true
            }
            _ => {
                self.owned
                    .pending_app_inbox_settlements
                    .record_failed(sequence, settlement);
                false
            }
        }
    }

    pub async fn flush_pending_app_inbox_settlements(&self) -> bool {
        let pending = self.owned.pending_app_inbox_settlements.snapshot();
        for (sequence, settlement) in pending {
            let _ = self.settle_app_inbox_item(sequence, settlement).await;
        }
        self.owned.pending_app_inbox_settlements.has_pending()
    }

    pub async fn still_accepted(&self, item: &InboxItem) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        {
            let delay_ms = self
                .owned
                .pending_app_inbox_settlements
                .still_accepted_delay_ms
                .load(Ordering::Acquire);
            if delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
        }
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (item.owner_id.clone(), item.installation_id.clone());
        let Ok(Ok((_, catalog))) = tokio::task::spawn_blocking(move || {
            store.active_app_incoming_catalog(&owner, &installation)
        })
        .await
        else {
            // The release could not be read just now; delivery itself decides.
            return true;
        };
        catalog.validate(&item.event_name, &item.payload).is_ok()
    }

    pub async fn inbox(
        &self,
        operation: AppInboxOperation,
    ) -> Result<AppInboxOutcome, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.app_inbox(operation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(inbox_error)
    }

    pub async fn incoming_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(u64, std::sync::Arc<IncomingCatalog>), AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let permit = self.app_control().try_admit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.active_app_incoming_catalog(&owner, &installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|error| match error {
            ActiveReleaseError::NotActive => AppRequestErrorCode::NotFound,
            ActiveReleaseError::Untrusted
            | ActiveReleaseError::Invalid
            | ActiveReleaseError::IncompatibleContract => AppRequestErrorCode::Conflict,
            ActiveReleaseError::Unavailable | ActiveReleaseError::Storage => {
                AppRequestErrorCode::StorageUnavailable
            }
        })
    }
}

pub fn record(
    sequence: i64,
    settle: Settle,
    generation: u64,
    now_ms: u64,
    reason: &str,
) -> AppInboxOperation {
    match settle {
        Settle::Delivered => AppInboxOperation::Delivered {
            sequence,
            generation,
        },
        Settle::Postponed(until_ms) => AppInboxOperation::Postponed { sequence, until_ms },
        Settle::Failed => AppInboxOperation::Failed {
            sequence,
            now_ms,
            reason: reason.to_owned(),
        },
    }
}

pub fn summary((route, counts): (InboxRoute, InboxCounts)) -> AppInboxRouteSummary {
    AppInboxRouteSummary {
        route_id: route.route_id,
        event_name: route.event_name,
        source_event_type: route.source_event_type,
        source_event_version: route.source_event_version,
        active: route.active,
        paused: route.paused,
        connection: route.source.map(|source| crate::local::AppInboxConnection {
            generator_id: source.generator_id,
            connection_id: source.connection_id,
            connection_scope: source.connection_scope,
            filter: serde_json::from_str(&source.filter_json).unwrap_or_default(),
        }),
        pending: counts.pending,
        delivered: counts.delivered,
        failed: counts.failed,
        expired: counts.expired,
        overflow_rejected: counts.overflow_rejected,
        last_overflow_at_ms: counts.last_overflow_at_ms,
    }
}

pub fn inbox_error(error: InboxError) -> AppRequestErrorCode {
    match error {
        InboxError::NotFound => AppRequestErrorCode::NotFound,
        InboxError::Conflict => AppRequestErrorCode::Conflict,
        InboxError::Limit | InboxError::Full => AppRequestErrorCode::LimitExceeded,
        InboxError::Invalid | InboxError::Schema | InboxError::PayloadTooLarge => {
            AppRequestErrorCode::InvalidRequest
        }
        InboxError::Database(_) | InboxError::Corrupt => AppRequestErrorCode::StorageUnavailable,
    }
}
