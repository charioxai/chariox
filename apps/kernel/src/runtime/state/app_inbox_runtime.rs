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

#[cfg(test)]
mod tests;

/// Where a generator-fed route's payload contract comes from.
pub(super) enum RouteContract {
    /// The generator's current catalog entry, checked on admission.
    Catalog,
    /// The already admitted source of the owner route a copy is made from.
    Inherited(InboxSource),
}

/// Who created a route: the owner, or the App through its `eventRouting` seam.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteOrigin {
    Owner,
    App,
}

impl KernelRuntimeState {
    pub(super) async fn app_inbox_request(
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
    pub(super) async fn create_app_inbox_route(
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

    pub(super) async fn create_app_inbox_route_with_paused(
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
    async fn catalog_source_contract(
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
    pub(crate) async fn accept_app_inbox_occurrence(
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
        let accepted = self
            .inbox(AppInboxOperation::Accept {
                owner: owner.to_owned(),
                installation: installation.to_owned(),
                route_id: route_id.to_owned(),
                occurrence_id: occurrence_id.to_owned(),
                payload,
                generation,
                now_ms: crate::session::unix_epoch_ms(),
            })
            .await?;
        self.request_app_wake_pump();
        self.schedule_app_event_pump();
        Ok(matches!(
            accepted,
            AppInboxOutcome::Accepted(Accepted::Duplicate(_))
        ))
    }

    /// One bounded delivery pass, run with the wake pass; true when it filled
    /// its page and delivered something.
    pub(super) async fn app_inbox_pass(
        &self,
        now_ms: u64,
    ) -> (bool, super::app_wake_pump_runtime::Installations) {
        let store = self.owned.durable_state_store.clone();
        let due = tokio::task::spawn_blocking(move || {
            store.app_inbox(AppInboxOperation::Due {
                now_ms,
                limit: PAGE,
            })
        })
        .await;
        let Ok(Ok(AppInboxOutcome::Due(due))) = due else {
            return Default::default();
        };
        if due.is_empty() {
            return Default::default();
        }
        let page = due.len();
        let mut delivered_count = 0;
        let Ok((deliver, planned, at_live_limit)) = self
            .plan_app_delivery(due, now_ms, |item: &InboxItem| {
                (item.owner_id.clone(), item.installation_id.clone())
            })
            .await
        else {
            return Default::default();
        };
        let mut records: Vec<_> = planned
            .into_iter()
            .map(|(item, settle)| {
                record(item.sequence, settle, 0, now_ms, "the App could not start")
            })
            .collect();
        let control = self.app_control().clone();
        for item in deliver {
            // The worker left since planning: wait for the next one.
            let Some(lease) = control.active_app_lease(&item.owner_id, &item.installation_id)
            else {
                records.push(AppInboxOperation::Postponed {
                    sequence: item.sequence,
                    until_ms: now_ms.saturating_add(START_WAIT_MS),
                });
                continue;
            };
            // Accepted under another generation: deliver only what the live
            // one still declares with a matching schema.
            if lease.catalog().generation() != item.accepted_generation
                && !self.still_accepted(&item).await
            {
                records.push(AppInboxOperation::Undeliverable {
                    sequence: item.sequence,
                    now_ms,
                });
                continue;
            }
            let delivered = lease.deliver_event(&item, DELIVERY_TIMEOUT).await;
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
            let settle = after_delivery(delivered.is_ok(), update_pending, now_ms);
            records.push(record(
                item.sequence,
                settle,
                lease.catalog().generation(),
                now_ms,
                &reason,
            ));
        }
        let store = self.owned.durable_state_store.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for record in records {
                let _ = store.app_inbox(record);
            }
        })
        .await;
        (page_wants_rerun(page, delivered_count), at_live_limit)
    }

    async fn still_accepted(&self, item: &InboxItem) -> bool {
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

    pub(super) async fn inbox(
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

    async fn incoming_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<(u64, IncomingCatalog), AppRequestErrorCode> {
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
            ActiveReleaseError::Untrusted | ActiveReleaseError::Invalid => {
                AppRequestErrorCode::Conflict
            }
            ActiveReleaseError::Unavailable | ActiveReleaseError::Storage => {
                AppRequestErrorCode::StorageUnavailable
            }
        })
    }
}

fn record(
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

fn summary((route, counts): (InboxRoute, InboxCounts)) -> AppInboxRouteSummary {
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
    }
}

fn inbox_error(error: InboxError) -> AppRequestErrorCode {
    match error {
        InboxError::NotFound => AppRequestErrorCode::NotFound,
        InboxError::Conflict => AppRequestErrorCode::Conflict,
        InboxError::Limit => AppRequestErrorCode::LimitExceeded,
        InboxError::Invalid | InboxError::Schema => AppRequestErrorCode::InvalidRequest,
        InboxError::Database(_) | InboxError::Corrupt => AppRequestErrorCode::StorageUnavailable,
    }
}
