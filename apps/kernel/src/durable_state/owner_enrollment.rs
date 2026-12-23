//! The first Cloud sign-in hands everything made on this kernel before it to the
//! signed-in person, in one transaction on the sole writer: all of it or none.
//! Records of a signed-in person are never overwritten. A record they already hold
//! under the same key wins and the local one stays stored under `local`.
use super::workflow_gate;
use super::workflow_notifications;
use super::{app_event_delivery::WriterDisposition, DurableWriterRequest};
use super::{DurableEventWriteTracker, DurableKernelStateStore, DurableStateEvent};
use crate::agent::AgentInstance;
use crate::error::DaemonError;
use crate::session::{unix_epoch_ms, RuntimeProject, RuntimeSession};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use std::collections::BTreeSet;
use std::sync::mpsc;

/// Every table that keys App records by `owner_id`. A new App table with an
/// owner column is classified here or in the enrollment test.
pub(crate) const APP_OWNER_TABLES: &[&str] = &[
    "app_account_bindings",
    "app_agent_permissions",
    "app_automations",
    "app_connection_grants",
    "app_deployment_consents",
    "app_dev_identities",
    "app_file_exports",
    "app_file_grants",
    "app_file_picks",
    "app_host_actions",
    "app_inbox",
    "app_inbox_routes",
    "app_inbox_scheduled_receipts",
    "app_installation_deployments",
    "app_installation_operations",
    "app_installation_stage_trust",
    "app_installations",
    "app_logs",
    "app_outbox",
    "app_outbox_replay_floors",
    "app_publisher_decisions",
    "app_publisher_keys",
    "app_publisher_operations",
    "app_release_versions",
    "app_restore_receipts",
    "app_standing_permissions",
    "app_validations",
    "app_wakes",
    "app_worker_lifecycle",
];

/// What moves from `old` to `new`. Projects, Rooms and agents are stored whole, so
/// the caller passes them already carrying the new owner; everything else is
/// found in the database by its owner.
#[derive(Default)]
pub(crate) struct OwnerEnrollment {
    pub(crate) old: String,
    pub(crate) new: String,
    pub(crate) projects: Vec<RuntimeProject>,
    pub(crate) rooms: Vec<EnrolledRoom>,
    /// Every Room of `new` on this kernel, the ones in `rooms` included.
    pub(crate) owned_rooms: BTreeSet<String>,
    /// The open questions of those Rooms: a snoozed one stays snoozed.
    pub(crate) room_cards: Vec<String>,
    /// The keys `old` and `new` keep their desks under.
    pub(crate) desks: Option<(String, String)>,
}

pub(crate) struct EnrolledRoom {
    pub(crate) session: RuntimeSession,
    pub(crate) agents: Vec<AgentInstance>,
}

impl OwnerEnrollment {
    pub(crate) fn new(old: &str, new: &str) -> Self {
        Self {
            old: old.into(),
            new: new.into(),
            ..Self::default()
        }
    }
}

pub(super) struct OwnerEnrollmentRequest {
    enrollment: OwnerEnrollment,
    response: mpsc::Sender<Result<(OwnerEnrollment, Vec<DurableStateEvent>), DaemonError>>,
}
impl std::fmt::Debug for OwnerEnrollmentRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OwnerEnrollmentRequest(..)")
    }
}

fn failed(message: impl ToString) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "owner.enroll",
        message: message.to_string(),
    }
}
fn sql(error: rusqlite::Error) -> DaemonError {
    super::storage_full::observe(&error);
    failed(error)
}

impl DurableKernelStateStore {
    /// Re-owns every record of `old` to `new`, all or nothing. Idempotent: a
    /// second pass finds nothing owned by `old` and writes nothing. Answers what was
    /// asked for, now stored.
    pub(crate) fn enroll_owner(
        &self,
        enrollment: OwnerEnrollment,
    ) -> Result<OwnerEnrollment, DaemonError> {
        if enrollment.old.is_empty()
            || enrollment.new.is_empty()
            || enrollment.old == enrollment.new
        {
            return Ok(enrollment);
        }
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::OwnerEnrollment(Box::new(
                OwnerEnrollmentRequest {
                    enrollment,
                    response,
                },
            )))?;
        let (enrollment, events) =
            crate::durable_state::await_writer_response(receiver).map_err(failed)??;
        if self.appended_events.receiver_count() > 0 {
            for event in events {
                let _ = self.appended_events.send(event);
            }
        }
        Ok(enrollment)
    }
}

