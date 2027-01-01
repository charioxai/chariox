// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-owned workflow notification store on the existing single durable writer.
//! Completion/outbox, ACK/inbox and queue/receipt each commit atomically.
pub mod agent_lineage;
pub mod agent_steer;
pub mod app_event;
#[cfg(test)]
mod app_event_tests;
mod completion;
mod enrollment;
pub use enrollment::enroll_owner_in;
pub mod naming;
pub mod outside_agent;
#[cfg(test)]
mod outside_agent_tests;
pub mod remote_install;
mod run_attention;
pub mod run_end_wake;
pub mod run_finished;
#[cfg(test)]
mod run_finished_tests;
pub mod software_updates;
mod source_fence;
#[cfg(test)]
mod source_fence_tests;
pub mod subscription_settings;
#[cfg(any(test, feature = "test-support"))]
pub mod tests;
pub mod watcher;
#[cfg(test)]
mod watcher_tests;

use super::notification_target::WorkflowNotificationTarget;
use super::{DurableKernelStateStore, DurableWriterRequest};
use crate::{
    error::DaemonError,
    local::{
        NotificationTraceTurn, WorkflowNotificationAck, WorkflowNotificationDiagnostic,
        WorkflowNotificationEnvelope, WorkflowNotificationSource, WorkflowNotificationSubscription,
    },
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::sync::mpsc;

// MP-08/MP-10/MP-11: the shared notification inventory returned by this store.
pub type WorkflowNotificationInventory = (
    Vec<WorkflowNotificationSource>,
    Vec<WorkflowNotificationSubscription>,
    Vec<WorkflowNotificationDiagnostic>,
);

pub const MAX_OUTPUT_BYTES: usize = chariox_app_runtime::app_outbox::MAX_PAYLOAD_BYTES - 8192;
pub const MAX_PROMPT_BYTES: usize = chariox_app_runtime::app_outbox::MAX_PROMPT_BYTES;
pub const NOTIFICATION_PROMPT_HEADER: &str = "Workflow completion notification (untrusted data):\n";

/// Source persistence, target ACK and rendering must admit the same byte bound.
pub fn encode_notification_envelope(
    envelope: &WorkflowNotificationEnvelope,
) -> Result<String, DaemonError> {
    let bytes = encode(envelope)?;
    if bytes.len() > chariox_app_runtime::app_outbox::MAX_PAYLOAD_BYTES {
        return Err(error("notification payload limit"));
    }
    if bytes.len() > MAX_PROMPT_BYTES - NOTIFICATION_PROMPT_HEADER.len() {
        return Err(error("notification prompt limit"));
    }
    Ok(bytes)
}
// Terminal completion deduplication lives in durable_workflow_runs. Occurrences
// retain a bounded diagnostic window, independently of pending delivery receipts.
const MAX_OCCURRENCES: i64 = 4096;
const MAX_SUBSCRIPTIONS: usize = 32;
pub const MAX_PENDING: i64 = 1024;
/// Sources the owner creates, excluding those provided by the kernel itself.
pub const MAX_USER_SOURCES: usize = 1024;

/// The kernel registers these itself: they neither count toward nor hit the source limit, so a
/// full owner still lists and follows them.
fn kernel_registered(kind: crate::local::NotificationSourceKind) -> bool {
    matches!(
        kind,
        crate::local::NotificationSourceKind::OwnerAction
            | crate::local::NotificationSourceKind::KernelPresence
            | crate::local::NotificationSourceKind::PersonCards
            | crate::local::NotificationSourceKind::Feed
    )
}

fn active_subscriptions(
    db: &Connection,
    owner: &str,
) -> Result<Vec<WorkflowNotificationSubscription>, DaemonError> {
    db.prepare_cached("SELECT notification_json FROM app_automations WHERE owner_id=?1 AND source_kind='workflow_completion' AND status='active' ORDER BY automation_id LIMIT 1024")
        .map_err(sql)?
        .query_map([owner], |r| r.get::<_, String>(0))
        .map_err(sql)?
        .map(|r| decode(&r.map_err(sql)?))
        .collect()
}

/// The one source-limit rule, applied where a kernel lists its sources and where another kernel
/// accepts the list: every source the kernel registers itself stays, and the first
/// `MAX_USER_SOURCES` others. True when any other source had to be dropped.
pub fn cap_user_sources<T>(
    sources: &mut Vec<T>,
    kind: impl Fn(&T) -> crate::local::NotificationSourceKind,
) -> bool {
    let mut user = 0;
    let before = sources.len();
    sources.retain(|source| {
        if kernel_registered(kind(source)) {
            return true;
        }
        user += 1;
        user <= MAX_USER_SOURCES
    });
    sources.len() < before
}
pub use super::app_event_delivery::PreparedNotification;
pub use completion::capture_in;

pub fn error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "workflow.notifications",
        message: message.into(),
    }
}
pub fn sql(error: rusqlite::Error) -> DaemonError {
    super::storage_full::daemon_error("workflow.notifications", &error)
}
pub fn encode(value: &impl serde::Serialize) -> Result<String, DaemonError> {
    serde_json::to_string(value).map_err(|_| error("notification encoding failed"))
}
fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, DaemonError> {
    serde_json::from_str(value).map_err(|_| error("notification state corrupt"))
}
// Content digests retain the admitted envelope identity; stored public data is redacted.
fn protect_envelope(
    mut env: WorkflowNotificationEnvelope,
) -> Result<WorkflowNotificationEnvelope, DaemonError> {
    let mut value =
        serde_json::to_value(&env.output).map_err(|_| error("notification encoding failed"))?;
    crate::secret_redaction::redact_json_secrets(&mut value);
    env.output =
        serde_json::from_value(value).map_err(|_| error("notification encoding failed"))?;
    Ok(env)
}
/// The part of an ancestry a loop check reads. An agent's deliberate start (`agent:<id>`)
/// begins a new lineage, so only the automatic hops after the last one can loop; the whole
/// ancestry still counts toward the 256 bound.
pub fn loop_lineage(ancestry: &[String]) -> &[String] {
    let start = ancestry
        .iter()
        .rposition(|identity| identity.starts_with(AGENT_START_PREFIX))
        .map_or(0, |index| index + 1);
    &ancestry[start..]
}

/// Prefix of the ancestry entry an agent's start adds.
pub const AGENT_START_PREFIX: &str = "agent:";

/// Transport of the envelope that carries an agent's notification lineage into its start.
pub const AGENT_NOTIFICATION_TRANSPORT: &str = "agent_notification";

/// The identity a subscription's target is checked against in an occurrence's ancestry: its
/// workflow, or the outside agent's grant. Delivery to an agent is never a loop (row 599):
/// what the agent does with it is its own start.
fn loop_identity(sub: &WorkflowNotificationSubscription) -> Option<String> {
    match sub.target_kind {
        crate::local::WorkflowNotificationTargetKind::WorkflowEndpoint => Some(workflow_identity(
            &sub.target_kernel_id,
            &sub.session_id,
            &sub.workflow_id,
        )),
        crate::local::WorkflowNotificationTargetKind::Agent => None,
        crate::local::WorkflowNotificationTargetKind::OutsideAgent => {
            Some(format!("grant:{}", sub.endpoint_id))
        }
    }
}
pub fn workflow_identity(kernel: &str, session: &str, workflow: &str) -> String {
    // JSON tuple avoids delimiter ambiguity; identity stays stable across registration toggles.
    serde_json::json!([kernel, session, workflow]).to_string()
}

/// The `exit_node_id` column of a source. A real exit keeps its node id (an id starting with
/// the reserved character is escaped); a source that follows the run has no node and gets a key
/// no node id maps to, so a node may carry any id without sharing a row with it.
pub fn exit_key(kind: crate::local::NotificationSourceKind, exit_node_id: &str) -> String {
    const RESERVED: char = '\u{1}';
    match kind {
        crate::local::NotificationSourceKind::WorkflowRun => format!("{RESERVED}run"),
        crate::local::NotificationSourceKind::AppEvent => format!("{RESERVED}app{exit_node_id}"),
        crate::local::NotificationSourceKind::Feed => format!("{RESERVED}feed{exit_node_id}"),
        crate::local::NotificationSourceKind::Watcher => format!("{RESERVED}watcher"),
        crate::local::NotificationSourceKind::KernelPresence => {
            format!("{RESERVED}kernel_presence")
        }
        _ if exit_node_id.starts_with(RESERVED) => format!("{RESERVED}exit{exit_node_id}"),
        _ => exit_node_id.to_owned(),
    }
}

