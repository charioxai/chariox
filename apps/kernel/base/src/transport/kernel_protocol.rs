// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::WorkspaceLiveSyncMode;
use crate::error::DaemonError;
use crate::local::{
    LocalDaemonRequest, OfflineMachineRecord, PasskeyPrompt, RelayStatus, RemoteMachineRecord,
    RoomListLaunchTarget, RoomListSessionSummary, RoomListSnapshot, WorkflowDesignOpForwarded,
};
use crate::provider::{OpenCodeProviderCatalog, PublicProviderRun};
use crate::runtime::projection::{AgentRuntimeActivity, SessionSnapshotProjection};
use crate::session::{RuntimeInteraction, RuntimeSession, WorkflowRun};
use crate::slice::SliceRecord;
use crate::terminal::{RuntimeNoticeRecord, TerminalOutputRecord};

pub const ROOM_LIST_SUBSCRIPTION_SCOPE: &str = "room_list";
pub const ROOM_LIST_SENTINEL_ID: &str = "__room_list__";
pub const MAX_TERMINAL_OUTPUT_EVENT_JSON_BYTES: usize = 128 * 1024;
/// Row 2994: keep every `RoomListRowsChanged` event inside `kernel.event_envelope_bytes` (16 KiB),
/// leaving headroom for the outer IPC/relay event envelope.
pub const ROOM_LIST_ROWS_EVENT_MAX_BYTES: usize = 16 * 1024 - 384;

/// Import clients reuse a paired key. Authenticate the exact encrypted request
/// nonce inside the reply, rather than trusting the relay's outer request ID.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserImportRelayResponse {
    pub request_nonce: String,
    pub response: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing KernelIncomingFrame typed actor payload layout"
)]
pub enum KernelIncomingFrame {
    Request {
        request_id: String,
        #[serde(default)]
        command_id: Option<String>,
        #[serde(default)]
        causation_id: Option<String>,
        #[serde(default)]
        correlation_id: Option<String>,
        /// Protocol 568: forward this request through the kernel gateway. One name, a list of
        /// names or `"all"`: the last two answer with one entry per kernel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kernel: Option<crate::local::KernelTarget>,
        request: LocalDaemonRequest,
    },
    Subscribe {
        request_id: String,
        session_id: String,
        attachment_id: String,
        #[serde(default)]
        subscription_scope: Option<String>,
        #[serde(default)]
        resume_from_event_id: Option<u64>,
        /// Protocol 596: how often the subscription's `heartbeat` arrives; at least
        /// `MIN_SUBSCRIPTION_HEARTBEAT_MS`. Left out, the default interval applies.
        #[serde(default)]
        heartbeat_interval_ms: Option<u64>,
        /// Protocol 568: subscribe on this machine through the gateway.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kernel: Option<String>,
    },
    Unsubscribe {
        request_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelTransportError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KernelOutgoingFrame {
    Response {
        request_id: String,
        /// Protocol 568: the kernel that answered a forwarded request, so a
        /// client can tell a forwarded answer from a local one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kernel: Option<String>,
        response: Box<Option<Value>>,
        error: Option<KernelTransportError>,
    },
    Event {
        event_id: u64,
        /// Protocol 568: the kernel whose subscription produced this event; its
        /// `event_id` counts on that machine's stream. Absent for this kernel's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kernel: Option<String>,
        event: Box<KernelEvent>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum KernelEvent {
    KernelBrowserFrame {
        subscription_id: String,
        frame: Value,
    },
    SkillsChanged {
        session_id: String,
        change: crate::skill::v2::SkillCatalogEvent,
    },
    TerminalOutput {
        records: Vec<TerminalOutputRecord>,
    },
    RuntimeNotices {
        notices: Vec<RuntimeNoticeRecord>,
    },
    AssistantMessageCompleted {
        session_id: String,
        provider_run_id: String,
        agent_id: Option<String>,
        recipient_attachment_ids: Vec<String>,
        message_id: String,
        completed_at_ms: u64,
    },
    /// Protocol 596: the agent's latest turn changed. `turn` is what
    /// `GetSessionHistoryOutline` answers for that turn at `history_revision`.
    AgentTurnChanged {
        session_id: String,
        agent_id: String,
        history_revision: u64,
        turn: Box<crate::local::SessionHistoryOutlineTurn>,
    },
    /// Protocol 596: a row `ListHomeExtensionAudit` returns for the agent was appended. The row is
    /// `audit_event`: `event` is the tag of every kernel event.
    HomeExtensionAuditAppended {
        session_id: String,
        agent_id: String,
        audit_event: Box<crate::durable_state::DurableStateEvent>,
    },
    /// Protocol 596: audit rows were lost. Re-read `ListHomeExtensionAudit` for the watched agents
    /// once, replacing their lists; appends after this signal continue normally.
    HomeExtensionAuditLagged {
        session_id: String,
    },
    RoomWorkflowsChanged {
        inventory: crate::runtime::projection::RoomWorkflowInventory,
    },
    SessionJobsChanged {
        session_id: String,
        jobs: Vec<crate::local::JobView>,
    },
    SessionProcessesChanged {
        session_id: String,
        processes: Vec<crate::runtime::process_resources::SessionProcess>,
    },
    SessionSnapshot {
        room_workflows: crate::runtime::projection::RoomWorkflowInventory,
        session: Box<RuntimeSession>,
        provider_run: Box<Option<PublicProviderRun>>,
        #[allow(
            clippy::box_collection,
            reason = "Keeps the protocol enum payload bounded independently of map header size"
        )]
        agent_activity: Box<BTreeMap<String, AgentRuntimeActivity>>,
        #[serde(default)]
        agent_activity_revision: u64,
    },
    /// Local 1023 (row 816): `agent_work_updated {work}`.
    #[serde(rename = "agent_work_updated")]
    AgentTaskUpdated {
        session_id: String,
        #[serde(
            rename = "work",
            with = "crate::durable_state::agent_lifecycle::work_one"
        )]
        task: Box<crate::durable_state::agent_lifecycle::AgentTaskExecution>,
    },
    AgentActivityChanged {
        session_id: String,
        #[allow(
            clippy::box_collection,
            reason = "Keeps the protocol enum payload bounded independently of map header size"
        )]
        agent_activity: Box<BTreeMap<String, AgentRuntimeActivity>>,
        #[serde(default)]
        agent_activity_revision: u64,
    },
    /// The sub-agent tree below `root` changed: read `ListDescendants` again.
    AgentTreeChanged {
        session_id: String,
        root: String,
        rev: u64,
    },
    ProviderRunChanged {
        session_id: String,
        provider_run: Option<Box<PublicProviderRun>>,
    },
    SessionMetadataChanged {
        session_id: String,
        metadata: SessionMetadataPatch,
    },
    RuntimeInteractionsChanged {
        session_id: String,
        active_interactions: Vec<RuntimeInteraction>,
        machine_approval_receipts: Vec<crate::session::MachineApprovalReceipt>,
    },
    SessionUnavailable {
        session_id: String,
        message: String,
    },
    RelayStatusChanged {
        status: RelayStatus,
    },
    RemoteMachinesChanged {
        machines: Vec<RemoteMachineRecord>,
        offline_machines: Vec<OfflineMachineRecord>,
        /// As `RemoteMachineInventory::directory`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
    },
    RoomListChanged {
        inventory_version: String,
    },
    /// Protocol 1006: one watched resource of a `kernel_resources` subscription.
    KernelResourceChanged {
        resource: String,
        params: Value,
        revision: String,
        body: KernelResourceChange,
    },
    /// Protocol 1040: one spoken line from the owner's calls projection.
    CallTranscript {
        call_id: String,
        line: crate::local::CallTranscriptLine,
    },
    /// Protocol 1025: one agent call for one UI surface, sent on that surface's `ui_surface` subscription only.
    UiActionRequested {
        surface_id: String,
        call_id: String,
        agent: crate::local::UiActionAgent,
        action: String,
        input: Value,
        /// How long the kernel waits for the answer from this push.
        deadline_ms: u64,
    },
    /// Protocol 1025: the kernel gave up a call (`CANCELLED` on the agent's Stop, `deadline`); it must not run.
    UiActionCancelled {
        surface_id: String,
        call_id: String,
        code: String,
    },
    RoomListRowsChanged {
        #[serde(default)]
        sessions_total: usize,
        #[serde(default)]
        sessions_next_cursor: Option<String>,
        inventory_version: String,
        structural_version: String,
        activity_revision: String,
        schema_version: u32,
        generated_at_ms: u64,
        launch_target: Option<RoomListLaunchTarget>,
        projects: Vec<crate::local::RoomListProjectSummary>,
        removed_project_ids: Vec<String>,
        sessions: Vec<RoomListSessionSummary>,
        removed_session_ids: Vec<String>,
        /// Row 1134: assistants that appeared or changed, and those gone (`docs/ASSISTANTS.md`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        assistants: Vec<crate::local::AssistantView>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removed_assistant_ids: Vec<String>,
        /// Row 2739: newest time the person cleared their default assistant on this machine.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assistant_default_cleared_at_ms: Option<u64>,
    },
    ClientCatalogChanged {
        revision: u64,
    },
    /// Local 1037 / relay peer 463 (row 989): the owner's provider CLI install rows changed
    /// (a release check or a skip). Only the kernel owner's subscriptions carry it.
    ComponentUpdatesChanged {
        entries: Vec<crate::local::ComponentUpdateEntry>,
    },
    ProviderCatalogChanged {
        generated_at_ms: u64,
        catalog: OpenCodeProviderCatalog,
    },
    SlicesChanged {
        generated_at_ms: u64,
        slices: Vec<SliceRecord>,
    },
    WorkflowDesignOp {
        design_op: WorkflowDesignOpForwarded,
    },
    WorkflowRunUpdated {
        session_id: String,
        workflow_run: Box<WorkflowRun>,
    },
    Heartbeat {
        session_id: String,
    },
    /// Protocol 1011: the kernel's task for this subscription ended while the connection stayed up. A viewer
    /// that watches the lane's shared `heartbeat` cannot see one subscription stop, so it subscribes again.
    /// Never replayed: a resumed subscription must not recover itself from an end it already recovered from.
    SubscriptionEnded {
        session_id: String,
    },
    TransportResumed {
        session_id: String,
        resumed_from_event_id: Option<u64>,
    },
    ReplayGap {
        session_id: String,
        requested_from_event_id: u64,
        first_retained_event_id: Option<u64>,
        latest_event_id: Option<u64>,
        message: String,
    },
    /// Protocol 403: every passkey prompt now pending for this terminal's
    /// user, on every subscription of a connection that may submit a passkey.
    /// Sent when the subscription starts and whenever the set changes; a
    /// prompt that leaves the set was answered or expired, so its popup
    /// closes. Never replayed: each subscription sends the current set.
    PasskeyPromptsChanged {
        prompts: Vec<PasskeyPrompt>,
        kernel_now_ms: u64,
        closed: Vec<crate::local::PasskeyPromptClosure>,
    },
}

