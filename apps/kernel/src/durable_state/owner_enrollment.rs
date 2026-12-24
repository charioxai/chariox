//! Everything of one account on this kernel becomes another's, in one transaction on
//! the sole writer: all of it or none. The first Cloud sign-in hands over what was made
//! before it; joining a person's accounts (row 1900) hands over several at once.
//! Records of the receiving account are never overwritten. A record it already holds
//! under the same key wins and the other one stays stored under its old owner. Desks,
//! drafts and text rules are private and one of a kind: at a sign-in the outvoted ones go,
//! when accounts of one person are joined they are put together.
use super::joined_accounts::{self, JoinState};
use super::workflow_gate;
use super::workflow_notifications;
use super::{app_event_delivery::WriterDisposition, DurableWriterRequest};
use super::{DurableEventWriteTracker, DurableKernelStateStore, DurableStateEvent};
use crate::agent::AgentInstance;
use crate::error::DaemonError;
use crate::session::{unix_epoch_ms, RuntimeProject, RuntimeSession};
use chariox_app_runtime::installation::InstallationRegistry;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;

/// Every table that keys App records by `owner_id`. A new App table with an
/// owner column is classified here or in the enrollment test.
pub(crate) const APP_OWNER_TABLES: &[&str] = &[
    "app_account_bindings",
    "app_agent_exceptions",
    "app_agent_groups",
    "app_agent_permissions",
    "app_agent_sent_prompts",
    "app_agent_rules",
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

/// What was stored, and the events that say so.
type Enrolled = (Vec<OwnerEnrollment>, Vec<DurableStateEvent>);

pub(super) enum OwnerEnrollmentRequest {
    Enroll {
        enrollments: Vec<OwnerEnrollment>,
        /// The join order this carries out; it is marked in the same transaction.
        order: Option<i64>,
        response: mpsc::Sender<Result<Enrolled, DaemonError>>,
    },
    Order {
        target: String,
        accounts: Vec<String>,
        apps: BTreeMap<String, String>,
        copy_dir: String,
        response: mpsc::Sender<Result<i64, DaemonError>>,
    },
    Settle {
        order: i64,
        step: (JoinState, JoinState),
        reason: Option<String>,
        response: mpsc::Sender<Result<(), DaemonError>>,
    },
}
impl std::fmt::Debug for OwnerEnrollmentRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OwnerEnrollmentRequest(..)")
    }
}

pub(super) fn failed(message: impl ToString) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "owner.enroll",
        message: message.to_string(),
    }
}
pub(super) fn sql(error: rusqlite::Error) -> DaemonError {
    super::storage_full::observe(&error);
    failed(error)
}

impl DurableKernelStateStore {
    /// Re-owns every record of `old` to `new`, all or nothing. Idempotent: a
    /// second pass finds nothing owned by `old` and writes nothing.
    #[cfg(test)]
    pub(crate) fn enroll_owner(&self, enrollment: OwnerEnrollment) -> Result<(), DaemonError> {
        self.enroll_owners(vec![enrollment], None).map(drop)
    }

    /// Re-owns the records of every account named, all accounts or none, and marks the
    /// join order done with it. Answers what was asked for, now stored.
    pub(crate) fn enroll_owners(
        &self,
        mut enrollments: Vec<OwnerEnrollment>,
        order: Option<i64>,
    ) -> Result<Vec<OwnerEnrollment>, DaemonError> {
        enrollments.retain(|one| !one.old.is_empty() && !one.new.is_empty() && one.old != one.new);
        if enrollments.is_empty() && order.is_none() {
            return Ok(enrollments);
        }
        let (enrollments, events) =
            self.request_owner_change(|response| OwnerEnrollmentRequest::Enroll {
                enrollments,
                order,
                response,
            })?;
        if self.appended_events.receiver_count() > 0 {
            for event in events {
                let _ = self.appended_events.send(event);
            }
        }
        Ok(enrollments)
    }

    /// Notes that `accounts` become part of `target` at the next start.
    pub(crate) fn order_join(
        &self,
        target: String,
        accounts: Vec<String>,
        apps: BTreeMap<String, String>,
        copy_dir: String,
    ) -> Result<i64, DaemonError> {
        self.request_owner_change(|response| OwnerEnrollmentRequest::Order {
            target,
            accounts,
            apps,
            copy_dir,
            response,
        })
    }

    pub(crate) fn settle_join(
        &self,
        order: i64,
        step: (JoinState, JoinState),
        reason: Option<String>,
    ) -> Result<(), DaemonError> {
        self.request_owner_change(|response| OwnerEnrollmentRequest::Settle {
            order,
            step,
            reason,
            response,
        })
    }

    fn request_owner_change<T>(
        &self,
        request: impl FnOnce(mpsc::Sender<Result<T, DaemonError>>) -> OwnerEnrollmentRequest,
    ) -> Result<T, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::OwnerEnrollment(Box::new(request(
                response,
            ))))?;
        crate::durable_state::await_writer_response(receiver).map_err(failed)?
    }
}

