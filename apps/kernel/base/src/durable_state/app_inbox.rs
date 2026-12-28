// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Installation inbox routes and occurrences on the sole durable writer.
use super::{DurableKernelStateStore, DurableWriterRequest};
use chariox_app_runtime::{
    app_inbox::{self, Accepted, InboxCounts, InboxError, InboxItem, InboxRoute, InboxState},
    installation::InstallationRegistry,
};
use rusqlite::{Connection, Transaction};
use serde_json::Value;
use std::sync::{mpsc, Arc};

/// Clock sampled during one App inbox delivery pass.
///
/// Production passes use [`AppInboxClock::live`], which advances monotonically from the pass start
/// without falling behind wall time. Tests can supply a caller-controlled clock via
/// [`AppInboxClock::from_fn`] so deadline transitions are deterministic regardless of host load.
#[derive(Clone)]
pub struct AppInboxClock {
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl AppInboxClock {
    pub fn live(base_now_ms: u64) -> Self {
        let started = std::time::Instant::now();
        Self {
            now: Arc::new(move || {
                base_now_ms
                    .saturating_add(started.elapsed().as_millis() as u64)
                    .max(crate::session::unix_epoch_ms())
            }),
        }
    }

    pub fn from_fn(now: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self { now: Arc::new(now) }
    }

    pub fn now_ms(&self) -> u64 {
        (self.now)()
    }
}

impl std::fmt::Debug for AppInboxClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppInboxClock")
            .field("now_ms", &self.now_ms())
            .finish()
    }
}

pub enum AppInboxOperation {
    CreateRoute {
        route: InboxRoute,
        now_ms: u64,
    },
    RemoveRoute {
        owner: String,
        installation: String,
        route_id: String,
    },
    /// P1.20: a deployment copy's route takes over the owner's (see
    /// `balance_owner_inbox_routes`).
    SetRouteActive {
        owner: String,
        installation: String,
        route_id: String,
        active: bool,
    },
    /// An owner's or an App's pause: independent of the handover above.
    SetRoutePaused {
        owner: String,
        installation: String,
        route_id: String,
        paused: bool,
    },
    Routes {
        owner: String,
        installation: String,
    },
    /// One route, without counting occurrences.
    Route {
        owner: String,
        installation: String,
        route_id: String,
    },
    /// One route paired with its unique durable route instance identifier.
    RouteInstance {
        owner: String,
        installation: String,
        route_id: String,
    },
    /// Prunes an exact scheduled-slot receipt strictly after its outbox row is acked.
    PruneScheduledReceipt {
        owner: String,
        installation: String,
        route_id: String,
        slot_ms: i64,
    },
    /// The payload was validated against the incoming schema of `generation`,
    /// which must still be the active one.
    Accept {
        owner: String,
        installation: String,
        route_id: String,
        occurrence_id: String,
        payload: Value,
        generation: u64,
        now_ms: u64,
    },
    Due {
        now_ms: u64,
        limit: usize,
    },
    ClaimDelivery {
        sequence: i64,
        clock: AppInboxClock,
    },
    ExpireClaimed {
        sequence: i64,
    },
    Delivered {
        sequence: i64,
        generation: u64,
    },
    /// One failed delivery attempt. `reason` is why, for the owner's notice
    /// once the last attempt fails.
    Failed {
        sequence: i64,
        now_ms: u64,
        reason: String,
    },
    Postponed {
        sequence: i64,
        until_ms: u64,
    },
    /// The live generation no longer accepts the occurrence as it was admitted.
    Undeliverable {
        sequence: i64,
        now_ms: u64,
    },
}

#[derive(Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "Keep each validated bounded inbox receipt owned through the writer response"
)]
pub enum AppInboxOutcome {
    Routes(Vec<(InboxRoute, InboxCounts)>),
    Route(Option<InboxRoute>),
    RouteInstance(Option<(InboxRoute, String)>),
    Accepted(Accepted),
    Due(Vec<InboxItem>),
    Claimed(Option<u64>),
    Recorded(Option<InboxState>),
}

pub struct AppInboxRequest {
    operation: AppInboxOperation,
    response: mpsc::Sender<Result<AppInboxOutcome, InboxError>>,
}
impl std::fmt::Debug for AppInboxRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppInboxRequest(..)")
    }
}

impl DurableKernelStateStore {
    pub fn app_inbox(&self, operation: AppInboxOperation) -> Result<AppInboxOutcome, InboxError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::AppInbox(Box::new(AppInboxRequest {
                operation,
                response,
            })))
            .map_err(|_| InboxError::Corrupt)?;
        self.writer
            .await_response(receiver)
            .map_err(|_| InboxError::Corrupt)?
    }
}

pub fn initialize(connection: &Connection) -> Result<(), crate::DaemonError> {
    app_inbox::initialize(connection).map_err(|error| crate::DaemonError::LocalTransport {
        operation: "durable_state.migrate_app_inbox",
        message: error.to_string(),
    })
}

pub fn execute(connection: &mut Connection, request: AppInboxRequest) {
    let _ = request.response.send(apply(connection, request.operation));
}