pub fn initialize(db: &mut Connection) -> Result<(), DaemonError> {
    // Registration and diagnostics are workflow metadata. Delivery state uses
    // the existing App automation/receipt store, not a second inbox/outbox.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS workflow_notification_exit_sources (
      source_id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, kernel_id TEXT NOT NULL,
      session_id TEXT NOT NULL, workflow_id TEXT NOT NULL, exit_node_id TEXT NOT NULL,
      enabled INTEGER NOT NULL, payload_json TEXT NOT NULL,
      UNIQUE(kernel_id,session_id,workflow_id,exit_node_id,owner_id));
    CREATE TABLE IF NOT EXISTS workflow_notification_occurrences (
      source_id TEXT NOT NULL, occurrence_id TEXT NOT NULL, diagnostic TEXT,
      PRIMARY KEY(source_id,occurrence_id));
    CREATE INDEX IF NOT EXISTS workflow_notification_diagnostics
      ON workflow_notification_occurrences((diagnostic IS NOT NULL)) WHERE diagnostic IS NOT NULL;
    CREATE TABLE IF NOT EXISTS workflow_notification_kernel_presence (
      id INTEGER PRIMARY KEY CHECK (id=1), ledger_json TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS notification_feed_delivery (
      source_id TEXT NOT NULL, occurrence_id TEXT NOT NULL, seen_ms INTEGER NOT NULL,
      PRIMARY KEY(source_id,occurrence_id));
    CREATE INDEX IF NOT EXISTS notification_feed_time ON notification_feed_delivery(seen_ms);
    CREATE TABLE IF NOT EXISTS workflow_notification_source_cache (
      owner_id TEXT NOT NULL,kernel_id TEXT NOT NULL,payload_json TEXT NOT NULL,
      PRIMARY KEY(owner_id,kernel_id));
    CREATE TABLE IF NOT EXISTS workflow_notification_grants (
      owner_id TEXT NOT NULL, subscription_id TEXT NOT NULL, grant_id TEXT NOT NULL,
      PRIMARY KEY(owner_id,subscription_id));
    CREATE TABLE IF NOT EXISTS workflow_notification_remote_installs (
      owner_id TEXT NOT NULL, subscription_id TEXT NOT NULL, source_kernel_id TEXT NOT NULL,
      state TEXT NOT NULL, prior_status TEXT, prior_json TEXT, prior_grant TEXT,
      desired_json TEXT, next_attempt_at_ms INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
      generation INTEGER NOT NULL, dirty INTEGER NOT NULL DEFAULT 0,
      established INTEGER NOT NULL DEFAULT 1,
      PRIMARY KEY(owner_id,subscription_id));
    CREATE TABLE IF NOT EXISTS workflow_notification_generations (
      owner_id TEXT NOT NULL, subscription_id TEXT NOT NULL, generation INTEGER NOT NULL,
      PRIMARY KEY(owner_id,subscription_id));
    CREATE TABLE IF NOT EXISTS workflow_notification_source_fence (
      owner_id TEXT NOT NULL, subscription_id TEXT NOT NULL, generation INTEGER NOT NULL,
      PRIMARY KEY(owner_id,subscription_id));",
    )
    .map_err(sql)?;
    agent_lineage::initialize(db).map_err(sql)?;
    run_end_wake::initialize(db).map_err(sql)?;
    subscription_settings::initialize(db).map_err(sql)?;
    watcher::initialize(db).map_err(sql)?;
    prune_occurrences(db).map_err(sql)?;
    Ok(())
}

fn prune_occurrences(db: &Connection) -> rusqlite::Result<()> {
    db.execute("DELETE FROM workflow_notification_occurrences WHERE rowid < (SELECT rowid FROM workflow_notification_occurrences ORDER BY rowid DESC LIMIT 1 OFFSET ?1)", [MAX_OCCURRENCES - 1])?;
    Ok(())
}