impl KernelEvent {
    /// Row 2000: the event as an agent's connection gets it, without the key of any address.
    pub fn for_agent(mut self) -> Self {
        if let Self::SessionSnapshot { session, .. } = &mut self {
            session.forget_address_keys();
        }
        self
    }
}

/// The session metadata a `session_metadata_changed` event carries; a change of anything else
/// (last use, last prompt time) sends no event of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetadataPatch {
    pub alias: Option<String>,
    pub hidden: bool,
    pub focused_agent_id: Option<String>,
    pub workspace_live_sync_mode: Option<WorkspaceLiveSyncMode>,
}

impl SessionMetadataPatch {
    fn from_session(session: &RuntimeSession) -> Self {
        Self {
            alias: session.alias().map(str::to_string),
            hidden: session.is_hidden(),
            focused_agent_id: session.focused_agent_id().map(str::to_string),
            workspace_live_sync_mode: session.workspace_live_sync_mode(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KernelSubscriptionScope {
    Session,
    RoomList,
    KernelResources,
}

/// Protocol 1006: how a watched resource differs from the copy the client holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelResourceChange {
    Unchanged {},
    Snapshot { data: Value },
}

pub const MIN_SUBSCRIPTION_HEARTBEAT_MS: u64 = 500;
pub const INVALID_HEARTBEAT_INTERVAL_CODE: &str = "invalid_heartbeat_interval";

/// The interval a subscription asked for, or `default` when it did not ask.
pub fn requested_heartbeat_interval(
    requested_ms: Option<u64>,
    default: std::time::Duration,
) -> Result<std::time::Duration, KernelTransportError> {
    match requested_ms {
        None => Ok(default),
        Some(ms) if ms >= MIN_SUBSCRIPTION_HEARTBEAT_MS => Ok(std::time::Duration::from_millis(ms)),
        Some(ms) => Err(KernelTransportError {
            code: INVALID_HEARTBEAT_INTERVAL_CODE.to_string(),
            message: format!(
                "heartbeat_interval_ms {ms} is below the minimum of {MIN_SUBSCRIPTION_HEARTBEAT_MS}; leave it out for the default of {} ms",
                default.as_millis()
            ),
            retryable: false,
        }),
    }
}

pub fn kernel_subscription_scope(scope: Option<&str>) -> KernelSubscriptionScope {
    if scope == Some(ROOM_LIST_SUBSCRIPTION_SCOPE) {
        KernelSubscriptionScope::RoomList
    } else if scope == Some(crate::boundary_constants::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE) {
        KernelSubscriptionScope::KernelResources
    } else {
        KernelSubscriptionScope::Session
    }
}

pub fn kernel_event_trace_payload(event_id: u64, event: &KernelEvent) -> Value {
    match event {
        KernelEvent::TerminalOutput { records } => serde_json::json!({
            "event_id": event_id,
            "event": "terminal_output",
            "record_count": records.len(),
            "records": records.iter().map(|record| {
                serde_json::json!({
                    "kind": &record.kind,
                    "provider_run_id": &record.provider_run_id,
                    "agent_id": &record.agent_id,
                    "merge_key": &record.merge_key,
                    "byte_len": record.bytes.len(),
                })
            }).collect::<Vec<_>>(),
        }),
        KernelEvent::RoomWorkflowsChanged { inventory } => {
            serde_json::json!({"event_id": event_id, "event": "room_workflows_changed", "inventory": inventory})
        }
        KernelEvent::SessionSnapshot {
            room_workflows,
            session,
            provider_run,
            agent_activity,
            agent_activity_revision,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "session_snapshot",
            "room_workflows": room_workflows,
            "active_prompt": session.active_prompt().map(|prompt| serde_json::json!({
                "id": prompt.id(),
                "status": prompt.status(),
                "target_agent_id": prompt.target_agent_id(),
                "workflow_run_id": prompt.workflow_run_id(),
                "workflow_node_run_id": prompt.workflow_node_run_id(),
            })),
            "active_provider_run_id": session.active_provider_run_id(),
            "provider_run_id": provider_run.as_ref().as_ref().map(|run| run.id()),
            "agent_activity": agent_activity,
            "agent_activity_revision": agent_activity_revision,
        }),
        KernelEvent::AgentTurnChanged {
            session_id,
            agent_id,
            history_revision,
            turn,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "agent_turn_changed",
            "session_id": session_id,
            "agent_id": agent_id,
            "history_revision": history_revision,
            "turn_id": turn.turn_id,
            "lifecycle": turn.lifecycle,
        }),
        KernelEvent::HomeExtensionAuditAppended {
            session_id,
            agent_id,
            audit_event: audit,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "home_extension_audit_appended",
            "session_id": session_id,
            "agent_id": agent_id,
            "kind": audit.kind,
            "sequence": audit.sequence,
        }),
        KernelEvent::HomeExtensionAuditLagged { session_id } => serde_json::json!({
            "event_id": event_id,
            "event": "home_extension_audit_lagged",
            "session_id": session_id,
        }),
        KernelEvent::AgentTaskUpdated { session_id, task } => serde_json::json!({
            "event_id": event_id, "event": "agent_work_updated", "session_id": session_id,
            "work_id": task.task_id, "revision": task.revision,
            "state": crate::durable_state::agent_lifecycle::work_state(&task.state),
        }),
        KernelEvent::AgentActivityChanged {
            session_id,
            agent_activity,
            agent_activity_revision,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "agent_activity_changed",
            "session_id": session_id,
            "agent_activity": agent_activity,
            "agent_activity_revision": agent_activity_revision,
        }),
        KernelEvent::AgentTreeChanged {
            session_id,
            root,
            rev,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "agent_tree_changed",
            "session_id": session_id,
            "root": root,
            "rev": rev,
        }),
        KernelEvent::ProviderRunChanged {
            session_id,
            provider_run,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "provider_run_changed",
            "session_id": session_id,
            "provider_run_id": provider_run.as_ref().map(|run| run.id()),
            "agent_id": provider_run.as_ref().and_then(|run| run.agent_instance_id()),
            "state": provider_run.as_ref().map(|run| run.state()),
        }),
        KernelEvent::SessionMetadataChanged {
            session_id,
            metadata,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "session_metadata_changed",
            "session_id": session_id,
            "alias": metadata.alias,
            "focused_agent_id": metadata.focused_agent_id,
            "hidden": metadata.hidden,
            "workspace_live_sync_mode": metadata.workspace_live_sync_mode,
        }),
        KernelEvent::RuntimeInteractionsChanged {
            session_id,
            active_interactions,
            ..
        } => serde_json::json!({
            "event_id": event_id,
            "event": "runtime_interactions_changed",
            "session_id": session_id,
            "active_interaction_count": active_interactions.len(),
            "agent_ids": active_interactions.iter().map(|interaction| interaction.agent_id()).collect::<Vec<_>>(),
        }),
        KernelEvent::AssistantMessageCompleted {
            session_id,
            provider_run_id,
            agent_id,
            message_id,
            completed_at_ms,
            ..
        } => serde_json::json!({
            "event_id": event_id,
            "event": "assistant_message_completed",
            "session_id": session_id,
            "provider_run_id": provider_run_id,
            "agent_id": agent_id,
            "message_id": message_id,
            "completed_at_ms": completed_at_ms,
        }),
        KernelEvent::RuntimeNotices { notices } => serde_json::json!({
            "event_id": event_id,
            "event": "runtime_notices",
            "notice_count": notices.len(),
            "notices": notices.iter().map(|notice| {
                serde_json::json!({
                    "provider_run_id": &notice.provider_run_id,
                    "agent_id": &notice.agent_id,
                    "message_len": notice.message.len(),
                })
            }).collect::<Vec<_>>(),
        }),
        KernelEvent::ClientCatalogChanged { revision } => {
            serde_json::json!({ "event_id": event_id, "event": "client_catalog_changed", "revision": revision })
        }
        KernelEvent::ComponentUpdatesChanged { entries } => serde_json::json!({
            "event_id": event_id,
            "event": "component_updates_changed",
            "entry_count": entries.len(),
        }),
        KernelEvent::SkillsChanged { session_id, .. } => serde_json::json!({
            "event_id": event_id, "event": "skills_changed", "session_id": session_id,
        }),
        KernelEvent::ProviderCatalogChanged {
            generated_at_ms,
            catalog,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "provider_catalog_changed",
            "generated_at_ms": generated_at_ms,
            "provider_count": catalog.all.len(),
            "connected_provider_count": catalog.connected.len(),
        }),
        KernelEvent::SlicesChanged {
            generated_at_ms,
            slices,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "slices_changed",
            "generated_at_ms": generated_at_ms,
            "slice_count": slices.len(),
        }),
        KernelEvent::WorkflowRunUpdated {
            session_id,
            workflow_run,
        } => serde_json::json!({
            "event_id": event_id,
            "event": "workflow_run_updated",
            "session_id": session_id,
            "workflow_run_id": workflow_run.id(),
            "workflow_id": workflow_run.workflow_id(),
            "status": workflow_run.status(),
            "active_node_run_id": workflow_run.active_node_run_id(),
        }),
        KernelEvent::PasskeyPromptsChanged { prompts, .. } => serde_json::json!({
            "event_id": event_id,
            "event": "passkey_prompts_changed",
            "prompt_count": prompts.len(),
        }),
        other => serde_json::json!({
            "event_id": event_id,
            "event": kernel_event_name(other),
        }),
    }
}