fn apply(
    connection: &mut Connection,
    operation: AppInboxOperation,
) -> Result<AppInboxOutcome, InboxError> {
    match operation {
        AppInboxOperation::CreateRoute { route, now_ms } => {
            let tx = connection.transaction()?;
            app_inbox::create_route_in(&tx, &route, now_ms)?;
            tx.commit()?;
            Ok(AppInboxOutcome::Recorded(None))
        }
        AppInboxOperation::RemoveRoute {
            owner,
            installation,
            route_id,
        } => {
            let tx = connection.transaction()?;
            app_inbox::remove_route_in(&tx, &owner, &installation, &route_id)?;
            tx.commit()?;
            Ok(AppInboxOutcome::Recorded(None))
        }
        AppInboxOperation::SetRouteActive {
            owner,
            installation,
            route_id,
            active,
        } => {
            app_inbox::set_route_active_in(connection, &owner, &installation, &route_id, active)?;
            Ok(AppInboxOutcome::Recorded(None))
        }
        AppInboxOperation::SetRoutePaused {
            owner,
            installation,
            route_id,
            paused,
        } => {
            app_inbox::set_route_paused_in(connection, &owner, &installation, &route_id, paused)?;
            Ok(AppInboxOutcome::Recorded(None))
        }
        AppInboxOperation::Routes {
            owner,
            installation,
        } => {
            let mut routes = Vec::new();
            for route in app_inbox::routes(connection, &owner, &installation)? {
                let counts = app_inbox::counts(connection, &route)?;
                routes.push((route, counts));
            }
            Ok(AppInboxOutcome::Routes(routes))
        }
        AppInboxOperation::Route {
            owner,
            installation,
            route_id,
        } => Ok(AppInboxOutcome::Route(app_inbox::route(
            connection,
            &owner,
            &installation,
            &route_id,
        )?)),
        AppInboxOperation::RouteInstance {
            owner,
            installation,
            route_id,
        } => {
            let route = app_inbox::route(connection, &owner, &installation, &route_id)?;
            let pair = match route {
                Some(r) => {
                    let instance_id =
                        app_inbox::route_instance_id(connection, &owner, &installation, &route_id)?
                            .unwrap_or_default();
                    Some((r, instance_id))
                }
                None => None,
            };
            Ok(AppInboxOutcome::RouteInstance(pair))
        }
        AppInboxOperation::PruneScheduledReceipt {
            owner,
            installation,
            route_id,
            slot_ms,
        } => {
            app_inbox::prune_scheduled_receipt_in(
                connection,
                &owner,
                &installation,
                &route_id,
                slot_ms,
            )?;
            Ok(AppInboxOutcome::Recorded(None))
        }
        AppInboxOperation::Accept {
            owner,
            installation,
            route_id,
            occurrence_id,
            payload,
            generation,
            now_ms,
        } => {
            let route = app_inbox::route(connection, &owner, &installation, &route_id)?
                .ok_or(InboxError::NotFound)?;
            let active = InstallationRegistry::new(connection)
                .active_trust(&owner, &installation)
                .map_err(|_| InboxError::NotFound)?
                .token()
                .generation;
            if active != generation {
                return Err(InboxError::Conflict);
            }
            let tx = connection.transaction()?;
            let accepted = match app_inbox::accept_in(
                &tx,
                &route,
                &occurrence_id,
                &payload,
                generation,
                now_ms,
            ) {
                Ok(accepted) => accepted,
                Err(InboxError::Full) => {
                    // Persist expired-row cleanup and overflow rejection visibility even on backpressure.
                    tx.commit()?;
                    return Err(InboxError::Full);
                }
                Err(error) => return Err(error),
            };
            if matches!(accepted, Accepted::New(_)) {
                publish_to_followers_in(&tx, &route, &occurrence_id, &payload, now_ms);
            }
            tx.commit()?;
            Ok(AppInboxOutcome::Accepted(accepted))
        }
        AppInboxOperation::Due { now_ms, limit } => {
            let tx = connection.transaction()?;
            let due = app_inbox::due(&tx, now_ms, limit)?;
            tx.commit()?;
            Ok(AppInboxOutcome::Due(due))
        }
        AppInboxOperation::ClaimDelivery { sequence, clock } => {
            // Sample a fresh clock at claim execution time inside the durable writer
            // so time spent waiting in the writer queue is included in the expiry check.
            // `claim_delivery_in` returns `expires_at_ms` directly via RETURNING and
            // propagates any read/decode error before commit, rolling back `in_flight=1`.
            let writer_now_ms = clock.now_ms();
            let tx = connection.transaction()?;
            let expires_at_ms = app_inbox::claim_delivery_in(&tx, sequence, writer_now_ms)?;
            tx.commit()?;
            Ok(AppInboxOutcome::Claimed(expires_at_ms))
        }
        AppInboxOperation::ExpireClaimed { sequence } => {
            app_inbox::expire_claimed_in(connection, sequence)
                .map(|()| AppInboxOutcome::Recorded(Some(InboxState::Expired)))
        }
        AppInboxOperation::Delivered {
            sequence,
            generation,
        } => app_inbox::delivered_in(connection, sequence, generation)
            .map(|()| AppInboxOutcome::Recorded(Some(InboxState::Delivered))),
        AppInboxOperation::Failed {
            sequence,
            now_ms,
            reason,
        } => {
            let tx = connection.transaction()?;
            let state = app_inbox::failed_attempt_in(&tx, sequence, now_ms)?;
            if state == InboxState::Failed {
                failed_notice_in(&tx, sequence, now_ms, Some(&reason))?;
            }
            tx.commit()?;
            Ok(AppInboxOutcome::Recorded(Some(state)))
        }
        AppInboxOperation::Undeliverable { sequence, now_ms } => {
            let tx = connection.transaction()?;
            app_inbox::undeliverable_in(&tx, sequence)?;
            failed_notice_in(&tx, sequence, now_ms, None)?;
            tx.commit()?;
            Ok(AppInboxOutcome::Recorded(Some(InboxState::Failed)))
        }
        AppInboxOperation::Postponed { sequence, until_ms } => {
            app_inbox::postpone_in(connection, sequence, until_ms)
                .map(|()| AppInboxOutcome::Recorded(None))
        }
    }
}

