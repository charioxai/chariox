//! Everything of one account on this kernel becomes another's, in one transaction on
//! the sole writer: all of it or none. The first Cloud sign-in hands over what was made
//! before it; joining a person's accounts (row 1900) hands over several at once.
//! Records of the receiving account are never overwritten. A record it already holds
//! under the same key wins and the other one stays stored under its old owner; desks and
//! text rules are private and one of a kind, so there the outvoted ones go.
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
        copy_dir: String,
    ) -> Result<i64, DaemonError> {
        self.request_owner_change(|response| OwnerEnrollmentRequest::Order {
            target,
            accounts,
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
            copy_dir,
            response,
        } => {
            let (result, disposition) = in_one_transaction(connection, |tx| {
                joined_accounts::order_in(tx, &target, &accounts, &copy_dir, unix_epoch_ms())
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
    for enrollment in enrollments {
        let held = |account: &str| joined_accounts::holdings_in(tx, account).map_err(sql);
        let (theirs, own) = (held(&enrollment.old)?, held(&enrollment.new)?);
        put_aside.extend(put_apps_aside(tx, &enrollment.old, &enrollment.new)?);
        events.extend(apply(tx, enrollment)?);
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
        joined_accounts::note_apps_put_aside_in(tx, order, &put_aside)?;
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

/// One account runs an App once. When both have it, the receiving account's stays,
/// unless only the other one holds saved values. What gives way is uninstalled with its
/// data kept, so nothing is lost and nothing is mixed.
fn put_apps_aside(tx: &Transaction<'_>, old: &str, new: &str) -> Result<Vec<String>, DaemonError> {
    struct Active {
        owner: String,
        installation: String,
        generation: i64,
        has_values: bool,
    }
    let mut by_app = BTreeMap::<String, Vec<Active>>::new();
    let mut statement = tx
        .prepare(
            "SELECT app_id, owner_id, installation_id, generation,
                EXISTS(SELECT 1 FROM app_state_values v WHERE v.installation_id = i.installation_id)
             FROM app_installations i
             WHERE owner_id IN (?1, ?2) AND channel = 'release' AND active_json IS NOT NULL
             ORDER BY owner_id = ?2 DESC, installation_id",
        )
        .map_err(sql)?;
    let rows = statement
        .query_map([old, new], |row| {
            Ok((
                row.get::<_, String>(0)?,
                Active {
                    owner: row.get(1)?,
                    installation: row.get(2)?,
                    generation: row.get(3)?,
                    has_values: row.get(4)?,
                },
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (app, active) = row.map_err(sql)?;
        by_app.entry(app).or_default().push(active);
    }
    let mut put_aside = Vec::new();
    for active in by_app.into_values() {
        let both_have_it =
            active.iter().any(|one| one.owner == old) && active.iter().any(|one| one.owner == new);
        if !both_have_it {
            continue;
        }
        // The receiving account's come first.
        let stays = active.iter().position(|one| one.has_values).unwrap_or(0);
        let own_stays = active[stays].owner == new;
        for (index, one) in active.into_iter().enumerate() {
            if index == stays || (own_stays && one.owner == new) {
                continue;
            }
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
    Ok(put_aside)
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
    // What the new owner decided about a publisher counts; the old answer to the same
    // question does not stay behind.
    for table in ["app_publisher_keys", "app_publisher_decisions"] {
        tx.execute(&format!("DELETE FROM {table} WHERE owner_id=?1"), [old])
            .map_err(sql)?;
    }
    workflow_notifications::enroll_owner_in(tx, old, new)?;
    // A view the owner took away from an agent stays taken away.
    super::owner_view::enroll_owner_in(tx, old, new).map_err(sql)?;
    let threads = super::messages::enroll_owner_in(tx, old, new).map_err(sql)?;
    super::person_inbox::enroll_owner_in(tx, enrollment, &threads).map_err(sql)?;
    super::usage_alerts::enroll_owner_in(tx, old, new, &enrollment.owned_rooms).map_err(sql)?;
    super::local_ui_state::enroll_owner_in(tx, old, new).map_err(sql)?;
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