pub fn room_list_rows_changed_event(
    snapshot: RoomListSnapshot,
    previous_snapshot: Option<&RoomListSnapshot>,
) -> Option<KernelEvent> {
    if previous_snapshot.is_some_and(|previous| {
        previous.schema_version == snapshot.schema_version
            && previous.launch_target == snapshot.launch_target
            && previous.projects == snapshot.projects
            && previous.sessions == snapshot.sessions
            && previous.sessions_total == snapshot.sessions_total
            && previous.sessions_next_cursor == snapshot.sessions_next_cursor
            && previous.assistants == snapshot.assistants
            && previous.assistant_default_cleared_at_ms == snapshot.assistant_default_cleared_at_ms
    }) {
        return None;
    }
    let previous_assistants = previous_snapshot
        .map(|previous| {
            previous
                .assistants
                .iter()
                .map(|assistant| (assistant.assistant_id.as_str(), assistant))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let assistants = snapshot
        .assistants
        .iter()
        .filter(|assistant| {
            previous_assistants
                .get(assistant.assistant_id.as_str())
                .copied()
                != Some(*assistant)
        })
        .cloned()
        .collect::<Vec<_>>();
    let current_assistant_ids = snapshot
        .assistants
        .iter()
        .map(|assistant| assistant.assistant_id.as_str())
        .collect::<BTreeSet<_>>();
    let removed_assistant_ids = previous_snapshot
        .map(|previous| {
            previous
                .assistants
                .iter()
                .filter(|assistant| {
                    !current_assistant_ids.contains(assistant.assistant_id.as_str())
                })
                .map(|assistant| assistant.assistant_id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let previous_sessions = previous_snapshot
        .map(|previous| {
            previous
                .sessions
                .iter()
                .map(|session| (session.id.as_str(), session))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let previous_projects = previous_snapshot
        .map(|previous| {
            previous
                .projects
                .iter()
                .map(|project| (project.id.as_str(), project))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let current_project_ids = snapshot
        .projects
        .iter()
        .map(|project| project.id.as_str())
        .collect::<BTreeSet<_>>();
    let projects = snapshot
        .projects
        .iter()
        .filter(|project| previous_projects.get(project.id.as_str()).copied() != Some(*project))
        .cloned()
        .collect::<Vec<_>>();
    let removed_project_ids = previous_snapshot
        .map(|previous| {
            previous
                .projects
                .iter()
                .filter(|project| !current_project_ids.contains(project.id.as_str()))
                .map(|project| project.id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let current_session_ids = snapshot
        .sessions
        .iter()
        .map(|session| session.id.as_str())
        .collect::<BTreeSet<_>>();
    let sessions = snapshot
        .sessions
        .iter()
        .filter(|session| previous_sessions.get(session.id.as_str()).copied() != Some(*session))
        .cloned()
        .collect::<Vec<_>>();
    let removed_session_ids = previous_snapshot
        .map(|previous| {
            previous
                .sessions
                .iter()
                .filter(|session| !current_session_ids.contains(session.id.as_str()))
                .map(|session| session.id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(KernelEvent::RoomListRowsChanged {
        sessions_total: snapshot.sessions_total,
        sessions_next_cursor: snapshot.sessions_next_cursor,
        inventory_version: snapshot.inventory_version,
        structural_version: snapshot.structural_version,
        activity_revision: snapshot.activity_revision,
        schema_version: snapshot.schema_version,
        generated_at_ms: snapshot.generated_at_ms,
        launch_target: snapshot.launch_target,
        projects,
        removed_project_ids,
        sessions,
        removed_session_ids,
        assistants,
        removed_assistant_ids,
        assistant_default_cleared_at_ms: snapshot.assistant_default_cleared_at_ms,
    })
}

struct RowsChunkBuilder {
    template: KernelEvent,
    base_bytes: usize,
    current: KernelEvent,
    current_bytes: usize,
    current_items: usize,
    out: Vec<KernelEvent>,
}

impl RowsChunkBuilder {
    fn new(template: KernelEvent) -> Self {
        // Reserve 64 bytes for optional vectors skipped when empty (`assistants`, `removed_assistant_ids`).
        let base_bytes = serde_json::to_vec(&template)
            .map(|bytes| bytes.len())
            .unwrap_or(0)
            .saturating_add(64);
        let current = template.clone();
        Self {
            template,
            base_bytes,
            current,
            current_bytes: base_bytes,
            current_items: 0,
            out: Vec::new(),
        }
    }

    fn fits_alone(&self, item_bytes: usize) -> bool {
        self.base_bytes.saturating_add(item_bytes) <= ROOM_LIST_ROWS_EVENT_MAX_BYTES
    }

    fn prepare(&mut self, item_bytes: usize) {
        if self.current_items > 0
            && self.current_bytes.saturating_add(item_bytes) > ROOM_LIST_ROWS_EVENT_MAX_BYTES
        {
            self.flush();
        }
        self.current_bytes = self.current_bytes.saturating_add(item_bytes);
        self.current_items += 1;
    }

    fn flush(&mut self) {
        if self.current_items > 0 {
            let finished = std::mem::replace(&mut self.current, self.template.clone());
            self.out.push(finished);
            self.current_bytes = self.base_bytes;
            self.current_items = 0;
        }
    }

    fn finish(mut self) -> Vec<KernelEvent> {
        self.flush();
        if self.out.is_empty() {
            self.out.push(self.current);
        }
        self.out
    }
}

fn chunk_room_list_rows_changed(event: KernelEvent) -> Vec<KernelEvent> {
    let KernelEvent::RoomListRowsChanged {
        sessions_total,
        sessions_next_cursor,
        inventory_version,
        structural_version,
        activity_revision,
        schema_version,
        generated_at_ms,
        launch_target,
        projects,
        removed_project_ids,
        sessions,
        removed_session_ids,
        assistants,
        removed_assistant_ids,
        assistant_default_cleared_at_ms,
    } = event
    else {
        return vec![event];
    };

    let template = KernelEvent::RoomListRowsChanged {
        sessions_total,
        sessions_next_cursor,
        inventory_version,
        structural_version,
        activity_revision,
        schema_version,
        generated_at_ms,
        launch_target,
        projects: Vec::new(),
        removed_project_ids: Vec::new(),
        sessions: Vec::new(),
        removed_session_ids: Vec::new(),
        assistants: Vec::new(),
        removed_assistant_ids: Vec::new(),
        assistant_default_cleared_at_ms,
    };
    let mut builder = RowsChunkBuilder::new(template);
    let fallback =
        |inventory_version: String| vec![KernelEvent::RoomListChanged { inventory_version }];

    for id in removed_session_ids {
        let item_bytes = serde_json::to_vec(&id).map(|b| b.len() + 1).unwrap_or(0);
        if !builder.fits_alone(item_bytes) {
            return fallback(inventory_version_for_fallback(&builder.template));
        }
        builder.prepare(item_bytes);
        if let KernelEvent::RoomListRowsChanged {
            removed_session_ids,
            ..
        } = &mut builder.current
        {
            removed_session_ids.push(id);
        }
    }
    for id in removed_project_ids {
        let item_bytes = serde_json::to_vec(&id).map(|b| b.len() + 1).unwrap_or(0);
        if !builder.fits_alone(item_bytes) {
            return fallback(inventory_version_for_fallback(&builder.template));
        }
        builder.prepare(item_bytes);
        if let KernelEvent::RoomListRowsChanged {
            removed_project_ids,
            ..
        } = &mut builder.current
        {
            removed_project_ids.push(id);
        }
    }
    for id in removed_assistant_ids {
        let item_bytes = serde_json::to_vec(&id).map(|b| b.len() + 1).unwrap_or(0);
        if !builder.fits_alone(item_bytes) {
            return fallback(inventory_version_for_fallback(&builder.template));
        }
        builder.prepare(item_bytes);
        if let KernelEvent::RoomListRowsChanged {
            removed_assistant_ids,
            ..
        } = &mut builder.current
        {
            removed_assistant_ids.push(id);
        }
    }
    for project in projects {
        let item_bytes = serde_json::to_vec(&project)
            .map(|b| b.len() + 1)
            .unwrap_or(0);
        if !builder.fits_alone(item_bytes) {
            return fallback(inventory_version_for_fallback(&builder.template));
        }
        builder.prepare(item_bytes);
        if let KernelEvent::RoomListRowsChanged { projects, .. } = &mut builder.current {
            projects.push(project);
        }
    }
    for assistant in assistants {
        let item_bytes = serde_json::to_vec(&assistant)
            .map(|b| b.len() + 1)
            .unwrap_or(0);
        if !builder.fits_alone(item_bytes) {
            return fallback(inventory_version_for_fallback(&builder.template));
        }
        builder.prepare(item_bytes);
        if let KernelEvent::RoomListRowsChanged { assistants, .. } = &mut builder.current {
            assistants.push(assistant);
        }
    }
    for session in sessions {
        let item_bytes = serde_json::to_vec(&session)
            .map(|b| b.len() + 1)
            .unwrap_or(0);
        if !builder.fits_alone(item_bytes) {
            return fallback(inventory_version_for_fallback(&builder.template));
        }
        builder.prepare(item_bytes);
        if let KernelEvent::RoomListRowsChanged { sessions, .. } = &mut builder.current {
            sessions.push(session);
        }
    }

    builder.finish()
}

fn inventory_version_for_fallback(event: &KernelEvent) -> String {
    match event {
        KernelEvent::RoomListRowsChanged {
            inventory_version, ..
        } => inventory_version.clone(),
        _ => String::new(),
    }
}

/// Row 2994: project Room-list row updates within `ROOM_LIST_ROWS_EVENT_MAX_BYTES`.
/// On an initial subscription whose full catalog exceeds one event, omit the oversized baseline
/// rows event (`RoomListChanged` still fires and clients page via `GetRoomListSnapshot` +
/// `ListRoomListSessions`), while retaining the full baseline for exact subsequent deltas.
/// Large live deltas are split into bounded `RoomListRowsChanged` chunks.
pub fn room_list_rows_changed_events(
    snapshot: RoomListSnapshot,
    previous_snapshot: Option<&RoomListSnapshot>,
) -> Vec<KernelEvent> {
    let Some(event) = room_list_rows_changed_event(snapshot, previous_snapshot) else {
        return Vec::new();
    };
    let encoded_len = serde_json::to_vec(&event)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX);
    if encoded_len <= ROOM_LIST_ROWS_EVENT_MAX_BYTES {
        return vec![event];
    }
    if previous_snapshot.is_none() {
        return Vec::new();
    }
    chunk_room_list_rows_changed(event)
}

pub fn room_list_changed_event(
    snapshot: &RoomListSnapshot,
    previous_snapshot: Option<&RoomListSnapshot>,
) -> Option<KernelEvent> {
    let requires_full_refresh = previous_snapshot.is_none_or(|previous| {
        previous.external_provider_sessions != snapshot.external_provider_sessions
            || previous.external_provider_sessions_has_more
                != snapshot.external_provider_sessions_has_more
            || previous.external_provider_sessions_next_cursor
                != snapshot.external_provider_sessions_next_cursor
            || previous.relay_status != snapshot.relay_status
            || previous.remote_machines != snapshot.remote_machines
            || previous.remote_kernels != snapshot.remote_kernels
            || previous.terminals != snapshot.terminals
            || previous.provider_accounts != snapshot.provider_accounts
            || previous.git_credentials != snapshot.git_credentials
    });
    requires_full_refresh.then(|| KernelEvent::RoomListChanged {
        inventory_version: snapshot.inventory_version.clone(),
    })
}

#[derive(Default)]
pub struct RoomListEventProjection {
    previous_snapshot: Option<RoomListSnapshot>,
}

impl RoomListEventProjection {
    pub fn project(&mut self, snapshot: RoomListSnapshot) -> Vec<KernelEvent> {
        let inventory_event = room_list_changed_event(&snapshot, self.previous_snapshot.as_ref());
        let mut events =
            room_list_rows_changed_events(snapshot.clone(), self.previous_snapshot.as_ref());
        self.previous_snapshot = Some(snapshot);
        if !events
            .iter()
            .any(|event| matches!(event, KernelEvent::RoomListChanged { .. }))
        {
            events.extend(inventory_event);
        }
        events
    }
}

pub fn agent_activity_changed_event(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Option<KernelEvent> {
    let previous_snapshot = previous_snapshot?;
    let session_allows_activity_delta = previous_snapshot.session == snapshot.session
        || previous_snapshot
            .session
            .equivalent_except_prompt_runtime_and_session_metadata(&snapshot.session);
    if !session_allows_activity_delta
        || previous_snapshot
            .provider_run
            .as_ref()
            .map(|run| PublicProviderRun::from(run).without_activity_timestamp())
            != snapshot
                .provider_run
                .as_ref()
                .map(|run| PublicProviderRun::from(run).without_activity_timestamp())
        || previous_snapshot.agent_activity == snapshot.agent_activity
    {
        return None;
    }
    Some(KernelEvent::AgentActivityChanged {
        session_id: snapshot.session.id().to_string(),
        agent_activity: Box::new(snapshot.agent_activity.clone()),
        agent_activity_revision: snapshot.metadata.last_event_id,
    })
}

/// One event per tree whose published revision differs from the one this subscriber last saw.
pub fn agent_tree_changed_events(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Vec<KernelEvent> {
    let Some(previous_snapshot) = previous_snapshot else {
        return Vec::new();
    };
    snapshot
        .agent_tree_revs
        .iter()
        .filter(|(root, rev)| previous_snapshot.agent_tree_revs.get(*root) != Some(*rev))
        .map(|(root, rev)| KernelEvent::AgentTreeChanged {
            session_id: snapshot.session.id().to_string(),
            root: root.clone(),
            rev: *rev,
        })
        .collect()
}

pub fn provider_run_changed_event(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Option<KernelEvent> {
    let previous_snapshot = previous_snapshot?;
    if previous_snapshot.session != snapshot.session
        || previous_snapshot.agent_activity != snapshot.agent_activity
        || previous_snapshot
            .provider_run
            .as_ref()
            .map(|run| PublicProviderRun::from(run).without_activity_timestamp())
            == snapshot
                .provider_run
                .as_ref()
                .map(|run| PublicProviderRun::from(run).without_activity_timestamp())
    {
        return None;
    }
    Some(KernelEvent::ProviderRunChanged {
        session_id: snapshot.session.id().to_string(),
        provider_run: snapshot
            .provider_run
            .as_ref()
            .map(|run| Box::new(PublicProviderRun::from(run))),
    })
}

pub fn session_metadata_changed_event(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Option<KernelEvent> {
    let previous_snapshot = previous_snapshot?;
    if previous_snapshot.provider_run != snapshot.provider_run
        || previous_snapshot.agent_activity != snapshot.agent_activity
        || !previous_snapshot
            .session
            .equivalent_except_session_metadata(&snapshot.session)
    {
        return None;
    }
    let metadata = SessionMetadataPatch::from_session(&snapshot.session);
    if metadata == SessionMetadataPatch::from_session(&previous_snapshot.session) {
        return None;
    }
    Some(KernelEvent::SessionMetadataChanged {
        session_id: snapshot.session.id().to_string(),
        metadata,
    })
}

/// MP-08/MP-10/MP-11: local and relay subscribers share the decision about
/// replacing a full session snapshot with smaller projection events.
// MP-08 / MP-09 / MP-10 / MP-11 A12: one delta selection for every terminal transport.
pub fn session_projection_changed_events(
    snapshot: &SessionSnapshotProjection,
    previous: Option<&SessionSnapshotProjection>,
) -> Vec<KernelEvent> {
    [
        (previous.is_none_or(|previous| {
            !crate::runtime::process_resources::same_to_clients(
                &previous.processes,
                &snapshot.processes,
            )
        }) && (previous.is_some() || !snapshot.processes.is_empty()))
        .then(|| KernelEvent::SessionProcessesChanged {
            session_id: snapshot.session.id().to_string(),
            processes: snapshot.processes.clone(),
        }),
        previous
            .is_none_or(|p| p.jobs != snapshot.jobs)
            .then(|| KernelEvent::SessionJobsChanged {
                session_id: snapshot.session.id().to_string(),
                jobs: snapshot.jobs.clone(),
            }),
        agent_activity_changed_event(snapshot, previous),
        provider_run_changed_event(snapshot, previous),
        session_metadata_changed_event(snapshot, previous),
        runtime_interactions_changed_event(snapshot, previous),
    ]
    .into_iter()
    .flatten()
    .chain(agent_tree_changed_events(snapshot, previous))
    .chain(agent_task_updated_events(snapshot, previous))
    .collect()
}

fn agent_task_updated_events(
    snapshot: &SessionSnapshotProjection,
    previous: Option<&SessionSnapshotProjection>,
) -> Vec<KernelEvent> {
    let Some(previous) = previous else {
        return vec![];
    };
    snapshot
        .session
        .agent_tasks()
        .iter()
        .filter(|task| !previous.session.agent_tasks().contains(task))
        .cloned()
        .map(|task| KernelEvent::AgentTaskUpdated {
            session_id: snapshot.session.id().to_owned(),
            task: Box::new(task),
        })
        .collect()
}

pub fn can_skip_session_snapshot(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
    emitted_projection_delta: bool,
) -> bool {
    // Smaller events do not carry window status. Keep the full snapshot when
    // a window opens, warns, extends or ends alongside another projection delta.
    emitted_projection_delta
        && previous_snapshot.is_some_and(|previous| {
            // Activity carries queue identities but not text or attachments.
            // Concurrent metadata also needs the complete state when no metadata delta can carry it.
            if !previous.session.same_prompt_runtime(&snapshot.session)
                || (previous.agent_activity != snapshot.agent_activity
                    && SessionMetadataPatch::from_session(&previous.session)
                        != SessionMetadataPatch::from_session(&snapshot.session))
            {
                return false;
            }
            // Interaction and task deltas cannot carry a changed execution route
            // or account. Keep the full agent projection alongside those deltas.
            if previous.session.agents() != snapshot.session.agents() {
                return false;
            }
            if previous.session.sudo_windows() != snapshot.session.sudo_windows() {
                return false;
            }
            // Trigger changes have no event of their own.
            if previous.session.agent_triggers() != snapshot.session.agent_triggers() {
                return false;
            }
            // Wake changes have no event of their own.
            if previous.session.agent_wakes() != snapshot.session.agent_wakes() {
                return false;
            }
            // Neither have the messages queued for an agent's next turn.
            if previous.session.queued_agent_messages() != snapshot.session.queued_agent_messages()
            {
                return false;
            }
            if previous.session.agent_tasks() == snapshot.session.agent_tasks() {
                return true;
            }
            // MP-08/MP-10: task events carry no prompt, agent, activity or
            // provider state. Preserve a snapshot for accompanying changes.
            if previous.provider_run != snapshot.provider_run
                || previous.agent_activity != snapshot.agent_activity
            {
                return false;
            }
            // Task updates have no removal event.
            let task_ids = snapshot
                .session
                .agent_tasks()
                .iter()
                .map(|task| task.task_id.as_str())
                .collect::<BTreeSet<_>>();
            if previous
                .session
                .agent_tasks()
                .iter()
                .any(|task| !task_ids.contains(task.task_id.as_str()))
            {
                return false;
            }
            let mut previous_session = previous.session.clone();
            previous_session.set_agent_tasks(snapshot.session.agent_tasks().to_vec());
            previous_session == snapshot.session
        })
}

pub fn runtime_interactions_changed_event(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Option<KernelEvent> {
    let previous_snapshot = previous_snapshot?;
    if previous_snapshot.session.active_interactions() == snapshot.session.active_interactions()
        && previous_snapshot.session.machine_approval_receipts()
            == snapshot.session.machine_approval_receipts()
    {
        return None;
    }
    Some(KernelEvent::RuntimeInteractionsChanged {
        session_id: snapshot.session.id().to_string(),
        active_interactions: snapshot.session.active_interactions().to_vec(),
        machine_approval_receipts: snapshot.session.machine_approval_receipts().to_vec(),
    })
}

pub fn workflow_run_updated_events(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Vec<KernelEvent> {
    changed_workflow_runs(snapshot, previous_snapshot)
        .into_iter()
        .map(|workflow_run| KernelEvent::WorkflowRunUpdated {
            session_id: snapshot.session.id().to_string(),
            workflow_run: Box::new(workflow_run),
        })
        .collect()
}

pub fn workflow_run_only_changed(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> bool {
    let Some(previous_snapshot) = previous_snapshot else {
        return false;
    };
    previous_snapshot.provider_run == snapshot.provider_run
        && previous_snapshot.agent_activity == snapshot.agent_activity
        && previous_snapshot
            .session
            .equivalent_except_workflow_runs(&snapshot.session)
        && previous_snapshot.session.workflow_runs() != snapshot.session.workflow_runs()
}

fn changed_workflow_runs(
    snapshot: &SessionSnapshotProjection,
    previous_snapshot: Option<&SessionSnapshotProjection>,
) -> Vec<WorkflowRun> {
    let previous_runs = previous_snapshot
        .into_iter()
        .flat_map(|snapshot| snapshot.session.workflow_runs())
        .map(|run| (run.id(), run))
        .collect::<BTreeMap<_, _>>();
    snapshot
        .session
        .workflow_runs()
        .iter()
        // MP-08/MP-10: archival publishes the authoritative terminal update.
        // A hot-snapshot diff must not duplicate that same terminal transition.
        .filter(|run| !run.status().is_terminal())
        .filter(|run| previous_runs.get(run.id()).copied() != Some(*run))
        .cloned()
        .collect()
}

pub fn kernel_event_name(event: &KernelEvent) -> &'static str {
    match event {
        KernelEvent::KernelBrowserFrame { .. } => "kernel_browser_frame",
        KernelEvent::TerminalOutput { .. } => "terminal_output",
        KernelEvent::RuntimeNotices { .. } => "runtime_notices",
        KernelEvent::AssistantMessageCompleted { .. } => "assistant_message_completed",
        KernelEvent::AgentTurnChanged { .. } => "agent_turn_changed",
        KernelEvent::HomeExtensionAuditAppended { .. } => "home_extension_audit_appended",
        KernelEvent::HomeExtensionAuditLagged { .. } => "home_extension_audit_lagged",
        KernelEvent::RoomWorkflowsChanged { .. } => "room_workflows_changed",
        KernelEvent::SessionJobsChanged { .. } => "session_jobs_changed",
        KernelEvent::SessionProcessesChanged { .. } => "session_processes_changed",
        KernelEvent::SessionSnapshot { .. } => "session_snapshot",
        KernelEvent::AgentTaskUpdated { .. } => "agent_work_updated",
        KernelEvent::AgentActivityChanged { .. } => "agent_activity_changed",
        KernelEvent::AgentTreeChanged { .. } => "agent_tree_changed",
        KernelEvent::ProviderRunChanged { .. } => "provider_run_changed",
        KernelEvent::SessionMetadataChanged { .. } => "session_metadata_changed",
        KernelEvent::RuntimeInteractionsChanged { .. } => "runtime_interactions_changed",
        KernelEvent::SessionUnavailable { .. } => "session_unavailable",
        KernelEvent::RelayStatusChanged { .. } => "relay_status_changed",
        KernelEvent::RemoteMachinesChanged { .. } => "remote_machines_changed",
        KernelEvent::RoomListChanged { .. } => "room_list_changed",
        KernelEvent::KernelResourceChanged { .. } => "kernel_resource_changed",
        KernelEvent::CallTranscript { .. } => "call_transcript",
        KernelEvent::UiActionRequested { .. } => "ui_action_requested",
        KernelEvent::UiActionCancelled { .. } => "ui_action_cancelled",
        KernelEvent::RoomListRowsChanged { .. } => "room_list_rows_changed",
        KernelEvent::ClientCatalogChanged { .. } => "client_catalog_changed",
        KernelEvent::ComponentUpdatesChanged { .. } => "component_updates_changed",
        KernelEvent::ProviderCatalogChanged { .. } => "provider_catalog_changed",
        KernelEvent::SkillsChanged { .. } => "skills_changed",
        KernelEvent::SlicesChanged { .. } => "slices_changed",
        KernelEvent::WorkflowDesignOp { .. } => "workflow_design_op",
        KernelEvent::WorkflowRunUpdated { .. } => "workflow_run_updated",
        KernelEvent::Heartbeat { .. } => "heartbeat",
        KernelEvent::SubscriptionEnded { .. } => "subscription_ended",
        KernelEvent::TransportResumed { .. } => "transport_resumed",
        KernelEvent::ReplayGap { .. } => "replay_gap",
        KernelEvent::PasskeyPromptsChanged { .. } => "passkey_prompts_changed",
    }
}

pub fn event_session_id(event: &KernelEvent) -> Option<&str> {
    match event {
        KernelEvent::KernelBrowserFrame { .. } => None,
        KernelEvent::TerminalOutput { records } => {
            records.first().map(|record| record.session_id.as_str())
        }
        KernelEvent::RuntimeNotices { notices } => {
            notices.first().map(|notice| notice.session_id.as_str())
        }
        KernelEvent::AssistantMessageCompleted { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::AgentTurnChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::HomeExtensionAuditAppended { session_id, .. }
        | KernelEvent::HomeExtensionAuditLagged { session_id } => Some(session_id.as_str()),
        KernelEvent::RoomWorkflowsChanged { inventory } => Some(&inventory.session_id),
        KernelEvent::SessionJobsChanged { session_id, .. }
        | KernelEvent::SessionProcessesChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::SessionSnapshot { session, .. } => Some(session.id()),
        KernelEvent::AgentTaskUpdated { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::AgentActivityChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::AgentTreeChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::ProviderRunChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::SessionMetadataChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::RuntimeInteractionsChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::SessionUnavailable { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::RelayStatusChanged { .. } => None,
        KernelEvent::RemoteMachinesChanged { .. } => None,
        KernelEvent::RoomListChanged { .. } => None,
        KernelEvent::KernelResourceChanged { .. } | KernelEvent::CallTranscript { .. } => None,
        KernelEvent::UiActionRequested { .. } | KernelEvent::UiActionCancelled { .. } => None,
        KernelEvent::RoomListRowsChanged { .. } => None,
        KernelEvent::ClientCatalogChanged { .. } => None,
        KernelEvent::ComponentUpdatesChanged { .. } => None,
        KernelEvent::ProviderCatalogChanged { .. } => None,
        KernelEvent::SkillsChanged { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::SlicesChanged { .. } => None,
        KernelEvent::WorkflowDesignOp { design_op } => Some(design_op.session_id.as_str()),
        KernelEvent::WorkflowRunUpdated { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::Heartbeat { session_id } => Some(session_id.as_str()),
        KernelEvent::SubscriptionEnded { session_id } => Some(session_id.as_str()),
        KernelEvent::TransportResumed { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::ReplayGap { session_id, .. } => Some(session_id.as_str()),
        KernelEvent::PasskeyPromptsChanged { .. } => None,
    }
}

pub fn event_stream_id_for_event(
    event: &KernelEvent,
    fallback_session_id: Option<&str>,
) -> Option<String> {
    event_session_id(event)
        .or(fallback_session_id)
        .map(session_stream_id)
        .or_else(|| Some("daemon".to_string()))
}

fn session_stream_id(session_id: &str) -> String {
    format!("session:{session_id}")
}

pub fn subscription_event_stream_id(session_id: &str, attachment_id: &str) -> String {
    format!("session:{session_id}:attachment:{attachment_id}")
}

pub fn event_is_relevant_to_attachment(event: &KernelEvent, attachment_id: &str) -> bool {
    match event {
        KernelEvent::KernelBrowserFrame { .. } => false,
        KernelEvent::TerminalOutput { records } => records.iter().any(|record| {
            record
                .recipient_attachment_ids
                .iter()
                .any(|id| id == attachment_id)
        }),
        KernelEvent::RuntimeNotices { notices } => notices.iter().any(|notice| {
            notice.recipient_attachment_ids.is_empty()
                || notice
                    .recipient_attachment_ids
                    .iter()
                    .any(|id| id == attachment_id)
        }),
        KernelEvent::AssistantMessageCompleted {
            recipient_attachment_ids,
            ..
        } => recipient_attachment_ids
            .iter()
            .any(|id| id == attachment_id),
        KernelEvent::AgentTurnChanged { .. }
        | KernelEvent::HomeExtensionAuditAppended { .. }
        | KernelEvent::HomeExtensionAuditLagged { .. }
        | KernelEvent::RoomWorkflowsChanged { .. }
        | KernelEvent::SessionJobsChanged { .. }
        | KernelEvent::SessionProcessesChanged { .. }
        | KernelEvent::SessionSnapshot { .. }
        | KernelEvent::AgentTaskUpdated { .. }
        | KernelEvent::AgentActivityChanged { .. }
        | KernelEvent::AgentTreeChanged { .. }
        | KernelEvent::ProviderRunChanged { .. }
        | KernelEvent::SessionMetadataChanged { .. }
        | KernelEvent::RuntimeInteractionsChanged { .. }
        | KernelEvent::SessionUnavailable { .. }
        | KernelEvent::RelayStatusChanged { .. }
        | KernelEvent::RemoteMachinesChanged { .. }
        | KernelEvent::RoomListChanged { .. }
        | KernelEvent::KernelResourceChanged { .. }
        | KernelEvent::CallTranscript { .. }
        | KernelEvent::RoomListRowsChanged { .. }
        | KernelEvent::ClientCatalogChanged { .. }
        | KernelEvent::ComponentUpdatesChanged { .. }
        | KernelEvent::ProviderCatalogChanged { .. }
        | KernelEvent::SkillsChanged { .. }
        | KernelEvent::SlicesChanged { .. }
        | KernelEvent::WorkflowDesignOp { .. }
        | KernelEvent::WorkflowRunUpdated { .. }
        | KernelEvent::Heartbeat { .. }
        | KernelEvent::TransportResumed { .. }
        | KernelEvent::ReplayGap { .. } => true,
        // The current set is sent at each subscription start instead.
        KernelEvent::PasskeyPromptsChanged { .. } => false,
        KernelEvent::SubscriptionEnded { .. } => false,
        // Only the surface's own `ui_surface` subscription carries them.
        KernelEvent::UiActionRequested { .. } | KernelEvent::UiActionCancelled { .. } => false,
    }
}

pub fn terminal_output_event_batches(
    records: Vec<TerminalOutputRecord>,
) -> Vec<Vec<TerminalOutputRecord>> {
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut current_json_bytes = empty_terminal_output_event_json_bytes();
    for record in records {
        let record_json_bytes = terminal_output_record_json_bytes(&record);
        if current.is_empty() {
            current_json_bytes = terminal_output_event_json_bytes_for_records(record_json_bytes, 1);
            current.push(record);
            continue;
        }
        let candidate_len = current_json_bytes
            .saturating_add(record_json_bytes)
            .saturating_add(1);
        if candidate_len <= MAX_TERMINAL_OUTPUT_EVENT_JSON_BYTES {
            current_json_bytes = candidate_len;
            current.push(record);
        } else {
            batches.push(current);
            current_json_bytes = terminal_output_event_json_bytes_for_records(record_json_bytes, 1);
            current = vec![record];
        }
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

pub fn terminal_output_event_json_bytes(records: &[TerminalOutputRecord]) -> usize {
    serde_json::to_vec(&KernelEvent::TerminalOutput {
        records: records.to_vec(),
    })
    .map(|bytes| bytes.len())
    .unwrap_or(usize::MAX)
}

pub fn empty_terminal_output_event_json_bytes() -> usize {
    terminal_output_event_json_bytes(&[])
}

pub fn terminal_output_record_json_bytes(record: &TerminalOutputRecord) -> usize {
    serde_json::to_vec(record)
        .map(|bytes| bytes.len())
        .unwrap_or(usize::MAX)
}

fn terminal_output_event_json_bytes_for_records(record_bytes: usize, record_count: usize) -> usize {
    if record_count == 0 {
        return empty_terminal_output_event_json_bytes();
    }
    empty_terminal_output_event_json_bytes()
        .saturating_add(record_bytes)
        .saturating_add(record_count.saturating_sub(1))
}

pub fn map_kernel_error(error: &DaemonError) -> KernelTransportError {
    if crate::runtime::kernel_access::Refusal::grant_ended(error) {
        return crate::runtime::kernel_access::Refusal::exact(error)
            .unwrap_or(crate::runtime::kernel_access::Refusal::Ended)
            .transport_error();
    }
    match error {
        DaemonError::ProviderAccountNameTaken { .. } => {
            kernel_error("provider_account_name_taken", error, false)
        }
        DaemonError::ProviderAccountInUse { .. } => {
            kernel_error("provider_account_in_use", error, false)
        }
        DaemonError::DuplicateProviderAccount { .. } => {
            kernel_error("provider_account_duplicate", error, false)
        }
        DaemonError::ProviderLoginCodeIncomplete => {
            kernel_error("provider_login_code_incomplete", error, false)
        }
        DaemonError::ProviderLoginCodeInvalid => {
            kernel_error("provider_login_code_invalid", error, false)
        }
        DaemonError::ProviderLoginVaultEntryUnavailable => {
            kernel_error("provider_login_vault_entry_unavailable", error, false)
        }
        DaemonError::ProviderAccountCopy {
            code, retryable, ..
        } => kernel_error(code, error, *retryable),
        DaemonError::ManagedContext {
            code, retryable, ..
        } => kernel_error(code, error, *retryable),
        DaemonError::VaultUnlock {
            code, retryable, ..
        } => kernel_error(code, error, *retryable),
        DaemonError::ExternalRequestFailed {
            code, retryable, ..
        } => kernel_error(code, error, *retryable),
        DaemonError::UserDomainRefused { reason } => kernel_error(reason.code(), error, false),
        DaemonError::MachineRequest { code, .. } => kernel_error(
            code.as_str(),
            error,
            code == "exec_input_busy" || code == crate::boundary_constants::ROOM_TOOL_RETRY_CODE,
        ),
        DaemonError::AgentWorkerCleanup { source, .. } => {
            let mut mapped = map_kernel_error(source);
            mapped.message = error.to_string();
            mapped
        }
        DaemonError::ProviderProfileRefused { reason, .. } => {
            kernel_error(reason.code(), error, false)
        }
        DaemonError::AgentNotInSession { .. } => kernel_error("agent_not_in_session", error, false),
        DaemonError::AgentNotFound { .. } => kernel_error("agent_not_found", error, false),
        DaemonError::NoActivePrompt { .. } => kernel_error("no_active_prompt", error, false),
        DaemonError::ProviderPromptSteerRejected { .. } | DaemonError::OpenCodeSteerConflict => {
            kernel_error("prompt_steer_rejected", error, false)
        }
        DaemonError::LocalTransport {
            operation: "steer active prompt",
            ..
        } => kernel_error("prompt_steer_rejected", error, false),
        DaemonError::LostTurnEnding => {
            kernel_error(crate::error::LOST_TURN_ENDING_CODE, error, true)
        }
        DaemonError::SteerDeliveredEventUnrecorded { .. } => {
            kernel_error("prompt_steer_event_unrecorded", error, false)
        }
        DaemonError::RemoteQueuedSteerUnconfirmed { held, .. } => {
            kernel_error(crate::error::remote_steer_code(*held), error, false)
        }
        DaemonError::SessionNotFound { .. } => kernel_error("session_not_found", error, false),
        DaemonError::SessionAliasConflict { .. } => {
            kernel_error("session_alias_conflict", error, false)
        }
        DaemonError::InvalidSessionAlias { .. } => {
            kernel_error("invalid_session_alias", error, false)
        }
        DaemonError::AttachmentNotFound { .. } => {
            kernel_error("attachment_not_found", error, false)
        }
        DaemonError::AttachmentNotInSession { .. } => {
            kernel_error("attachment_not_in_session", error, false)
        }
        DaemonError::NoActiveProviderRun { .. } => {
            kernel_error("no_active_provider_run", error, false)
        }
        DaemonError::LeasedBackingSessionRefused { .. } => {
            kernel_error("leased_backing_session_refused", error, false)
        }
        DaemonError::ProviderRunNotFound { .. } => {
            kernel_error("provider_run_not_found", error, false)
        }
        DaemonError::WorkspaceClaimConflict { .. } => {
            kernel_error("workspace_claim_conflict", error, true)
        }
        DaemonError::ProviderAdapterNotFound { .. } => {
            kernel_error("provider_adapter_not_found", error, false)
        }
        DaemonError::ProviderDevStubDisabled => {
            kernel_error(crate::error::PROVIDER_DEV_STUB_DISABLED_CODE, error, false)
        }
        DaemonError::WorkflowCodeCpuLimitExceeded { .. } => {
            kernel_error("workflow_code_cpu_limit_exceeded", error, false)
        }
        DaemonError::WorkflowCodeCompilerStopped { .. } => {
            kernel_error("workflow_code_compiler_stopped", error, false)
        }
        DaemonError::ProviderProtocol { .. } => {
            kernel_error("provider_protocol_error", error, true)
        }
        DaemonError::LocalTransport { operation, .. }
            if *operation == crate::boundary_constants::INTERACTION_CLOSED =>
        {
            kernel_error(crate::boundary_constants::INTERACTION_CLOSED, error, false)
        }
        DaemonError::LocalTransport { operation, .. }
            if *operation == "credential_vault_locked" =>
        {
            kernel_error("credential_vault_locked", error, false)
        }
        DaemonError::RelayTransport {
            operation: "connected control plane",
            code,
            message,
            retryable,
        } => KernelTransportError {
            code: code.clone(),
            message: message.clone(),
            retryable: *retryable,
        },
        DaemonError::RelayTransport {
            operation: "dictation",
            code,
            retryable,
            ..
        } => kernel_error(code, error, *retryable),
        // A call refusal is the phone's own sentence for the person (what to do next) under its own code.
        DaemonError::RelayTransport {
            operation: "calls",
            code,
            message,
            retryable,
        } => KernelTransportError {
            code: code.clone(),
            message: message.clone(),
            retryable: *retryable,
        },
        DaemonError::RelayTransport {
            code,
            message,
            retryable,
            ..
        } if matches!(
            code.as_str(),
            "provider_capacity_reached"
                | "app_update_required"
                | "APP_START_RETRY"
                | "APP_START_STOPPED"
                | "APP_START_UPDATE_MACHINE"
                | "APP_UPDATE_REQUIRED"
                | "APP_START_OPEN_SETTINGS"
        ) =>
        {
            KernelTransportError {
                code: code.clone(),
                message: message.clone(),
                retryable: *retryable,
            }
        }
        // A terminal or room tool on another kernel refuses in its own words; they are
        // passed on as they came, so the caller that sent the request reads them.
        DaemonError::RelayTransport {
            code,
            message,
            retryable,
            ..
        } if crate::room_terminal::is_public_code(code)
            || crate::boundary_helpers::is_room_tool_public_code(code) =>
        {
            KernelTransportError {
                code: code.clone(),
                message: message.clone(),
                retryable: *retryable,
            }
        }
        DaemonError::RelayTransport {
            code, retryable, ..
        } if crate::error::actionable_refusal_message(code).is_some() => KernelTransportError {
            code: code.clone(),
            message: crate::error::external_request_failure_message(code).into(),
            retryable: *retryable,
        },
        // Keep the stable local transport code/message for CLI and app
        // clients, while preserving the relay's structured retryability.
        DaemonError::RelayTransport { retryable, .. } => {
            kernel_error("local_transport_error", error, *retryable)
        }
        DaemonError::RelayPeerCleanupAbsent { .. } => {
            kernel_error("local_transport_error", error, false)
        }
        // MP-08 / MP-10 / MP-11: profile absence/isolation needs an explicit
        // account action; repeating the same launch cannot repair it.
        DaemonError::LocalTransport { operation, .. }
            if *operation == "resolve account profile" =>
        {
            kernel_error("provider_profile_unavailable", error, false)
        }
        // MP-08 / MP-10 / MP-11: absent Projects need setup, not transport retries.
        DaemonError::LocalTransport {
            operation: "project.get",
            ..
        } => kernel_error("local_transport_error", error, false),
        // A refusal Cloud named (budget, no capacity, denied) is retryable only when Cloud says it is transient.
        DaemonError::LocalTransport { .. }
            if crate::runtime::cloud_api_client::cloud_error_code(error).is_some() =>
        {
            kernel_error(
                "local_transport_error",
                error,
                crate::runtime::cloud_api_client::cloud_error_is_retryable(error),
            )
        }
        DaemonError::StorageFull { .. } => kernel_error("storage_full", error, false),
        // Row 2135: the durable writer stopped, so nothing more is saved until a restart. Clients
        // know the state by this code; what to do now stands once in the Inbox notice.
        DaemonError::LocalTransport {
            operation: "durable_state.fenced",
            ..
        } => saving_stopped_error("saving_stopped", "kernel_saving_stopped_refusal", error),
        // The same state for someone who has no such notice: it goes to the machine's owner only.
        DaemonError::LocalTransport {
            operation: "durable_state.fenced_for_guest",
            ..
        } => saving_stopped_error(
            "saving_stopped_guest",
            "kernel_saving_stopped_guest_refusal",
            error,
        ),
        DaemonError::LocalTransport { .. } => kernel_error("local_transport_error", error, true),
        DaemonError::PtySpawn { .. } => kernel_error("pty_spawn_failed", error, true),
        DaemonError::TooManyOpenFiles => kernel_error("too_many_open_files", error, true),
        DaemonError::PtyCleanup { .. } => kernel_error("pty_cleanup_failed", error, true),
        DaemonError::PtyWrite { .. } => kernel_error("pty_write_failed", error, true),
        DaemonError::PtyResize { .. } => kernel_error("pty_resize_failed", error, true),
        _ => kernel_error("kernel_request_failed", error, false),
    }
}

fn saving_stopped_error(code: &str, words: &str, error: &DaemonError) -> KernelTransportError {
    KernelTransportError {
        code: code.to_string(),
        message: crate::session::runtime_card_copy(
            crate::boundary_constants::CLOUD_MACHINE_CARD_TYPE,
            words,
        )
        .map_or_else(|| error.to_string(), str::to_owned),
        retryable: false,
    }
}

fn kernel_error(code: &str, error: &DaemonError, retryable: bool) -> KernelTransportError {
    KernelTransportError {
        code: code.to_string(),
        message: error.to_string(),
        retryable,
    }
}

pub fn serialize_frame(frame: &KernelOutgoingFrame) -> Result<String, DaemonError> {
    let encoded = serde_json::to_string(frame).map_err(|error| DaemonError::LocalTransport {
        operation: "serialize kernel websocket frame",
        message: error.to_string(),
    })?;
    // Redaction and the artifact budget edit a JSON tree; building it for every
    // frame doubles the work of large session lists, so only frames that need
    // it take that path.
    if encoded.len() <= ARTIFACT_FRAME_BUDGET && !encoded.contains(REDACTED_CLIENT_KEY) {
        return Ok(encoded);
    }
    #[cfg(any(test, feature = "test-support"))]
    FRAME_VALUE_TREES.with(|n| n.set(n.get() + 1));
    let value = serde_json::to_value(frame).map_err(|error| DaemonError::LocalTransport {
        operation: "serialize kernel websocket frame",
        message: error.to_string(),
    })?;
    serialize_frame_value(value)
}

const ARTIFACT_FRAME_BUDGET: usize = 1024 * 1024;
/// The key `redact_client_response_value` removes from a frame.
const REDACTED_CLIENT_KEY: &str = "\"relay_token\"";

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static FRAME_VALUE_TREES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// MP-08 / MP-10 / MP-11: projected frames retain the shared artifact budget.
pub fn serialize_frame_value(mut value: Value) -> Result<String, DaemonError> {
    crate::local::redact_client_response_value(&mut value);
    let encode = |value: &Value| {
        serde_json::to_string(value).map_err(|error| DaemonError::LocalTransport {
            operation: "serialize kernel websocket frame",
            message: error.to_string(),
        })
    };
    let encoded = encode(&value)?;
    // MP-08/MP-10/MP-11: kernel WebSocket transports share this budget. Large
    // artifacts remain readable in chunks; provider-native delivery is separate.
    if encoded.len() > ARTIFACT_FRAME_BUDGET {
        if let Some(payload) = value
            .pointer_mut("/response/RoomBrowserArtifact/result/payload")
            .and_then(Value::as_object_mut)
        {
            if payload.remove("image_base64").is_some() {
                return encode(&value);
            }
        }
    }
    Ok(encoded)
}

/// Inventory replacements share the existing attachment event stream.
pub fn room_workflows_changed_event(
    snapshot: &SessionSnapshotProjection,
    previous: Option<&SessionSnapshotProjection>,
) -> Option<KernelEvent> {
    let previous = previous?;
    (snapshot.room_workflows != previous.room_workflows).then(|| {
        KernelEvent::RoomWorkflowsChanged {
            inventory: snapshot.room_workflows.clone(),
        }
    })
}