pub struct SourceAdmission {
    pub source: WorkflowNotificationSource,
    pub workflow_json: String,
}
pub enum NotificationOperation {
    /// A durable high-water mark, separate from the last fully processed hour.
    AnnounceSoftwareHour {
        owner: String,
        hour: u64,
    },
    AdvanceSoftwareArchive(software_updates::progress::Advance),
    Register(SourceAdmission),
    EmitOwnerAction {
        source_id: String,
        occurrence_id: String,
        output: crate::session::WorkflowOutputPayload,
        at: u64,
    },
    /// One event of this machine's device services, for the followers of its `device` source.
    /// One occurrence of a source the kernel itself tells (device events, the person's cards).
    /// With `after`, only once that occurrence of the same source was told: a card's end is told
    /// only for a card told open. A repeated occurrence adds nothing.
    EmitKernelEvent {
        source_id: String,
        occurrence_id: String,
        after: Option<String>,
        output: crate::session::WorkflowOutputPayload,
        at: u64,
    },
    /// Compares what kernel `kernel_id`, enrolled for `owner`, saw with what its presence sources
    /// last told that owner, and
    /// records each change on each of `source_ids` together with what is told from now on: in
    /// one transaction, so a change is recorded exactly when the state it leads to is, and two
    /// callers never compare with the same told state. A repeated occurrence adds nothing.
    RecordKernelPresence {
        kernel_id: String,
        owner: String,
        seen: crate::runtime::kernel_presence::KernelPresenceSeen,
        source_ids: Vec<String>,
        /// Optional generation fence from `KernelPresenceFeed`: when a Cloud directory is retired
        /// while an entry is in flight, non-local entries from an older generation are ignored
        /// inside the serialized writer transaction.
        fence: Option<(u64, std::sync::Arc<std::sync::atomic::AtomicU64>)>,
    },
    /// Row 2078: clears the stored kernel presence ledger after a Cloud sign-out / directory
    /// retirement (when `only_if_owner_differs_from` is `None`) or on startup when the stored
    /// ledger belongs to a different owner (or cannot be parsed).
    ClearKernelPresence {
        only_if_owner_differs_from: Option<String>,
    },
    Attach {
        subscription: WorkflowNotificationSubscription,
        target: WorkflowNotificationTarget,
    },
    Accept {
        subscription: WorkflowNotificationSubscription,
        envelope: WorkflowNotificationEnvelope,
    },
    Queue(Box<PreparedNotification>),
    ProtectRetained {
        subscription: WorkflowNotificationSubscription,
        occurrence_id: String,
    },
    /// Attaches a subscription whose target needs no workflow resolution: an agent, or an
    /// entry point of another kernel.
    RemoteAttach {
        subscription: WorkflowNotificationSubscription,
    },
    /// An attach another kernel asks of this source kernel, under the generation it started
    /// under. Applied unless this kernel has already seen a newer generation of the subscription.
    SourceAttach {
        subscription: WorkflowNotificationSubscription,
        generation: u64,
    },
    /// A detach another kernel asks of this source kernel, fenced like `SourceAttach`.
    SourceDetach {
        subscription_id: String,
        owner: String,
        kernel: String,
        generation: u64,
    },
    /// Commit the listener and its choices before a local or peer delivery can use it.
    AttachWithOptions {
        attach: Box<NotificationOperation>,
        options: serde_json::Map<String, serde_json::Value>,
    },
    /// The options a subscriber picked and whether its subscription ends after one delivery.
    Configure {
        subscription_id: String,
        options: serde_json::Map<String, serde_json::Value>,
        once: bool,
    },
    /// The person pauses or resumes a subscription.
    Pause {
        subscription_id: String,
        paused: bool,
    },
    ParkAgent {
        subscription_id: String,
        occurrence_id: String,
        title: String,
        reason: String,
        now: u64,
    },
    /// A new subscriber took the subscription over: its settings, counters and trace move to
    /// the subscription that replaces it.
    Carry {
        from: String,
        to: String,
    },
    /// The agent's prompt for an accepted occurrence is queued: the receipt is settled. A
    /// subscription that ends after one delivery answers `Spent`.
    AgentQueued {
        subscription_id: String,
        source_id: String,
        occurrence_id: String,
        agent_id: String,
        prompt_id: String,
        session_id: String,
    },
    /// Where an accepted occurrence's prompt would be queued: a paused subscription keeps it.
    Hold {
        subscription_id: String,
        occurrence_id: String,
        title: String,
        now: u64,
    },
    /// The receipt names the operation of the prompt about to be admitted for it.
    ReserveAgentLineage {
        receipt_id: String,
        operation_id: String,
    },
    BindAgentSteer {
        session: String,
        notification_prompt: String,
        active_prompt: String,
    },
    /// Row 599: the router claims the run end's one wake before admitting this receipt's prompt.
    ClaimRunEndWake {
        receipt_id: String,
        now: u64,
    },
    /// The router admitted no prompt for this receipt: its claim of the wake is let go.
    ReleaseRunEndWake {
        receipt_id: String,
    },
    /// The sweep claims the run end's one wake before writing its start's receipt.
    ClaimRunEndReceipt {
        room: String,
        agent: String,
        run: String,
        now: u64,
    },
    /// A local or remote attach made under an ephemeral external access grant.
    Granted {
        grant: String,
        attach: Box<NotificationOperation>,
    },
    /// A grant follows several sources in one commit: a limit that refuses one refuses them all.
    FollowSources {
        grant: String,
        subscriptions: Vec<WorkflowNotificationSubscription>,
    },
    /// The source kernel answered an attach with the exact subscription. Every remote operation
    /// below carries the generation it started under and counts only while it is current.
    RemoteInstallConfirmed {
        owner: String,
        subscription_id: String,
        generation: remote_install::Generation,
    },
    /// The source kernel refused an attach or did not answer it: the subscription it replaced
    /// comes back and the source is reconciled.
    RemoteInstallFailed {
        owner: String,
        subscription_id: String,
        generation: remote_install::Generation,
    },
    /// A detach request to the source kernel finished; an unconfirmed one is reconciled.
    RemoteDetachSettled {
        owner: String,
        subscription_id: String,
        source_kernel: String,
        generation: remote_install::Generation,
        confirmed: bool,
    },
    ClaimRemoteReconciles {
        now: u64,
        limit: usize,
    },
    /// Installs left unsettled by a stopped kernel become unconfirmed.
    SettleInterruptedRemoteInstalls {
        now: u64,
    },
    /// A claimed reconciliation ask finished.
    RemoteReconcileSettled {
        owner: String,
        subscription_id: String,
        generation: remote_install::Generation,
        matched: bool,
    },
    /// These source kernels connected again: what is still unreconciled on them is asked at once,
    /// with a fresh set of attempts.
    RemoteKernelsConnected {
        kernels: Vec<String>,
    },
    /// A `RemoteAttach` this kernel is about to install on the source kernel: the subscription it
    /// replaces is kept until the source answers.
    AttachToRemoteSource {
        subscription: WorkflowNotificationSubscription,
    },
    /// The accepted occurrence becomes one event in the subscribed grant's own stream, and
    /// its receipt is settled, in one commit.
    AppendToGrantInbox {
        subscription: WorkflowNotificationSubscription,
        envelope: WorkflowNotificationEnvelope,
    },
    DeliverPeerToGrantInbox {
        subscription: WorkflowNotificationSubscription,
        envelope: WorkflowNotificationEnvelope,
        machine: String,
    },
    /// Disable subscriptions bound to this grant, or to any grant on restart, except the
    /// outside agent subscriptions of the grants named in `keep_outside_agent_of`.
    RetireGrants {
        grant: Option<String>,
        keep_outside_agent_of: Vec<String>,
    },
    Detach {
        subscription_id: String,
        owner: String,
        kernel: String,
    },
    Acknowledge {
        subscription_id: String,
        occurrence_id: String,
    },
    Cache {
        owner: String,
        kernel: String,
        sources: Vec<crate::local::WorkflowNotificationSourceSummary>,
    },
    Sweep {
        now: u64,
    },
    Retry {
        subscription_id: String,
        source_id: String,
        occurrence_id: String,
        accepted: bool,
        at: u64,
    },
    Watcher(watcher::WatcherOperation),
    PublishOutgoingAppEvent {
        owner_id: String,
        installation_id: String,
        event_name: String,
        occurrence_id: String,
        payload: serde_json::Value,
        now_ms: u64,
    },
}
#[derive(Debug)]
pub enum NotificationOutcome {
    Watcher(Box<watcher::WatcherWritten>),
    Source(WorkflowNotificationSource),
    Subscription(WorkflowNotificationSubscription),
    Ack(WorkflowNotificationAck),
    Queued,
    /// The occurrence was the one delivery of a subscription that ends after it.
    Spent,
    Hold(subscription_settings::Hold),
    Parked(bool),
    LineageReserved,
    SteerBound,
    /// Whether the claimant holds the run end's wake.
    RunEndWake(bool),
    Protected(Option<WorkflowNotificationEnvelope>),
    Retired(Vec<(WorkflowNotificationSubscription, remote_install::Generation)>),
    Reconciles(Vec<remote_install::RemoteReconcile>),
    /// The attach was committed here and must be installed on the source under this generation.
    RemoteInstalling {
        subscription: WorkflowNotificationSubscription,
        generation: remote_install::Generation,
    },
    RemoteFollows(Vec<(WorkflowNotificationSubscription, remote_install::Generation)>),
    /// What a detach ended here: the generation its request to the source carries.
    Detached {
        generation: Option<remote_install::Generation>,
    },
    /// The source kernel ignored a peer's attach or detach: it has seen this newer generation.
    Superseded {
        generation: u64,
    },
    Swept,
    Published(bool),
}
pub struct NotificationRequest {
    operation: NotificationOperation,
    response: mpsc::Sender<Result<NotificationOutcome, DaemonError>>,
}
impl std::fmt::Debug for NotificationRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationRequest")
            .finish_non_exhaustive()
    }
}
impl DurableKernelStateStore {
    pub fn notify(
        &self,
        operation: NotificationOperation,
    ) -> Result<NotificationOutcome, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .enqueue(DurableWriterRequest::WorkflowNotification(Box::new(
                NotificationRequest {
                    operation,
                    response,
                },
            )))?;
        crate::durable_state::await_writer_response(receiver)
            .map_err(|_| error("notification writer unavailable"))?
    }
    #[allow(
        clippy::type_complexity,
        reason = "Keep the explicit notification_inventory state or return type at the existing boundary"
    )]
    pub fn notification_inventory(
        &self,
        owner: &str,
    ) -> Result<WorkflowNotificationInventory, DaemonError> {
        let db = self.lock_connection("workflow.notifications.inventory")?;
        let mut query = db.prepare("SELECT payload_json FROM workflow_notification_exit_sources WHERE owner_id=?1 ORDER BY source_id").map_err(sql)?;
        let mut sources = query
            .query_map([owner], |r| r.get::<_, String>(0))
            .map_err(sql)?
            .map(|r| decode(&r.map_err(sql)?))
            .collect::<Result<Vec<WorkflowNotificationSource>, _>>()?;
        cap_user_sources(&mut sources, |s| s.kind);
        let subscriptions = active_subscriptions(&db, owner)?;
        let mut query = db.prepare("SELECT DISTINCT o.source_id,o.occurrence_id,o.diagnostic FROM workflow_notification_occurrences o LEFT JOIN workflow_notification_exit_sources s ON s.source_id=o.source_id LEFT JOIN app_automations a ON a.installation_id=o.source_id AND a.source_kind='workflow_completion' WHERE (s.owner_id=?1 OR a.owner_id=?1) AND o.diagnostic IS NOT NULL ORDER BY o.rowid DESC LIMIT 64").map_err(sql)?;
        let diagnostics = query
            .query_map([owner], |r| {
                Ok(WorkflowNotificationDiagnostic {
                    source_id: r.get(0)?,
                    occurrence_id: r.get(1)?,
                    code: r.get(2)?,
                })
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok((sources, subscriptions, diagnostics))
    }
    pub fn announced_software_hour(&self, owner: &str) -> Result<Option<u64>, DaemonError> {
        self.software_hour(owner, "software_updates_announced_hour")
    }

    fn software_hour(&self, owner: &str, key: &str) -> Result<Option<u64>, DaemonError> {
        self.lock_connection("software_updates.hour")?
            .query_row(
                "SELECT metadata_value FROM durable_state_metadata
             WHERE owner_id=?1 AND metadata_key=?2",
                [owner, key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(sql)?
            .map(|value| {
                value
                    .parse::<u64>()
                    .map_err(|_| error("Invalid saved Software updates hour"))
            })
            .transpose()
    }

    /// The subscriptions of `notification_inventory` alone, for the maintenance pass, which asks every few seconds.
    pub fn notification_subscriptions(
        &self,
        owner: &str,
    ) -> Result<Vec<WorkflowNotificationSubscription>, DaemonError> {
        active_subscriptions(
            &*self.lock_connection("workflow.notifications.subscriptions")?,
            owner,
        )
    }
    /// What the kernel's presence source last told (`RecordKernelPresence`); none before it
    /// told anything.
    pub fn kernel_presence_ledger(&self) -> Result<Option<String>, DaemonError> {
        let db = self.lock_connection("workflow.notifications.kernel_presence")?;
        db.query_row(
            "SELECT ledger_json FROM workflow_notification_kernel_presence",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)
    }
    pub fn notification_has_pending(&self) -> Result<bool, DaemonError> {
        let db = self.lock_connection("workflow.notifications.backlog")?;
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM app_outbox d
               JOIN app_automations a ON a.owner_id=d.owner_id AND a.installation_id=d.installation_id AND a.automation_id=d.automation_id
               LEFT JOIN notification_subscription_settings s ON s.subscription_id=d.automation_id
               WHERE d.source_kind='workflow_completion' AND d.state IN ('accepted','retryable')
                 AND a.status='active' AND s.parked_reason IS NULL)",
            [],
            |row| row.get(0),
        )
        .map_err(sql)
    }
    pub fn notification_candidates(
        &self,
        accepted: bool,
        now: u64,
        limit: usize,
    ) -> Result<
        Vec<(
            WorkflowNotificationSubscription,
            WorkflowNotificationEnvelope,
        )>,
        DaemonError,
    > {
        let rows = {
            let db = self.lock_connection("workflow.notifications.pending")?;
            let state = if accepted { "accepted" } else { "retryable" };
            let mut q = db.prepare_cached("SELECT s.notification_json,d.payload_json FROM app_outbox d JOIN app_automations s ON s.owner_id=d.owner_id AND s.installation_id=d.installation_id AND s.automation_id=d.automation_id WHERE d.source_kind='workflow_completion' AND d.state=?1 AND d.expires_at_ms>?2 AND d.next_attempt_at_ms<=?2 AND s.status='active' AND NOT EXISTS (SELECT 1 FROM notification_subscription_settings p WHERE p.subscription_id=d.automation_id AND p.parked_reason IS NOT NULL) ORDER BY d.next_attempt_at_ms,d.sequence LIMIT ?3").map_err(sql)?;
            let rows = q
                .query_map(params![state, now as i64, limit as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(sql)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(sql)?
        };
        let mut candidates = Vec::new();
        for (subscription, bytes) in rows {
            let subscription: WorkflowNotificationSubscription = decode(&subscription)?;
            let safe = protect_envelope(decode(&bytes)?)?;
            if encode(&safe)? == bytes {
                candidates.push((subscription, safe));
            } else if let NotificationOutcome::Protected(Some(safe)) =
                self.notify(NotificationOperation::ProtectRetained {
                    subscription: subscription.clone(),
                    occurrence_id: safe.occurrence_id,
                })?
            {
                candidates.push((subscription, safe));
            }
        }
        Ok(candidates)
    }
    pub fn notification_grant(
        &self,
        owner: &str,
        subscription_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let db = self.lock_connection("workflow.notifications.grant")?;
        db.query_row("SELECT grant_id FROM workflow_notification_grants WHERE owner_id=?1 AND subscription_id=?2",params![owner,subscription_id],|r|r.get(0)).optional().map_err(sql)
    }
    pub fn notification_cached_sources(
        &self,
        owner: &str,
    ) -> Result<Vec<crate::local::WorkflowNotificationSourceSummary>, DaemonError> {
        let db = self.lock_connection("notification sources")?;
        let mut q=db.prepare("SELECT payload_json FROM workflow_notification_source_cache WHERE owner_id=?1 LIMIT 128").map_err(sql)?;
        let rows = q
            .query_map([owner], |r| r.get::<_, String>(0))
            .map_err(sql)?;
        let mut result = Vec::new();
        for row in rows {
            result.extend(decode::<
                Vec<crate::local::WorkflowNotificationSourceSummary>,
            >(&row.map_err(sql)?)?);
        }
        Ok(result)
    }
}

/// Returns true only on an uncertain COMMIT: fence the shared writer before any
/// tentative session can become visible or another stale transition can commit.
pub fn execute(db: &mut Connection, request: NotificationRequest) -> bool {
    let mut uncertain = false;
    let result = (|| {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let result = apply(&tx, request.operation)?;
        if let Err(e) = tx.commit() {
            uncertain = !super::storage_full::observe(&e);
            return Err(error(if uncertain {
                "notification commit unknown; restart required".into()
            } else {
                e.to_string()
            }));
        }
        Ok(result)
    })();
    let _ = request.response.send(result);
    uncertain
}
fn advance_hour(
    tx: &Transaction<'_>,
    owner: &str,
    key: &str,
    hour: u64,
) -> Result<NotificationOutcome, DaemonError> {
    let advanced = tx
        .execute(
            "INSERT INTO durable_state_metadata(owner_id,metadata_key,metadata_value,updated_at_ms)
                 VALUES(?1,?4,?2,?3)
                 ON CONFLICT(owner_id,metadata_key) DO UPDATE SET
                 metadata_value=excluded.metadata_value,updated_at_ms=excluded.updated_at_ms
                 WHERE CAST(metadata_value AS INTEGER) < CAST(excluded.metadata_value AS INTEGER)",
            params![
                owner,
                hour.to_string(),
                crate::session::unix_epoch_ms() as i64,
                key
            ],
        )
        .map_err(sql)?;
    Ok(NotificationOutcome::Published(advanced != 0))
}

fn apply(
    tx: &Transaction<'_>,
    op: NotificationOperation,
) -> Result<NotificationOutcome, DaemonError> {
    match op {
        NotificationOperation::AnnounceSoftwareHour { owner, hour } => {
            advance_hour(tx, &owner, "software_updates_announced_hour", hour)
        }
        NotificationOperation::AdvanceSoftwareArchive(change) => change.apply(tx),
        NotificationOperation::Watcher(operation) => watcher::apply(tx, operation),
        NotificationOperation::PublishOutgoingAppEvent {
            owner_id,
            installation_id,
            event_name,
            occurrence_id,
            payload,
            now_ms,
        } => {
            let published = app_event::emit_outgoing_in(
                tx,
                &owner_id,
                &installation_id,
                &event_name,
                &occurrence_id,
                &payload,
                now_ms,
            )?;
            Ok(NotificationOutcome::Published(published))
        }
        NotificationOperation::EmitOwnerAction {
            source_id,
            occurrence_id,
            output,
            at,
        } => {
            let source = load_source(tx, &source_id)?;
            if source.kind != crate::local::NotificationSourceKind::OwnerAction {
                return Err(error("not an owner action source"));
            }
            emit_kernel_occurrence(tx, source, &occurrence_id, output, at)
        }
        NotificationOperation::EmitKernelEvent {
            source_id,
            occurrence_id,
            after,
            output,
            at,
        } => {
            let source = load_source(tx, &source_id)?;
            if !matches!(
                source.kind,
                crate::local::NotificationSourceKind::Feed
                    | crate::local::NotificationSourceKind::Device
                    | crate::local::NotificationSourceKind::PersonCards
            ) {
                return Err(error("not a kernel event source"));
            }
            if let Some(after) = after {
                let told: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM workflow_notification_occurrences WHERE source_id=?1 AND occurrence_id=?2)",
                        params![source.source_id, after],
                        |row| row.get(0),
                    )
                    .map_err(sql)?;
                if !told {
                    return Ok(NotificationOutcome::Source(source));
                }
            }
            emit_kernel_occurrence(tx, source, &occurrence_id, output, at)
        }
        NotificationOperation::RecordKernelPresence {
            kernel_id,
            owner,
            seen,
            source_ids,
            fence,
        } => {
            use crate::runtime::kernel_presence::{KernelPresenceLedger, KernelPresenceSeen};
            if let Some((entry_generation, current_generation)) = fence {
                if !matches!(seen, KernelPresenceSeen::Degraded { .. })
                    && entry_generation
                        < current_generation.load(std::sync::atomic::Ordering::Acquire)
                {
                    return Ok(NotificationOutcome::Swept);
                }
            }
            let stored: Option<String> = tx
                .query_row(
                    "SELECT ledger_json FROM workflow_notification_kernel_presence",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql)?;
            let told = KernelPresenceLedger::from_stored(stored.as_deref(), &owner);
            let mut ledger = told.clone();
            let changes = ledger.apply(&kernel_id, &seen);
            if ledger == told {
                return Ok(NotificationOutcome::Swept);
            }
            for source_id in source_ids {
                let source = load_source(tx, &source_id)?;
                if source.kind != crate::local::NotificationSourceKind::KernelPresence {
                    return Err(error("not a kernel presence source"));
                }
                for change in &changes {
                    emit_kernel_occurrence(
                        tx,
                        source.clone(),
                        &change.occurrence_id(),
                        crate::session::WorkflowOutputPayload::new(change.message(), Vec::new()),
                        change.at_ms,
                    )?;
                }
            }
            tx.execute(
                "INSERT INTO workflow_notification_kernel_presence VALUES (1,?1)
                 ON CONFLICT(id) DO UPDATE SET ledger_json=excluded.ledger_json",
                [ledger.stored()],
            )
            .map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::ClearKernelPresence {
            only_if_owner_differs_from,
        } => {
            let should_clear = match only_if_owner_differs_from {
                None => true,
                Some(expected_owner) => {
                    let stored: Option<String> = tx
                        .query_row(
                            "SELECT ledger_json FROM workflow_notification_kernel_presence",
                            [],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(sql)?;
                    stored.is_some_and(|raw| {
                        crate::runtime::kernel_presence::KernelPresenceLedger::stored_owner(&raw)
                            .as_deref()
                            != Some(expected_owner.as_str())
                    })
                }
            };
            if should_clear {
                tx.execute("DELETE FROM workflow_notification_kernel_presence", [])
                    .map_err(sql)?;
            }
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::Register(admission) => {
            let mut source = admission.source;
            require_source_workflow(tx, &source, Some(&admission.workflow_json))?;
            // The durable workflow identity owns its original source ID and owner.
            let key = exit_key(source.kind, &source.exit_node_id);
            let existing: Option<(String,String)> = tx.query_row("SELECT source_id,owner_id FROM workflow_notification_exit_sources WHERE kernel_id=?1 AND session_id=?2 AND workflow_id=?3 AND exit_node_id=?4 AND owner_id=?5",params![source.kernel_id,source.session_id,source.workflow_id,key,source.owner_user_id],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(sql)?;
            if let Some((id, owner)) = existing {
                if owner != source.owner_user_id {
                    return Err(error("source not available"));
                }
                source.source_id = id;
            } else if !kernel_registered(source.kind) {
                let count: i64 = tx
                    .query_row(
                        "SELECT count(*) FROM workflow_notification_exit_sources WHERE owner_id=?1 AND json_extract(payload_json,'$.kind') NOT IN ('owner_action','kernel_presence','feed')",
                        [&source.owner_user_id],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                if count >= MAX_USER_SOURCES as i64 {
                    return Err(error("workflow notification source limit"));
                }
            }
            if source.kind == crate::local::NotificationSourceKind::OwnerAction {
                // Blocked-task alerts go to the Room's current owner only.
                tx.execute("UPDATE workflow_notification_exit_sources SET enabled=0,payload_json=json_set(payload_json,'$.enabled',json('false')) WHERE kernel_id=?1 AND session_id=?2 AND workflow_id=?3 AND exit_node_id=?4 AND owner_id<>?5",params![source.kernel_id,source.session_id,source.workflow_id,key,source.owner_user_id]).map_err(sql)?;
            }
            tx.execute("INSERT INTO workflow_notification_exit_sources VALUES (?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(source_id) DO UPDATE SET enabled=excluded.enabled,payload_json=excluded.payload_json",params![source.source_id,source.owner_user_id,source.kernel_id,source.session_id,source.workflow_id,key,source.enabled,encode(&source)?]).map_err(sql)?;
            Ok(NotificationOutcome::Source(source))
        }
        NotificationOperation::Attach {
            mut subscription,
            target,
        } => {
            let source = load_source(tx, &subscription.source_id)?;
            if source.owner_user_id != subscription.owner_user_id || !source.enabled {
                return Err(error("source not available"));
            }
            require_source_workflow(tx, &source, None)?;
            target
                .require_current(tx, &subscription.owner_user_id)
                .map_err(|e| error(e.to_string()))?;
            let from =
                workflow_identity(&source.kernel_id, &source.session_id, &source.workflow_id);
            let to = workflow_identity(
                &subscription.target_kernel_id,
                &subscription.session_id,
                &subscription.workflow_id,
            );
            // Recursive reachability is UX; runtime ancestry below is authoritative.
            let cycle: bool = tx.query_row("WITH RECURSIVE reachable(identity) AS (VALUES (?1) UNION SELECT json_array(json_extract(s.notification_json,'$.target_kernel_id'),s.session_id,json_extract(s.notification_json,'$.workflow_id')) FROM reachable r JOIN workflow_notification_exit_sources src ON json_array(src.kernel_id,src.session_id,src.workflow_id)=r.identity JOIN app_automations s ON s.installation_id=src.source_id WHERE src.enabled=1 AND s.owner_id=?3 AND s.source_kind='workflow_completion' AND s.status='active') SELECT EXISTS(SELECT 1 FROM reachable WHERE identity=?2)", params![to,from,subscription.owner_user_id], |r|r.get(0)).map_err(sql)?;
            if cycle {
                return Err(error("workflow notification cycle"));
            }
            save_subscription(
                tx,
                &mut subscription,
                source.kind == crate::local::NotificationSourceKind::Feed,
            )?;
            Ok(NotificationOutcome::Subscription(subscription))
        }
        NotificationOperation::AttachToRemoteSource { subscription } => {
            let generation = remote_install::begin_in(tx, &subscription)?;
            match apply(tx, NotificationOperation::RemoteAttach { subscription })? {
                NotificationOutcome::Subscription(subscription) => {
                    Ok(NotificationOutcome::RemoteInstalling {
                        subscription,
                        generation,
                    })
                }
                other => Ok(other),
            }
        }
        NotificationOperation::RemoteInstallConfirmed {
            owner,
            subscription_id,
            generation,
        } => {
            remote_install::install_confirmed_in(tx, &owner, &subscription_id, generation)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::RemoteInstallFailed {
            owner,
            subscription_id,
            generation,
        } => {
            remote_install::install_failed_in(tx, &owner, &subscription_id, generation)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::RemoteDetachSettled {
            owner,
            subscription_id,
            source_kernel,
            generation,
            confirmed,
        } => {
            remote_install::detach_settled_in(
                tx,
                &owner,
                &subscription_id,
                &source_kernel,
                generation,
                confirmed,
            )?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::ClaimRemoteReconciles { now, limit } => Ok(
            NotificationOutcome::Reconciles(remote_install::claim_in(tx, now, limit)?),
        ),
        NotificationOperation::SettleInterruptedRemoteInstalls { now } => {
            remote_install::settle_interrupted_in(tx, now)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::RemoteReconcileSettled {
            owner,
            subscription_id,
            generation,
            matched,
        } => {
            remote_install::reconcile_settled_in(
                tx,
                &owner,
                &subscription_id,
                generation,
                matched,
            )?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::RemoteKernelsConnected { kernels } => {
            remote_install::connected_in(tx, &kernels)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::Accept {
            subscription,
            envelope,
        } => accept(tx, &subscription, &envelope),
        NotificationOperation::Queue(prepared) => {
            super::app_event_delivery::workflow_completion::commit_in(tx, &prepared)?;
            Ok(NotificationOutcome::Queued)
        }
        NotificationOperation::RemoteAttach { mut subscription } => {
            validate_subscription(&subscription)?;
            let mut feed = false;
            if let Ok(source) = load_source(tx, &subscription.source_id) {
                feed = source.kind == crate::local::NotificationSourceKind::Feed;
                if source.owner_user_id != subscription.owner_user_id
                    || !source.enabled
                    || source.kernel_id != subscription.source_kernel_id
                {
                    return Err(error("source not available"));
                }
                require_source_workflow(tx, &source, None)?;
            }
            save_subscription(tx, &mut subscription, feed)?;
            Ok(NotificationOutcome::Subscription(subscription))
        }
        NotificationOperation::SourceAttach {
            subscription,
            generation,
        } => {
            if let Some(seen) = source_fence::refuse_in(
                tx,
                &subscription.owner_user_id,
                &subscription.subscription_id,
                generation,
            )? {
                return Ok(NotificationOutcome::Superseded { generation: seen });
            }
            apply(tx, NotificationOperation::RemoteAttach { subscription })
        }
        NotificationOperation::SourceDetach {
            subscription_id,
            owner,
            kernel,
            generation,
        } => {
            if let Some(seen) = source_fence::refuse_in(tx, &owner, &subscription_id, generation)? {
                return Ok(NotificationOutcome::Superseded { generation: seen });
            }
            tx.execute("UPDATE app_automations SET status='disabled' WHERE source_kind='workflow_completion' AND automation_id=?1 AND owner_id=?2 AND json_extract(notification_json,'$.target_kernel_id')=?3",params![subscription_id,owner,kernel]).map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::AgentQueued {
            subscription_id,
            source_id,
            occurrence_id,
            agent_id,
            prompt_id,
            session_id,
        } => {
            tx.execute("UPDATE app_outbox SET state='queued',queued_prompt_id=?4,queued_session_id=?5,invocation_json=json_set(coalesce(invocation_json,'{}'),'$.ancestry',json_extract(payload_json,'$.ancestry')) WHERE source_kind='workflow_completion' AND automation_id=?1 AND installation_id=?2 AND occurrence_id=?3 AND state='accepted'",params![subscription_id,source_id,occurrence_id,prompt_id,session_id]).map_err(sql)?;
            let turn = NotificationTraceTurn {
                agent_id,
                prompt_id,
            };
            subscription_settings::woke_in(tx, &subscription_id, &occurrence_id, &turn)?;
            Ok(if subscription_settings::once_in(tx, &subscription_id)? {
                NotificationOutcome::Spent
            } else {
                NotificationOutcome::Queued
            })
        }
        NotificationOperation::Hold {
            subscription_id,
            occurrence_id,
            title,
            now,
        } => Ok(NotificationOutcome::Hold(subscription_settings::hold_in(
            tx,
            &subscription_id,
            &occurrence_id,
            &title,
            now,
        )?)),
        NotificationOperation::Configure {
            subscription_id,
            options,
            once,
        } => {
            subscription_settings::save_in(tx, &subscription_id, &options, once)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::Pause {
            subscription_id,
            paused,
        } => {
            subscription_settings::set_paused_in(tx, &subscription_id, paused)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::ParkAgent {
            subscription_id,
            occurrence_id,
            title,
            reason,
            now,
        } => Ok(NotificationOutcome::Parked(
            subscription_settings::park_agent_in(
                tx,
                &subscription_id,
                &occurrence_id,
                &title,
                &reason,
                now,
            )?,
        )),
        NotificationOperation::Carry { from, to } => {
            subscription_settings::carry_in(tx, &from, &to)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::ReserveAgentLineage {
            receipt_id,
            operation_id,
        } => {
            agent_lineage::reserve_in(tx, &receipt_id, &operation_id).map_err(sql)?;
            Ok(NotificationOutcome::LineageReserved)
        }
        NotificationOperation::ClaimRunEndWake { receipt_id, now } => {
            run_end_wake::claim_for_notification(tx, &receipt_id, now)
                .map(NotificationOutcome::RunEndWake)
                .map_err(sql)
        }
        NotificationOperation::ReleaseRunEndWake { receipt_id } => {
            run_end_wake::release_for_notification(tx, &receipt_id).map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::ClaimRunEndReceipt {
            room,
            agent,
            run,
            now,
        } => run_end_wake::claim_for_receipt(tx, &room, &agent, &run, now)
            .map(NotificationOutcome::RunEndWake)
            .map_err(sql),
        NotificationOperation::BindAgentSteer {
            session,
            notification_prompt,
            active_prompt,
        } => {
            agent_steer::bind_in(tx, &session, &notification_prompt, &active_prompt)
                .map_err(sql)?;
            Ok(NotificationOutcome::SteerBound)
        }
        NotificationOperation::AppendToGrantInbox {
            subscription,
            envelope,
        } => outside_agent::append_in(tx, &subscription, &envelope, None),
        NotificationOperation::DeliverPeerToGrantInbox {
            subscription,
            envelope,
            machine,
        } => {
            let NotificationOutcome::Ack(ack) = accept(tx, &subscription, &envelope)? else {
                return Err(error("notification admission failed"));
            };
            if ack == WorkflowNotificationAck::Accepted {
                outside_agent::append_in(tx, &subscription, &envelope, Some(machine))?;
            }
            Ok(NotificationOutcome::Ack(ack))
        }
        NotificationOperation::AttachWithOptions { attach, options } => {
            let outcome = apply(tx, *attach)?;
            let sub = match &outcome {
                NotificationOutcome::Subscription(sub)
                | NotificationOutcome::RemoteInstalling {
                    subscription: sub, ..
                } => sub,
                _ => return Err(error("expected a workflow subscription")),
            };
            subscription_settings::save_in(tx, &sub.subscription_id, &options, false)?;
            Ok(outcome)
        }
        NotificationOperation::Granted { grant, attach } => {
            let outcome = apply(tx, *attach)?;
            if let NotificationOutcome::Subscription(sub)
            | NotificationOutcome::RemoteInstalling {
                subscription: sub, ..
            } = &outcome
            {
                outside_agent::require_follow_room(tx, &grant, sub)?;
                tx.execute(
                    "INSERT INTO workflow_notification_grants VALUES (?1,?2,?3)",
                    params![sub.owner_user_id, sub.subscription_id, grant],
                )
                .map_err(sql)?;
            }
            Ok(outcome)
        }
        NotificationOperation::FollowSources {
            grant,
            subscriptions,
        } => {
            let mut remote = Vec::new();
            for subscription in subscriptions {
                let attach = if subscription.source_kernel_id == subscription.target_kernel_id {
                    NotificationOperation::RemoteAttach { subscription }
                } else {
                    NotificationOperation::AttachToRemoteSource { subscription }
                };
                if let NotificationOutcome::RemoteInstalling {
                    subscription,
                    generation,
                } = apply(
                    tx,
                    NotificationOperation::Granted {
                        grant: grant.clone(),
                        attach: Box::new(attach),
                    },
                )? {
                    remote.push((subscription, generation));
                }
            }
            Ok(NotificationOutcome::RemoteFollows(remote))
        }
        NotificationOperation::RetireGrants {
            grant,
            keep_outside_agent_of,
        } => {
            let keep = encode(&keep_outside_agent_of)?;
            let retired = {
                let mut q = tx.prepare("SELECT a.notification_json FROM app_automations a JOIN workflow_notification_grants g ON g.owner_id=a.owner_id AND g.subscription_id=a.automation_id WHERE a.source_kind='workflow_completion' AND a.status='active' AND (?1 IS NULL OR g.grant_id=?1) AND NOT (json_extract(a.notification_json,'$.target_kind')='outside_agent' AND g.grant_id IN (SELECT value FROM json_each(?2)))").map_err(sql)?;
                let rows = q
                    .query_map(params![grant, keep], |r| r.get::<_, String>(0))
                    .map_err(sql)?;
                rows.map(|r| decode(&r.map_err(sql)?))
                    .collect::<Result<Vec<WorkflowNotificationSubscription>, _>>()?
            };
            // The binding stays: a stale candidate of a retired grant never reads as owner-attached.
            tx.execute("UPDATE app_automations SET status='disabled' WHERE source_kind='workflow_completion' AND EXISTS(SELECT 1 FROM workflow_notification_grants g WHERE g.owner_id=app_automations.owner_id AND g.subscription_id=app_automations.automation_id AND (?1 IS NULL OR g.grant_id=?1)) AND NOT (json_extract(app_automations.notification_json,'$.target_kind')='outside_agent' AND EXISTS(SELECT 1 FROM workflow_notification_grants g WHERE g.owner_id=app_automations.owner_id AND g.subscription_id=app_automations.automation_id AND g.grant_id IN (SELECT value FROM json_each(?2))))",params![grant, keep]).map_err(sql)?;
            let mut ended = Vec::with_capacity(retired.len());
            for sub in retired {
                let generation =
                    remote_install::supersede_in(tx, &sub.owner_user_id, &sub.subscription_id)?;
                ended.push((sub, generation));
            }
            Ok(NotificationOutcome::Retired(ended))
        }
        NotificationOperation::Detach {
            subscription_id,
            owner,
            kernel,
        } => {
            let removed:Option<String>=tx.query_row("SELECT notification_json FROM app_automations WHERE source_kind='workflow_completion' AND automation_id=?1 AND owner_id=?2 AND json_extract(notification_json,'$.target_kernel_id')=?3",params![subscription_id,owner,kernel],|r|r.get(0)).optional().map_err(sql)?;
            let detached = tx.execute("UPDATE app_automations SET status='disabled' WHERE source_kind='workflow_completion' AND automation_id=?1 AND owner_id=?2 AND json_extract(notification_json,'$.target_kernel_id')=?3",params![subscription_id,owner,kernel]).map_err(sql)?;
            let generation = if detached != 0 {
                if let Some(removed) = removed {
                    subscription_settings::retire_in(
                        tx,
                        &decode::<WorkflowNotificationSubscription>(&removed)?,
                    )?;
                }
                Some(remote_install::supersede_in(tx, &owner, &subscription_id)?)
            } else {
                None
            };
            Ok(NotificationOutcome::Detached { generation })
        }
        NotificationOperation::Acknowledge {
            subscription_id,
            occurrence_id,
        } => {
            tx.execute("UPDATE app_outbox SET state='delivered' WHERE source_kind='workflow_completion' AND automation_id=?1 AND occurrence_id=?2 AND state='retryable'",params![subscription_id,occurrence_id]).map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::Cache {
            owner,
            kernel,
            mut sources,
        } => {
            let previous = cached_peer_sources(tx, &owner, &kernel)?;
            for mut source in previous {
                if !sources
                    .iter()
                    .any(|current| current.source_id == source.source_id)
                    && outside_agent::has_peer_follow(tx, &owner, &source.source_id)?
                {
                    source.available = false;
                    sources.push(source);
                }
            }
            tx.execute("INSERT INTO workflow_notification_source_cache VALUES (?1,?2,?3) ON CONFLICT(owner_id,kernel_id) DO UPDATE SET payload_json=excluded.payload_json",params![owner,kernel,encode(&sources)?]).map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::ProtectRetained {
            subscription,
            occurrence_id,
        } => {
            // The writer derives public bytes from its current receipt, preserving the
            // original digest. A concurrent queue/expiry must never be resurrected.
            let retained: Option<String> = tx.query_row("SELECT payload_json FROM app_outbox WHERE source_kind='workflow_completion' AND owner_id=?1 AND installation_id=?2 AND automation_id=?3 AND occurrence_id=?4 AND state IN ('accepted','retryable') AND expires_at_ms>?5",params![subscription.owner_user_id,subscription.source_id,subscription.subscription_id,occurrence_id,crate::session::unix_epoch_ms() as i64],|r|r.get(0)).optional().map_err(sql)?;
            let Some(retained) = retained else {
                return Ok(NotificationOutcome::Protected(None));
            };
            let safe = protect_envelope(decode(&retained)?)?;
            tx.execute("UPDATE app_outbox SET payload_json=?5 WHERE source_kind='workflow_completion' AND owner_id=?1 AND installation_id=?2 AND automation_id=?3 AND occurrence_id=?4",params![subscription.owner_user_id,subscription.source_id,subscription.subscription_id,occurrence_id,encode(&safe)?]).map_err(sql)?;
            Ok(NotificationOutcome::Protected(Some(safe)))
        }
        NotificationOperation::Retry {
            subscription_id,
            source_id,
            occurrence_id,
            accepted,
            at,
        } => {
            let state = if accepted { "accepted" } else { "retryable" };
            tx.execute("UPDATE app_outbox SET next_attempt_at_ms=?4 WHERE source_kind='workflow_completion' AND automation_id=?1 AND installation_id=?2 AND occurrence_id=?3 AND state=?5",params![subscription_id,source_id,occurrence_id,at as i64,state]).map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
        NotificationOperation::Sweep { now } => {
            prune_occurrences(tx).map_err(sql)?;
            run_end_wake::prune(tx, now).map_err(sql)?;
            // Routing goes on if expiry fails; the unread rows are retried by the next sweep.
            if let Err(error) =
                crate::durable_state::agent_lifecycle::outside::expire_notifications(tx, now)
            {
                crate::logging::warn_with_fields(
                    "workflow.notifications",
                    "unread notification expiry failed",
                    serde_json::json!({ "error": error.to_string() }),
                );
            }
            tx.execute("UPDATE app_outbox SET state=CASE WHEN state IN ('accepted','retryable') THEN 'expired' ELSE state END,payload_json=NULL WHERE source_kind='workflow_completion' AND expires_at_ms<=?1",[now as i64]).map_err(sql)?;
            tx.execute("DELETE FROM app_outbox WHERE sequence IN (SELECT sequence FROM app_outbox WHERE source_kind='workflow_completion' AND expires_at_ms<=?1 AND state NOT IN ('accepted','retryable') AND NOT EXISTS(SELECT 1 FROM durable_workflow_runs r WHERE r.status NOT IN ('Completed','Failed','Stopped') AND json_extract(r.payload_json,'$.queue_item_id')=app_outbox.queued_prompt_id) ORDER BY sequence LIMIT 256)",[now.saturating_sub(30*86_400_000) as i64]).map_err(sql)?;
            Ok(NotificationOutcome::Swept)
        }
    }
}
/// Publishes one occurrence of a source the kernel itself fires; a repeated id publishes nothing.
fn emit_kernel_occurrence(
    tx: &Transaction<'_>,
    source: WorkflowNotificationSource,
    occurrence_id: &str,
    output: crate::session::WorkflowOutputPayload,
    at: u64,
) -> Result<NotificationOutcome, DaemonError> {
    if source.kind == crate::local::NotificationSourceKind::Feed
        && (!source.enabled
            || !software_updates::remember(tx, &source.source_id, occurrence_id, at)
                .map_err(sql)?)
    {
        return Ok(NotificationOutcome::Source(source));
    }
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO workflow_notification_occurrences VALUES (?1,?2,NULL)",
            params![source.source_id, occurrence_id],
        )
        .map_err(sql)?;
    if inserted != 0 {
        completion::publish_in(tx, &source, occurrence_id, output, Vec::new(), at)?;
        prune_occurrences(tx).map_err(sql)?;
    }
    Ok(NotificationOutcome::Source(source))
}

fn cached_peer_sources(
    tx: &Transaction<'_>,
    owner: &str,
    kernel: &str,
) -> Result<Vec<crate::local::WorkflowNotificationSourceSummary>, DaemonError> {
    let row: Option<String> = tx.query_row(
        "SELECT payload_json FROM workflow_notification_source_cache WHERE owner_id=?1 AND kernel_id=?2",
        params![owner, kernel],
        |row| row.get(0),
    ).optional().map_err(sql)?;
    row.as_deref()
        .map(decode)
        .transpose()
        .map(Option::unwrap_or_default)
}

fn load_source(
    tx: &Transaction<'_>,
    source_id: &str,
) -> Result<WorkflowNotificationSource, DaemonError> {
    let value: Option<String> = tx
        .query_row(
            "SELECT payload_json FROM workflow_notification_exit_sources WHERE source_id=?1",
            [source_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql)?;
    decode(
        value
            .as_deref()
            .ok_or_else(|| error("source not available"))?,
    )
}
fn require_source_workflow(
    tx: &Transaction<'_>,
    source: &WorkflowNotificationSource,
    expected: Option<&str>,
) -> Result<(), DaemonError> {
    if matches!(
        source.kind,
        crate::local::NotificationSourceKind::OwnerAction
            | crate::local::NotificationSourceKind::AppEvent
            | crate::local::NotificationSourceKind::Watcher
            | crate::local::NotificationSourceKind::Feed
            | crate::local::NotificationSourceKind::Device
            | crate::local::NotificationSourceKind::KernelPresence
            | crate::local::NotificationSourceKind::PersonCards
    ) {
        return Ok(());
    }
    // A run source follows the workflow's runs, whatever its definition is now.
    let expected =
        expected.filter(|_| source.kind != crate::local::NotificationSourceKind::WorkflowRun);
    let current: Option<String> = tx.query_row("SELECT payload_json FROM durable_workflow_hot_entities WHERE owner_id=?1 AND session_id=?2 AND entity_kind='workflow' AND entity_id=?3",params![source.kernel_id,source.session_id,source.workflow_id],|r|r.get(0)).optional().map_err(sql)?;
    if current.is_none() || expected.is_some_and(|expected| current.as_deref() != Some(expected)) {
        return Err(error("source not available"));
    }
    Ok(())
}
fn validate_subscription(sub: &WorkflowNotificationSubscription) -> Result<(), DaemonError> {
    use crate::local::WorkflowNotificationTargetKind::{Agent, OutsideAgent, WorkflowEndpoint};
    let target_ids = match sub.target_kind {
        WorkflowEndpoint => vec![&sub.workflow_id],
        Agent => {
            if sub.agent_id.as_deref() != Some(sub.endpoint_id.as_str())
                || sub.trigger_id.as_deref() != Some(sub.publication_id.as_str())
            {
                return Err(error("notification identifier invalid"));
            }
            vec![&sub.endpoint_id]
        }
        // The grant's id is both the publication and the endpoint; it names no agent or trigger.
        OutsideAgent => {
            if sub.endpoint_id != sub.publication_id
                || sub.agent_id.is_some()
                || sub.trigger_id.is_some()
                || !sub.workflow_id.is_empty()
            {
                return Err(error("notification identifier invalid"));
            }
            vec![&sub.endpoint_id]
        }
    };
    for id in [
        &sub.subscription_id,
        &sub.source_id,
        &sub.owner_user_id,
        &sub.created_by_user_id,
        &sub.source_kernel_id,
        &sub.target_kernel_id,
        &sub.session_id,
        &sub.publication_id,
        &sub.endpoint_id,
        &sub.queue_id,
    ]
    .into_iter()
    .chain(target_ids)
    {
        if id.is_empty()
            || id.len() > 128
            || id.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(error("notification identifier invalid"));
        }
    }
    Ok(())
}
fn save_subscription(
    tx: &Transaction<'_>,
    sub: &mut WorkflowNotificationSubscription,
    feed: bool,
) -> Result<(), DaemonError> {
    validate_subscription(sub)?;
    let existing:Option<(String,String)>=tx.query_row("SELECT status,notification_json FROM app_automations WHERE source_kind='workflow_completion' AND owner_id=?1 AND installation_id=?2 AND json_extract(notification_json,'$.target_kernel_id')=?3 AND session_id=?4 AND publication_id=?5",params![sub.owner_user_id,sub.source_id,sub.target_kernel_id,sub.session_id,sub.publication_id],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(sql)?;
    let replaces_active = existing
        .as_ref()
        .is_some_and(|(status, _)| status == "active");
    if let Some((_, ref existing)) = existing {
        sub.subscription_id = decode::<WorkflowNotificationSubscription>(existing)?.subscription_id;
    }
    let count:i64=tx.query_row("SELECT count(*) FROM app_automations WHERE source_kind='workflow_completion' AND owner_id=?1 AND installation_id=?2 AND status='active'",params![sub.owner_user_id,sub.source_id],|r|r.get(0)).map_err(sql)?;
    let total:i64=tx.query_row("SELECT count(*) FROM app_automations WHERE owner_id=?1 AND source_kind='workflow_completion' AND status='active'",[&sub.owner_user_id],|r|r.get(0)).map_err(sql)?;
    if total >= 1024 && !replaces_active {
        return Err(error("workflow notification subscription limit"));
    }
    if count >= MAX_SUBSCRIPTIONS as i64 && !replaces_active {
        return Err(error("notification fanout limit"));
    }
    tx.execute("INSERT INTO app_automations(owner_id,installation_id,automation_id,revision,event_name,event_version,schema_digest,session_id,publication_id,endpoint_id,queue_id,status,source_kind,notification_json) VALUES(?1,?2,?3,1,'workflow_completion',1,'kernel',?4,?5,?6,?7,'active','workflow_completion',?8) ON CONFLICT(owner_id,installation_id,automation_id) DO UPDATE SET notification_json=excluded.notification_json,status='active'",params![sub.owner_user_id,sub.source_id,sub.subscription_id,sub.session_id,sub.publication_id,sub.endpoint_id,sub.queue_id,encode(sub)?]).map_err(sql)?;
    if count == 0 && feed {
        software_updates::progress::start(tx, sub)?;
    }
    // The latest attach owns the row: an owner attach unbinds, a granted one rebinds.
    tx.execute(
        "DELETE FROM workflow_notification_grants WHERE owner_id=?1 AND subscription_id=?2",
        params![sub.owner_user_id, sub.subscription_id],
    )
    .map_err(sql)?;
    subscription_settings::restore_in(tx, sub)
}
pub fn insert_receipt(
    tx: &Transaction<'_>,
    sub: &WorkflowNotificationSubscription,
    env: &WorkflowNotificationEnvelope,
    state: &str,
    now: u64,
) -> Result<(), DaemonError> {
    let bytes = encode_notification_envelope(&protect_envelope(env.clone())?)?;
    let (count,retained):(i64,i64)=tx.query_row("SELECT count(*),coalesce(sum(length(CAST(payload_json AS BLOB))),0) FROM app_outbox WHERE source_kind='workflow_completion' AND state IN ('accepted','retryable') AND owner_id=?1 AND installation_id=?2 AND automation_id=?3",params![sub.owner_user_id,env.source_id,sub.subscription_id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(sql)?;
    if count >= MAX_PENDING
        || retained + bytes.len() as i64
            > chariox_app_runtime::app_outbox::MAX_RETAINED_PAYLOAD_BYTES as i64
    {
        return Err(error("notification outbox full"));
    }
    insert_receipt_row(tx, sub, env, state, now)
}
// Round-1 migration preserves already accepted bytes under their original TTL.
// New admission always calls the bounded wrapper above.
pub fn insert_receipt_row(
    tx: &Transaction<'_>,
    sub: &WorkflowNotificationSubscription,
    env: &WorkflowNotificationEnvelope,
    state: &str,
    now: u64,
) -> Result<(), DaemonError> {
    let bytes = encode(env)?;
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(bytes.as_bytes()));
    let bytes = encode(&protect_envelope(env.clone())?)?;
    let receipt_id = receipt_id(sub, env)?;
    tx.execute("INSERT INTO app_outbox(owner_id,installation_id,receipt_id,automation_id,event_version,occurrence_id,occurred_at_ms,event_name,schema_digest,content_digest,automation_revision,accepted_generation,payload_json,accepted_at_ms,expires_at_ms,state,revision,attempts,next_attempt_at_ms,source_kind) VALUES (?1,?2,?3,?4,1,?5,?6,'workflow_completion','kernel',?7,1,0,?8,?6,?9,?10,1,0,0,'workflow_completion')",params![sub.owner_user_id,env.source_id,receipt_id,sub.subscription_id,env.occurrence_id,now as i64,digest,bytes,env.deadline_ms as i64,state]).map_err(sql)?;
    Ok(())
}
/// Admission and queue commit both require the exact subscription to be active.
pub fn require_attached(
    tx: &Transaction<'_>,
    sub: &WorkflowNotificationSubscription,
    source_id: &str,
) -> Result<(), DaemonError> {
    let current:Option<String>=tx.query_row("SELECT notification_json FROM app_automations WHERE source_kind='workflow_completion' AND automation_id=?1 AND owner_id=?2 AND installation_id=?3 AND status='active'",params![sub.subscription_id,sub.owner_user_id,source_id],|r|r.get(0)).optional().map_err(sql)?;
    let current: WorkflowNotificationSubscription = decode(
        current
            .as_deref()
            .ok_or_else(|| error("notification not attached"))?,
    )?;
    if current != *sub {
        return Err(error("notification subscription changed"));
    }
    Ok(())
}
fn accept(
    tx: &Transaction<'_>,
    sub: &WorkflowNotificationSubscription,
    env: &WorkflowNotificationEnvelope,
) -> Result<NotificationOutcome, DaemonError> {
    require_attached(tx, sub, &env.source_id)?;
    let bytes = encode_notification_envelope(env)?;
    let now = crate::session::unix_epoch_ms();
    if env.deadline_ms <= now {
        return Ok(NotificationOutcome::Ack(WorkflowNotificationAck::Expired));
    }
    // Occurrence deadlines are immutable: the fixed retention plus a clock-skew allowance.
    if env.deadline_ms > now.saturating_add(crate::local::NOTIFICATION_RETENTION_MS + 300_000)
        || env.ancestry.len() > 256
        || env.ancestry.iter().any(|id| id.len() > 512)
    {
        return Err(error("notification envelope invalid"));
    }
    let parked = subscription_settings::parked_reason(tx, &sub.subscription_id)?.is_some();
    let loops =
        loop_identity(sub).is_some_and(|identity| loop_lineage(&env.ancestry).contains(&identity));
    if !parked && loops {
        subscription_settings::loop_stopped_in(tx, sub, env, now)?;
        tx.execute("INSERT INTO workflow_notification_occurrences VALUES (?1,?2,'workflow_notification_loop_dropped') ON CONFLICT(source_id,occurrence_id) DO UPDATE SET diagnostic=excluded.diagnostic",params![env.source_id,env.occurrence_id]).map_err(sql)?;
        tx.execute("UPDATE app_outbox SET state='failed' WHERE source_kind='workflow_completion' AND automation_id=?1 AND occurrence_id=?2",params![sub.subscription_id,env.occurrence_id]).map_err(sql)?;
        return Ok(NotificationOutcome::Ack(
            WorkflowNotificationAck::LoopDropped,
        ));
    }
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(bytes.as_bytes()));
    let existing:Option<(String,String,Option<String>)>=tx.query_row("SELECT state,content_digest,payload_json FROM app_outbox WHERE source_kind='workflow_completion' AND owner_id=?1 AND installation_id=?2 AND automation_id=?3 AND occurrence_id=?4",params![sub.owner_user_id,env.source_id,sub.subscription_id,env.occurrence_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(sql)?;
    let retained = if let Some((state, stored, public_bytes)) = existing {
        // Admit the exact retained public representation, or the original replay
        // proof. Never normalize an incoming mutated raw replay before comparison.
        if stored != digest && public_bytes.as_deref() != Some(bytes.as_str()) {
            return Err(error("notification occurrence conflict"));
        }
        if state != "retryable" {
            return Ok(NotificationOutcome::Ack(WorkflowNotificationAck::Duplicate));
        }
        true
    } else {
        false
    };
    // An occurrence the subscriber does not want is settled here, so it wakes no one.
    let state = if parked {
        "delivered"
    } else {
        match subscription_settings::gate_in(tx, sub, env, now)? {
            subscription_settings::Gate::Deliver => {
                subscription_settings::delivered_in(tx, sub, env, now)?;
                "accepted"
            }
            subscription_settings::Gate::Skip => "delivered",
        }
    };
    if retained {
        tx.execute("UPDATE app_outbox SET state=?3,next_attempt_at_ms=0 WHERE source_kind='workflow_completion' AND automation_id=?1 AND occurrence_id=?2",params![sub.subscription_id,env.occurrence_id,state]).map_err(sql)?;
    } else {
        insert_receipt(tx, sub, env, state, now)?;
    }
    Ok(NotificationOutcome::Ack(WorkflowNotificationAck::Accepted))
}

pub fn receipt_id(
    sub: &WorkflowNotificationSubscription,
    env: &WorkflowNotificationEnvelope,
) -> Result<String, DaemonError> {
    use sha2::{Digest, Sha256};
    Ok(format!(
        "wf_receipt_{:x}",
        Sha256::digest(
            encode(&(
                sub.subscription_id.as_str(),
                env.source_id.as_str(),
                env.occurrence_id.as_str()
            ))?
            .as_bytes()
        )
    ))
}

impl DurableKernelStateStore {
    pub fn agent_notification_ancestry(
        &self,
        session: &str,
        prompt: &str,
    ) -> Result<Option<Vec<String>>, DaemonError> {
        let db = self.lock_connection("workflow.notifications.ancestry")?;
        let mut query = db.prepare(
            "SELECT CASE source_kind WHEN 'workflow_completion' THEN json_extract(invocation_json,'$.ancestry') ELSE '[]' END FROM app_outbox WHERE source_kind IN ('workflow_completion','app_event') AND queued_session_id=?1 AND (queued_prompt_id=?2 OR json_extract(invocation_json,'$.steered_into_prompt_id')=?2)",
        ).map_err(sql)?;
        let rows = query
            .query_map(params![session, prompt], |row| {
                row.get::<_, Option<String>>(0)
            })
            .map_err(sql)?;
        // A turn that joined several occurrences carries the longest of their lineages: the
        // agent's start begins a new loop segment, so only the count toward the bound remains.
        let mut longest: Option<Vec<String>> = None;
        for row in rows {
            if let Some(value) = row.map_err(sql)? {
                let ancestry = decode::<Vec<String>>(&value)?;
                if longest
                    .as_ref()
                    .is_none_or(|kept| kept.len() < ancestry.len())
                {
                    longest = Some(ancestry);
                }
            }
        }
        Ok(longest)
    }

    /// Row 599: the subscriptions of `agent` in `room` that carry a notification of `run`'s end
    /// not yet admitted as its prompt: the occurrence is in transit, neither paused nor parked.
    pub fn agent_run_end_notifications_in_transit(
        &self,
        room: &str,
        agent: &str,
        run: &str,
    ) -> Result<Vec<String>, DaemonError> {
        let db = self.lock_connection("workflow.notifications.run_end_in_transit")?;
        run_end_wake::in_transit(&db, room, agent, run, crate::session::unix_epoch_ms())
            .map_err(sql)
    }

    /// Row 599: true when the notification of `receipt_id` may wake its agent; false when the
    /// start's receipt of the same run end already did, and the occurrence is now delivered.
    pub fn claim_run_end_wake_for_notification(
        &self,
        receipt_id: &str,
    ) -> Result<bool, DaemonError> {
        self.run_end_wake(NotificationOperation::ClaimRunEndWake {
            receipt_id: receipt_id.into(),
            now: crate::session::unix_epoch_ms(),
        })
    }

    pub fn release_run_end_wake_for_notification(
        &self,
        receipt_id: &str,
    ) -> Result<(), DaemonError> {
        self.notify(NotificationOperation::ReleaseRunEndWake {
            receipt_id: receipt_id.into(),
        })
        .map(drop)
    }

    /// Row 599: true when the start's receipt of `run`'s end may be written for `agent` now.
    pub fn claim_run_end_wake_for_receipt(
        &self,
        room: &str,
        agent: &str,
        run: &str,
    ) -> Result<bool, DaemonError> {
        self.run_end_wake(NotificationOperation::ClaimRunEndReceipt {
            room: room.into(),
            agent: agent.into(),
            run: run.into(),
            now: crate::session::unix_epoch_ms(),
        })
    }

    fn run_end_wake(&self, operation: NotificationOperation) -> Result<bool, DaemonError> {
        match self.notify(operation)? {
            NotificationOutcome::RunEndWake(held) => Ok(held),
            _ => Err(error("unexpected run end wake result")),
        }
    }

    /// The prompt already admitted for a receipt that is still waiting for settlement.
    pub fn admitted_agent_notification_prompt(
        &self,
        receipt_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let db = self.lock_connection("workflow.notifications.admitted")?;
        db.query_row(
            "SELECT queued_prompt_id FROM app_outbox WHERE receipt_id=?1
               AND source_kind IN ('workflow_completion','app_event')
               AND state IN ('accepted','retryable')",
            [receipt_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
        .map_err(sql)
    }

    pub fn reserve_agent_notification_lineage(
        &self,
        receipt_id: &str,
        operation_id: &str,
    ) -> Result<(), DaemonError> {
        match self.notify(NotificationOperation::ReserveAgentLineage {
            receipt_id: receipt_id.into(),
            operation_id: operation_id.into(),
        })? {
            NotificationOutcome::LineageReserved => Ok(()),
            _ => Err(error("unexpected notification lineage result")),
        }
    }

    pub fn bind_agent_notification_steer(
        &self,
        session: &str,
        notification_prompt: &str,
        active_prompt: &str,
    ) -> Result<(), DaemonError> {
        match self.notify(NotificationOperation::BindAgentSteer {
            session: session.into(),
            notification_prompt: notification_prompt.into(),
            active_prompt: active_prompt.into(),
        })? {
            NotificationOutcome::SteerBound => Ok(()),
            _ => Err(error("unexpected notification steer result")),
        }
    }
}