pub(super) fn execute(
    connection: &mut Connection,
    request: OwnerEnrollmentRequest,
    event_writes: &DurableEventWriteTracker,
) -> WriterDisposition {
    match request {
        OwnerEnrollmentRequest::Enroll {
            enrollments,
            order,
            response,
        } => {
            let (result, disposition) =
                in_one_transaction(connection, |tx| apply_all(tx, &enrollments, order));
            if result.is_ok() {
                event_writes.sync_from_connection(connection);
            }
            let _ = response.send(result.map(|events| (enrollments, events)));
            disposition
        }
        OwnerEnrollmentRequest::Order {
            target,
            accounts,
            apps,
            copy_dir,
            response,
        } => {
            let (result, disposition) = in_one_transaction(connection, |tx| {
                joined_accounts::order_in(tx, &target, &accounts, &apps, &copy_dir, unix_epoch_ms())
            });
            let _ = response.send(result);
            disposition
        }
        OwnerEnrollmentRequest::Settle {
            order,
            step,
            reason,
            response,
        } => {
            let (result, disposition) = in_one_transaction(connection, |tx| {
                joined_accounts::advance_in(tx, order, step, reason.as_deref(), unix_epoch_ms())
            });
            let _ = response.send(result);
            disposition
        }
    }
}

fn in_one_transaction<T>(
    connection: &mut Connection,
    write: impl FnOnce(&Transaction<'_>) -> Result<T, DaemonError>,
) -> (Result<T, DaemonError>, WriterDisposition) {
    let written = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql)
        .and_then(|tx| write(&tx).map(|written| (tx, written)));
    let (tx, written) = match written {
        Ok(written) => written,
        Err(error) => return (Err(error), WriterDisposition::Continue),
    };
    match tx.commit() {
        Ok(()) => (Ok(written), WriterDisposition::Continue),
        Err(error) if super::storage_full::observe(&error) => {
            (Err(failed(error)), WriterDisposition::Continue)
        }
        Err(_) => (
            Err(failed("commit unknown; restart required")),
            WriterDisposition::Stop,
        ),
    }
}

fn apply_all(
    tx: &Transaction<'_>,
    enrollments: &[OwnerEnrollment],
    order: Option<i64>,
) -> Result<Vec<DurableStateEvent>, DaemonError> {
    let mut events = Vec::new();
    let mut put_aside = Vec::new();
    let mut left_out = 0;
    // Only an order puts an App aside, and says so afterwards. At a sign-in both stay.
    if let Some(order) = order {
        let database = tx.path().map(std::path::PathBuf::from).unwrap_or_default();
        for one in joined_accounts::apps_giving_way_in(tx, &database, order)? {
            InstallationRegistry::uninstall_in(
                tx,
                &one.installation,
                u64::try_from(one.generation).map_err(failed)?,
                unix_epoch_ms(),
            )
            .map_err(failed)?;
            super::apps::forget_uninstalled(tx, &one.owner, &one.installation).map_err(sql)?;
            put_aside.push(one.installation);
        }
    }
    for enrollment in enrollments {
        let held = |account: &str| joined_accounts::holdings_in(tx, account).map_err(sql);
        let (theirs, own) = (held(&enrollment.old)?, held(&enrollment.new)?);
        events.extend(apply(tx, enrollment, order.is_some(), &mut left_out)?);
        let after = held(&enrollment.new)?;
        if held(&enrollment.old)? != Default::default()
            || after.texts != own.texts + theirs.texts
            || after.apps != own.apps + theirs.apps
        {
            return Err(failed(
                "the texts or Apps do not add up; nothing was changed",
            ));
        }
    }
    if let Some(order) = order {
        joined_accounts::note_result_in(tx, order, &put_aside, left_out)?;
        joined_accounts::advance_in(
            tx,
            order,
            (JoinState::Ordered, JoinState::Moved),
            None,
            unix_epoch_ms(),
        )?;
    }
    Ok(events)
}

/// `joined`: `old` is an account the same person has approved, not the time before a
/// sign-in, so what both have is put together. `left_out` counts what did not fit.
fn apply(
    tx: &Transaction<'_>,
    enrollment: &OwnerEnrollment,
    joined: bool,
    left_out: &mut u64,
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
    // So do the tasks and goals of every Room the new owner has.
    super::agent_lifecycle::owner_enrollment::enroll_owner_in(
        tx,
        enrollment.owned_rooms.iter().map(String::as_str),
        old,
        new,
    )?;
    // The Apps follow their Rooms: their automations must resolve the workflows
    // of the enrolled owner. Resources follow their projects.
    for table in APP_OWNER_TABLES.iter().chain(&["created_resources"]) {
        tx.execute(
            &format!("UPDATE OR IGNORE {table} SET owner_id=?1 WHERE owner_id=?2"),
            params![new, old],
        )
        .map_err(sql)?;
    }
    // What the new owner decided about a publisher counts; the old answer to the same
    // question does not stay behind.
    for table in ["app_publisher_keys", "app_publisher_decisions"] {
        tx.execute(&format!("DELETE FROM {table} WHERE owner_id=?1"), [old])
            .map_err(sql)?;
    }
    workflow_notifications::enroll_owner_in(tx, old, new)?;
    // A view the owner took away from an agent stays taken away.
    super::owner_view::enroll_owner_in(tx, old, new).map_err(sql)?;
    let threads = super::messages::enroll_owner_in(tx, old, new, joined).map_err(sql)?;
    super::person_inbox::enroll_owner_in(tx, enrollment, &threads).map_err(sql)?;
    super::usage_alerts::enroll_owner_in(tx, old, new, &enrollment.owned_rooms).map_err(sql)?;
    *left_out += super::local_ui_state::enroll_owner_in(tx, old, new, joined).map_err(sql)?;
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