pub(super) fn execute(
    connection: &mut Connection,
    request: OwnerEnrollmentRequest,
    event_writes: &DurableEventWriteTracker,
) -> WriterDisposition {
    let mut disposition = WriterDisposition::Continue;
    let result = (|| {
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let events = apply(&tx, &request.enrollment)?;
        if let Err(error) = tx.commit() {
            if !super::storage_full::observe(&error) {
                disposition = WriterDisposition::Stop;
                return Err(failed("commit unknown; restart required"));
            }
            return Err(failed(error));
        }
        Ok(events)
    })();
    if result.is_ok() {
        event_writes.sync_from_connection(connection);
    }
    let _ = request
        .response
        .send(result.map(|events| (request.enrollment, events)));
    disposition
}

fn apply(
    tx: &Transaction<'_>,
    enrollment: &OwnerEnrollment,
) -> Result<Vec<DurableStateEvent>, DaemonError> {
    let OwnerEnrollment { old, new, .. } = enrollment;
    let mut events = Vec::new();
    for project in &enrollment.projects {
        events.push(append(
            tx,
            "project.updated",
            project.id(),
            serde_json::json!({ "project": project }),
        )?);
    }
    for room in &enrollment.rooms {
        let id = room.session.id();
        for agent in &room.agents {
            let payload = serde_json::json!({ "agent": agent });
            events.push(append(tx, "agent.updated", id, payload)?);
        }
        workflow_gate::enroll_room_in(tx, old, &room.session)?;
        events.push(append(
            tx,
            "session.updated",
            id,
            serde_json::json!({
                "session": room.session.durable_runtime_snapshot(),
                "reason": "cloud_owner_enrolled",
            }),
        )?);
    }
    // The Apps follow their Rooms: their automations must resolve the workflows
    // of the enrolled owner. Resources follow their projects.
    for table in APP_OWNER_TABLES.iter().chain(&["created_resources"]) {
        tx.execute(
            &format!("UPDATE OR IGNORE {table} SET owner_id=?1 WHERE owner_id=?2"),
            params![new, old],
        )
        .map_err(sql)?;
    }
    workflow_notifications::enroll_owner_in(tx, old, new)?;
    // A view the owner took away from an agent stays taken away.
    super::owner_view::enroll_owner_in(tx, old, new).map_err(sql)?;
    let threads = super::messages::enroll_owner_in(tx, old, new).map_err(sql)?;
    super::person_inbox::enroll_owner_in(tx, enrollment, &threads).map_err(sql)?;
    super::usage_alerts::enroll_owner_in(tx, old, new, &enrollment.owned_rooms).map_err(sql)?;
    if let Some((from, to)) = &enrollment.desks {
        tx.execute(
            "UPDATE OR IGNORE local_ui_state SET owner_scope=?1 WHERE owner_scope=?2",
            params![to, from],
        )
        .map_err(sql)?;
    }
    for (table, column) in [
        ("durable_browser_import", "user_id"),
        ("peer_agent_followers", "owner"),
        ("peer_agent_outbox", "owner"),
    ] {
        tx.execute(
            &format!("UPDATE {table} SET {column}=?1 WHERE {column}=?2"),
            params![new, old],
        )
        .map_err(sql)?;
    }
    Ok(events)
}

fn append(
    tx: &Transaction<'_>,
    kind: &str,
    subject: &str,
    payload: serde_json::Value,
) -> Result<DurableStateEvent, DaemonError> {
    let timestamp_ms = unix_epoch_ms();
    let event_id = format!("state_evt_{timestamp_ms}_{}", super::rand_suffix());
    let encoded = serde_json::to_string(&payload).map_err(failed)?;
    let sequence =
        super::insert_event_in(tx, &event_id, kind, Some(subject), timestamp_ms, &encoded)
            .map_err(sql)?;
    Ok(DurableStateEvent {
        sequence,
        event_id,
        kind: kind.into(),
        subject_id: Some(subject.into()),
        timestamp_ms,
        payload,
    })
}