/// The grants that follow the route's source receive the accepted event in the commit that
/// accepted it. A failure here never costs the App its event: the followers' part rolls back.
fn publish_to_followers_in(
    tx: &Transaction<'_>,
    route: &InboxRoute,
    occurrence_id: &str,
    payload: &Value,
    now_ms: u64,
) {
    if tx.execute_batch("SAVEPOINT app_event_followers").is_err() {
        return;
    }
    let published = super::workflow_notifications::app_event::emit_in(
        tx,
        route,
        occurrence_id,
        payload,
        now_ms,
    );
    if let Err(error) = published {
        eprintln!(
            "chariox: an App event reached no follower of route {}: {error}",
            route.route_id
        );
        let _ = tx.execute_batch("ROLLBACK TO app_event_followers");
    }
    let _ = tx.execute_batch("RELEASE app_event_followers");
}

/// The owner's App log notice for an occurrence that settled as failed, in
/// the transaction that settled it. `reason` is the last attempt's error
/// (bounded; the handler's own error may be App text), or `None` when the
/// live generation no longer accepts the occurrence.
fn failed_notice_in(
    tx: &Connection,
    sequence: i64,
    now_ms: u64,
    reason: Option<&str>,
) -> Result<(), InboxError> {
    let occurrence = app_inbox::occurrence(tx, sequence)?;
    let mut fields = serde_json::Map::new();
    fields.insert("route_id".into(), occurrence.route_id.clone().into());
    fields.insert("event_name".into(), occurrence.event_name.clone().into());
    fields.insert("occurrence_id".into(), occurrence.occurrence_id.into());
    fields.insert("attempts".into(), occurrence.attempts.into());
    let why = match reason {
        Some(reason) => {
            fields.insert("reason".into(), reason.into());
            format!("its last of {} delivery attempts failed", occurrence.attempts)
        }
        None => "the App's current version no longer accepts it (an update removed the event or changed its schema)".into(),
    };
    super::app_logs::append_kernel_notice_in(
        tx,
        &occurrence.owner_id,
        &occurrence.installation_id,
        now_ms,
        &format!(
            "An incoming {} event from route {} was not delivered and will not be retried: {why}.",
            occurrence.event_name, occurrence.route_id
        ),
        fields,
    )?;
    Ok(())
}

impl DurableKernelStateStore {
    /// The active routes of the owner's active installations: the Apps' incoming events an
    /// outside agent may follow. Read on the query connection; a route changes only on the writer.
    pub fn owner_app_event_routes(&self, owner: &str) -> Result<Vec<InboxRoute>, InboxError> {
        let connection = self
            .lock_connection("durable_state.owner_app_event_routes")
            .map_err(|_| InboxError::Corrupt)?;
        let mut installations = connection.prepare(
            "SELECT installation_id FROM app_installations WHERE owner_id=?1 AND active_json IS NOT NULL ORDER BY installation_id",
        )?;
        let installations = installations
            .query_map([owner], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut routes = Vec::new();
        for installation in installations {
            routes.extend(
                app_inbox::routes(&connection, owner, &installation)?
                    .into_iter()
                    .filter(|route| route.admits()),
            );
        }
        Ok(routes)
    }

    /// Every inbox route an event generator feeds for an active installation,
    /// for the kernel's claims. Read on the query connection; a route changes
    /// only on the writer.
    pub fn app_generator_routes(&self) -> Result<Vec<InboxRoute>, InboxError> {
        let connection = self
            .lock_connection("durable_state.app_generator_routes")
            .map_err(|_| InboxError::Corrupt)?;
        let mut active = connection.prepare(
            "SELECT owner_id,installation_id FROM app_installations WHERE active_json IS NOT NULL",
        )?;
        let active = active
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        let mut routes = app_inbox::generator_routes(&connection)?;
        routes.retain(|route| {
            active.contains(&(route.owner_id.clone(), route.installation_id.clone()))
        });
        Ok(routes)
    }
}

#[cfg(test)]
mod tests;
