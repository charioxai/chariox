// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot, Mutex};

use crate::error::DaemonError;
use crate::local::{KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::{KernelCallerKind, KernelCommand};
use crate::runtime::command_latency::{
    log_lane_completed, log_lane_dispatched, log_lane_enqueue_failed, log_lane_enqueued,
    LaneCommandTrace,
};
use crate::runtime::projection::{
    ActorQueueSnapshot, AgentRuntimeProjectionStore, SessionStateProjectionStore,
};
use crate::runtime::state::KernelRuntimeState;
use crate::session::DEFAULT_LOCAL_USER_ID;
use crate::terminal::TerminalStreamStore;

use super::command_executor::SessionRuntimeCommandExecutor;
use super::focus_projection::FocusedAgentProjection;
use super::lane_resolution;
use super::store::SessionRuntimeStore;

const ROOM_INTERRUPT_LANE_SUFFIX: &str = "::room-interrupt";
const INTERACTION_LANE_SUFFIX: &str = "::interaction";
const PLACEMENT_LANE: &str = "::agent-placement:";

#[derive(Debug)]
struct SessionCommandEnvelope {
    command_id: String,
    command_type: String,
    telemetry: LaneCommandTrace,
    caller_user_id: String,
    answerer: crate::runtime::command::KernelCaller,
    forwarded_assistant_origin: Option<String>,
    origin: Option<super::placements::BorrowOrigin>,
    _placement: Option<super::placements::Placement>,
    caller_metaagent_id: Option<String>,
    provider_run_id: Option<String>,
    terminal_caller: bool,
    connection_class: Option<KernelConnectionClass>,
    external_grant_id: Option<String>,
    /// MP-08/MP-10/MP-11: the submitting turn a queued sudo command keeps.
    sudo_binding: Option<(String, String)>,
    /// The caller's retry key: one effect however often the command repeats.
    idempotency_key: Option<String>,
    request: LocalDaemonRequest,
    /// A revocable transport's mark that this command has not begun: a cancelled one is skipped.
    start_gate: Option<crate::runtime::start_gate::StartGate>,
    result_tx: oneshot::Sender<Result<LocalDaemonResponse, DaemonError>>,
}

type SessionLanes = Mutex<HashMap<String, mpsc::Sender<Box<SessionCommandEnvelope>>>>;

#[derive(Clone)]
pub struct SessionRuntime {
    store: SessionRuntimeStore,
    queue_limit: usize,
    focus_projection: FocusedAgentProjection,
    session_projection: SessionStateProjectionStore,
    agent_runtime_projection: AgentRuntimeProjectionStore,
    terminal_stream: TerminalStreamStore,
    lanes: Arc<SessionLanes>,
}

impl SessionRuntime {
    pub fn with_queue_limit_and_focus_projection(
        state: KernelRuntimeState,
        queue_limit: usize,
        focus_projection: FocusedAgentProjection,
        session_projection: SessionStateProjectionStore,
        agent_runtime_projection: AgentRuntimeProjectionStore,
        terminal_stream: TerminalStreamStore,
    ) -> Self {
        Self::with_store_and_focus_projection(
            SessionRuntimeStore::new(state),
            queue_limit,
            focus_projection,
            session_projection,
            agent_runtime_projection,
            terminal_stream,
        )
    }

    pub fn with_store_and_focus_projection(
        store: SessionRuntimeStore,
        queue_limit: usize,
        focus_projection: FocusedAgentProjection,
        session_projection: SessionStateProjectionStore,
        agent_runtime_projection: AgentRuntimeProjectionStore,
        terminal_stream: TerminalStreamStore,
    ) -> Self {
        Self {
            store,
            queue_limit,
            focus_projection,
            session_projection,
            agent_runtime_projection,
            terminal_stream,
            lanes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn dispatch_session_command(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let sudo_binding = self.store.sudo_binding(&command, &request);
        let session_id = self.resolve_session_lane_key(&request).await?;
        let lane_id = session_command_lane_id(&request, &session_id);

        let (result_tx, result_rx) = oneshot::channel();
        let start_gate = crate::runtime::start_gate::current();
        if start_gate.as_ref().is_some_and(|gate| gate.is_cancelled()) {
            return Err(crate::runtime::start_gate::cancelled());
        }
        let caller_user_id = command_session_actor_user_id(&command);
        let telemetry = LaneCommandTrace::new(
            crate::runtime::command_latency::CommandTrace::from_command(&command),
            crate::runtime::command_latency::now_ms(),
        );
        let caller_metaagent_id = self
            .verified_metaagent_caller_id(&command, &request, &session_id, &caller_user_id)
            .await?;
        let caller = lane_id
            .strip_prefix(&session_id)
            .filter(|suffix| suffix.starts_with(PLACEMENT_LANE))
            .map(|_| Arc::new(()));
        let origin = caller
            .as_ref()
            .map(|caller| {
                self.store
                    .borrow_origin(&session_id, caller_metaagent_id.as_deref(), caller)
            })
            .transpose()?;
        let placement = origin
            .as_ref()
            .map(|_| {
                self.store
                    .placements()
                    .begin(&session_id, &request, self.queue_limit)
            })
            .transpose()?;
        let lane = self.session_lane(&lane_id, &session_id).await;
        let queue_depth_before = self.queue_limit.saturating_sub(lane.capacity());
        let terminal_caller = command.is_terminal_caller() && caller_metaagent_id.is_none();
        let connection_class = command.caller.connection_class;
        let external_grant_id = command.external_grant_id();
        let provider_run_id = command.provider_run_id.clone();
        let idempotency_key = command.idempotency_key.clone();
        let command_id = command.command_id;
        let command_type = command.command_type;
        match lane.try_send(Box::new(SessionCommandEnvelope {
            telemetry: telemetry.clone(),
            command_id,
            command_type,
            caller_user_id,
            answerer: command.caller.clone(),
            forwarded_assistant_origin: command.forwarded_assistant_origin,
            origin,
            _placement: placement,
            caller_metaagent_id,
            provider_run_id,
            terminal_caller,
            connection_class,
            external_grant_id,
            sudo_binding,
            idempotency_key,
            request,
            start_gate,
            result_tx,
        })) {
            Ok(()) => {
                let queue_depth_after = self.queue_limit.saturating_sub(lane.capacity());
                log_lane_enqueued(
                    &telemetry,
                    "session",
                    &lane_id,
                    self.queue_limit,
                    queue_depth_before,
                    queue_depth_after,
                );
            }
            Err(error) => {
                let message = format!("session command lane overloaded: {error}");
                log_lane_enqueue_failed(
                    &telemetry,
                    "session",
                    &lane_id,
                    self.queue_limit,
                    queue_depth_before,
                    &message,
                );
                return Err(DaemonError::LocalTransport {
                    operation: "enqueue session kernel command",
                    message,
                });
            }
        }
        drop(lane);
        let response = result_rx
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "await session kernel command",
                message: error.to_string(),
            })??;
        if let LocalDaemonResponse::SessionDetached { attachment } = &response {
            self.store.finish_attachment_detach(attachment).await?;
        }
        if matches!(
            response,
            LocalDaemonResponse::SessionEnded { .. } | LocalDaemonResponse::SessionDeleted { .. }
        ) {
            self.remove_session_lanes(&session_id).await;
        }
        Ok(response)
    }

    pub async fn resolve_session_lane_key(
        &self,
        request: &LocalDaemonRequest,
    ) -> Result<String, DaemonError> {
        lane_resolution::resolve_session_lane_key(&self.store, &self.session_projection, request)
            .await
    }

    async fn session_lane(
        &self,
        lane_id: &str,
        session_id: &str,
    ) -> mpsc::Sender<Box<SessionCommandEnvelope>> {
        let mut lanes = self.lanes.lock().await;
        if let Some(lane) = lanes.get(lane_id) {
            return lane.clone();
        }
        let (tx, rx) = mpsc::channel(self.queue_limit);
        lanes.insert(lane_id.to_string(), tx.clone());
        tokio::spawn(run_session_command_lane(
            self.store.clone(),
            self.focus_projection.clone(),
            self.session_projection.clone(),
            self.agent_runtime_projection.clone(),
            self.terminal_stream.clone(),
            lane_id.to_string(),
            session_id.to_string(),
            Arc::downgrade(&self.lanes),
            tx.downgrade(),
            rx,
        ));
        tx
    }

    async fn remove_session_lanes(&self, session_id: &str) {
        let mut lanes = self.lanes.lock().await;
        let prefix = format!("{session_id}::");
        lanes.retain(|id, _| id != session_id && !id.starts_with(&prefix));
    }

    pub async fn queue_snapshots(&self) -> Vec<ActorQueueSnapshot> {
        let lanes = self.lanes.lock().await;
        let mut snapshots = lanes
            .iter()
            .map(|(session_id, sender)| {
                ActorQueueSnapshot::new(
                    session_id.clone(),
                    self.queue_limit,
                    self.queue_limit.saturating_sub(sender.capacity()),
                )
            })
            .collect::<Vec<_>>();
        snapshots.sort_by(|left, right| left.lane_id.cmp(&right.lane_id));
        snapshots
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn has_lane(&self, session_id: &str) -> bool {
        let lanes = self.lanes.lock().await;
        lanes.contains_key(session_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn lane_capacity(&self, session_id: &str) -> Option<usize> {
        let lanes = self.lanes.lock().await;
        lanes.get(session_id).map(mpsc::Sender::capacity)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn enqueue_for_test(
        &self,
        session_id: &str,
        command_id: impl Into<String>,
        command_type: impl Into<String>,
        request: LocalDaemonRequest,
    ) -> Result<oneshot::Receiver<Result<LocalDaemonResponse, DaemonError>>, DaemonError> {
        let lane_id = session_command_lane_id(&request, session_id);
        let lane = self.session_lane(&lane_id, session_id).await;
        let (result_tx, result_rx) = oneshot::channel();
        let command_id = command_id.into();
        let command_type = command_type.into();
        let mut command =
            KernelCommand::from_local_request(command_id.clone(), None, None, &request);
        command.command_type = command_type.clone();
        lane.try_send(Box::new(SessionCommandEnvelope {
            command_id,
            command_type,
            telemetry: LaneCommandTrace::new(
                crate::runtime::command_latency::CommandTrace::from_command(&command),
                crate::runtime::command_latency::now_ms(),
            ),
            caller_user_id: DEFAULT_LOCAL_USER_ID.to_string(),
            answerer: crate::runtime::command::KernelCaller::default(),
            forwarded_assistant_origin: None,
            origin: None,
            _placement: None,
            caller_metaagent_id: None,
            provider_run_id: None,
            terminal_caller: false,
            connection_class: None,
            external_grant_id: None,
            sudo_binding: None,
            idempotency_key: None,
            request,
            start_gate: None,
            result_tx,
        }))
        .map_err(|error| DaemonError::LocalTransport {
            operation: "enqueue test session kernel command",
            message: format!("session command lane overloaded: {error}"),
        })?;
        Ok(result_rx)
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing run_session_command_lane operation signature and explicit context arguments"
)]
async fn run_session_command_lane(
    store: SessionRuntimeStore,
    focus_projection: FocusedAgentProjection,
    session_projection: SessionStateProjectionStore,
    agent_runtime_projection: AgentRuntimeProjectionStore,
    terminal_stream: TerminalStreamStore,
    lane_id: String,
    session_id: String,
    lanes: std::sync::Weak<SessionLanes>,
    queue: mpsc::WeakSender<Box<SessionCommandEnvelope>>,
    mut rx: mpsc::Receiver<Box<SessionCommandEnvelope>>,
) {
    let executor = SessionRuntimeCommandExecutor::new(
        store.clone(),
        focus_projection,
        session_projection,
        agent_runtime_projection,
        terminal_stream,
        session_id.clone(),
    );
    let placement = lane_id
        .strip_prefix(&session_id)
        .is_some_and(|suffix| suffix.starts_with(PLACEMENT_LANE));
    loop {
        // Machine names come from requests. Retire a placement queue once nobody is
        // using it. Looking up the sender and retiring it share the same lock.
        if placement && rx.is_empty() {
            if let Some(lanes) = lanes.upgrade() {
                let mut lanes = lanes.lock().await;
                if rx.sender_strong_count() == 1
                    && rx.is_empty()
                    && lanes.get(&lane_id).is_some_and(|sender| {
                        queue.upgrade().is_some_and(|old| old.same_channel(sender))
                    })
                {
                    lanes.remove(&lane_id);
                    return;
                }
            }
        }
        let Some(envelope) = rx.recv().await else {
            return;
        };
        let envelope = *envelope;
        if envelope
            .start_gate
            .as_ref()
            .is_some_and(|gate| !gate.begin())
        {
            let _ = envelope
                .result_tx
                .send(Err(crate::runtime::start_gate::cancelled()));
            continue;
        }
        let dispatch_started_at_ms = crate::runtime::command_latency::now_ms();
        log_lane_dispatched(
            &envelope.telemetry,
            "session",
            &lane_id,
            dispatch_started_at_ms,
        );
        crate::logging::info_with_fields(
            "daemon.kernel_session_actor",
            "session kernel command dispatched",
            serde_json::json!({
                "session_id": session_id,
                "lane_id": lane_id,
                "command_id": envelope.command_id,
                "command_type": envelope.command_type,
            }),
        );
        let authorization = envelope
            .external_grant_id
            .as_deref()
            .map(|id| store.authorize_external_access(id, &envelope.request))
            .transpose();
        let authorization = authorization.and_then(|_| {
            store.authorize_room_provider_epoch(
                envelope.caller_metaagent_id.as_deref(),
                envelope.provider_run_id.as_deref(),
            )
        });
        // Boxed: the future of a command is large, and an idle lane would
        // hold that much for as long as its Room lives.
        let result = Box::pin(envelope.telemetry.scope(async {
            match authorization {
                Err(error) => Err(error),
                Ok(_) => {
                    executor
                        .with_external_command_authority(
                            envelope
                                .external_grant_id
                                .as_deref()
                                .map(|id| (id, &envelope.request)),
                            envelope.sudo_binding,
                        )
                        .with_room_provider_origin(
                            envelope.caller_metaagent_id.as_deref(),
                            envelope.provider_run_id.as_deref(),
                        )
                        .with_room_request_origin(
                            envelope.caller_metaagent_id.as_deref(),
                            &envelope.request,
                        )
                        .with_interaction_answerer(
                            &envelope.answerer,
                            envelope.forwarded_assistant_origin,
                        )
                        .with_borrow_origin(envelope.origin)
                        .execute(
                            envelope.request,
                            envelope.caller_user_id,
                            envelope.caller_metaagent_id,
                            envelope.terminal_caller,
                            envelope.connection_class,
                            envelope.idempotency_key,
                        )
                        .await
                }
            }
        }))
        .await;
        log_lane_completed(
            &envelope.telemetry,
            "session",
            &lane_id,
            dispatch_started_at_ms,
            &result,
        );
        match &result {
            Ok(response) => crate::logging::info_with_fields(
                "daemon.kernel_session_actor",
                "session kernel command completed",
                serde_json::json!({
                    "session_id": session_id,
                    "command_id": envelope.command_id,
                    "command_type": envelope.command_type,
                    "response_kind": local_response_kind(response),
                }),
            ),
            Err(error) => crate::logging::warn_with_fields(
                "daemon.kernel_session_actor",
                "session kernel command failed",
                serde_json::json!({
                    "session_id": session_id,
                    "command_id": envelope.command_id,
                    "command_type": envelope.command_type,
                    "error": error.to_string(),
                }),
            ),
        }
        let _ = envelope.result_tx.send(result);
    }
}

fn session_command_lane_id(request: &LocalDaemonRequest, session_id: &str) -> String {
    let agent_id = match request {
        LocalDaemonRequest::UpdateAgentProfile(request)
        | LocalDaemonRequest::UpdateAgentProfileAtTurnEnd(request) => Some(&request.agent_id),
        LocalDaemonRequest::UpdateAgentConfig(request) => Some(&request.agent_id),
        _ => None,
    };
    if let Some(agent_id) = agent_id {
        // Preserve mutation ordering for this agent while its native command
        // waits, without blocking notices, input or interaction responses.
        return format!("{session_id}::agent-config:{agent_id}");
    }
    // A local parent can acquire a borrowed child before the command runs.
    // Keep overlapping deletions in order without making the Room wait for a worker.
    if matches!(request, LocalDaemonRequest::DestroyAgent(_))
        || matches!(request, LocalDaemonRequest::DeleteFinishedAgents(cleanup) if !cleanup.dry_run)
    {
        return format!("{session_id}::agent-deletion");
    }
    if let Some(machines) = borrowed_machines(request) {
        // Keep repeat requests in order without holding ordinary Room commands behind Cloud.
        return format!("{session_id}{PLACEMENT_LANE}{machines}");
    }
    if matches!(request, LocalDaemonRequest::RespondToInteraction(_)) {
        // Keep interaction answers off the serial session mutation lane so a slow
        // spawn, teardown or room-environment action cannot stall card replies.
        return format!("{session_id}{INTERACTION_LANE_SUFFIX}");
    }
    if matches!(
        request,
        LocalDaemonRequest::CancelRoomEnvironmentAction(_)
            | LocalDaemonRequest::RequestRoomEnvironmentInputTakeover(_)
    ) {
        format!("{session_id}{ROOM_INTERRUPT_LANE_SUFFIX}")
    } else {
        session_id.to_string()
    }
}

/// The machines a request puts new agents on, as it names them; none when all stay here.
fn borrowed_machines(request: &LocalDaemonRequest) -> Option<String> {
    let named = |kernel: &Option<String>, slice: &Option<String>| {
        kernel
            .iter()
            .chain(slice)
            .map(|name| name.trim())
            .find(|name| !name.is_empty())
            .map(str::to_owned)
    };
    let machines: std::collections::BTreeSet<String> = match request {
        LocalDaemonRequest::SpawnAgent(agent) => named(&agent.kernel_ref, &agent.slice_ref)
            .into_iter()
            .collect(),
        LocalDaemonRequest::SpawnAgents(batch) => batch
            .agents
            .iter()
            .filter_map(|agent| named(&agent.kernel_ref, &agent.slice_ref))
            .collect(),
        _ => return None,
    };
    (!machines.is_empty()).then(|| machines.into_iter().collect::<Vec<_>>().join(","))
}

fn command_session_actor_user_id(command: &KernelCommand) -> String {
    match command.caller.caller_kind {
        KernelCallerKind::LocalClient | KernelCallerKind::Metaagent => command
            .caller
            .user_id
            .clone()
            .unwrap_or_else(|| DEFAULT_LOCAL_USER_ID.to_string()),
        KernelCallerKind::RemoteClient
        | KernelCallerKind::RemoteKernel
        | KernelCallerKind::HostedService => command
            .caller
            .user_id
            .clone()
            .unwrap_or_else(|| DEFAULT_LOCAL_USER_ID.to_string()),
    }
}

impl SessionRuntime {
    async fn verified_metaagent_caller_id(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
        session_id: &str,
        caller_user_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        if command.caller.caller_kind != KernelCallerKind::Metaagent {
            return Ok(None);
        }
        let Some(metaagent_id) = command.caller.metaagent_id.as_deref() else {
            return Err(DaemonError::LocalTransport {
                operation: "dispatch session metaagent command",
                message: "metaagent caller kind requires metaagent_id".to_string(),
            });
        };
        let verified = self
            .store
            .verify_metaagent_caller(session_id, metaagent_id, caller_user_id, request)
            .await?;
        Ok(Some(verified))
    }
}

fn local_response_kind(response: &LocalDaemonResponse) -> &'static str {
    match response {
        LocalDaemonResponse::SessionCreated { .. } => "SessionCreated",
        LocalDaemonResponse::SessionAttached { .. } => "SessionAttached",
        LocalDaemonResponse::SessionDetached { .. } => "SessionDetached",
        LocalDaemonResponse::SessionConfigUpdated { .. } => "SessionConfigUpdated",
        LocalDaemonResponse::SessionAliased { .. } => "SessionAliased",
        LocalDaemonResponse::SessionAliasSuggested { .. } => "SessionAliasSuggested",
        LocalDaemonResponse::RoomSetupUpdated { .. } => "RoomSetupUpdated",
        LocalDaemonResponse::SessionEnded { .. } => "SessionEnded",
        LocalDaemonResponse::SessionDeleted { .. } => "SessionDeleted",
        LocalDaemonResponse::AgentSpawned { .. } => "AgentSpawned",
        LocalDaemonResponse::AgentsSpawned { .. } => "AgentsSpawned",
        LocalDaemonResponse::AgentDestroyed { .. } => "AgentDestroyed",
        LocalDaemonResponse::AgentFocused { .. } => "AgentFocused",
        LocalDaemonResponse::AgentOutputSeenAcknowledged { .. } => "AgentOutputSeenAcknowledged",
        LocalDaemonResponse::AgentFocusCycled { .. } => "AgentFocusCycled",
        LocalDaemonResponse::AgentAliased { .. } => "AgentAliased",
        LocalDaemonResponse::AgentConfigUpdated { .. } => "AgentConfigUpdated",
        LocalDaemonResponse::AgentProfileUpdated { .. } => "AgentProfileUpdated",
        LocalDaemonResponse::TerminalResized { .. } => "TerminalResized",
        LocalDaemonResponse::RuntimeNotices { .. } => "RuntimeNotices",
        _ => "Other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{
        CancelRoomEnvironmentActionRequest, GetRoomEnvironmentStateRequest,
        RequestRoomEnvironmentInputTakeoverRequest,
    };
    use crate::session::InputTarget;

    #[test]
    fn room_interrupts_use_one_lane_independent_from_ordinary_session_work() {
        let cancel =
            LocalDaemonRequest::CancelRoomEnvironmentAction(CancelRoomEnvironmentActionRequest {
                session_id: "session-1".to_string(),
                action_id: "action-7".to_string(),
            });
        let takeover = LocalDaemonRequest::RequestRoomEnvironmentInputTakeover(
            RequestRoomEnvironmentInputTakeoverRequest {
                session_id: "session-1".to_string(),
                target: InputTarget::Desktop,
            },
        );
        let query = LocalDaemonRequest::GetRoomEnvironmentState(GetRoomEnvironmentStateRequest {
            session_id: "session-1".to_string(),
        });

        assert_eq!(
            session_command_lane_id(&cancel, "session-1"),
            "session-1::room-interrupt"
        );
        assert_eq!(
            session_command_lane_id(&takeover, "session-1"),
            "session-1::room-interrupt"
        );
        assert_eq!(session_command_lane_id(&query, "session-1"), "session-1");
    }

    #[test]
    fn overlapping_deletions_stay_in_order_while_a_preview_can_go_ahead() {
        let lane =
            |request| session_command_lane_id(&serde_json::from_value(request).unwrap(), "room");
        let child = lane(serde_json::json!({"DestroyAgent": {
            "session_id": "room", "agent_id": "child"
        }}));
        let cleanup = |dry_run: bool| {
            lane(serde_json::json!({"DeleteFinishedAgents": {
                "session_id": "room", "agent_id": "parent", "dry_run": dry_run
            }}))
        };
        assert_ne!(child, "room");
        assert_eq!(cleanup(false), child);
        assert_eq!(cleanup(true), "room");
    }

    /// Row 2774.
    #[test]
    fn a_borrow_has_a_lane_per_machine_and_a_local_agent_keeps_the_rooms() {
        let agent = |kernel: Option<&str>, slice: Option<&str>| {
            let mut agent = serde_json::json!({"session_id": "session-1"});
            agent["kernel_ref"] = kernel.into();
            agent["slice_ref"] = slice.into();
            agent
        };
        let lane = |kind: &str, body: serde_json::Value| {
            let request = serde_json::from_value(serde_json::json!({ kind: body })).unwrap();
            session_command_lane_id(&request, "session-1")
        };
        for (request, expected) in [
            (agent(None, None), "session-1"),
            (agent(Some(" "), Some(" ")), "session-1"),
            (
                agent(Some("  "), Some("linux")),
                "session-1::agent-placement:linux",
            ),
            (
                agent(Some(" studio "), None),
                "session-1::agent-placement:studio",
            ),
            (
                agent(None, Some("linux")),
                "session-1::agent-placement:linux",
            ),
        ] {
            assert_eq!(lane("SpawnAgent", request), expected);
        }
        let batch = |agents: Vec<serde_json::Value>| serde_json::json!({"session_id": "session-1", "agents": agents});
        assert_eq!(
            lane("SpawnAgents", batch(vec![agent(None, None)])),
            "session-1"
        );
        assert_eq!(
            lane(
                "SpawnAgents",
                batch(vec![
                    agent(Some("studio"), None),
                    agent(None, None),
                    agent(None, Some("linux")),
                ])
            ),
            "session-1::agent-placement:linux,studio"
        );
    }

    #[test]
    fn interaction_responses_use_their_own_lane_independent_from_ordinary_session_work() {
        let answer =
            LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
                session_id: "session-1".to_string(),
                interaction_id: "interaction-1".to_string(),
                choice_id: "allow_once".to_string(),
                custom_reply: None,
                username: None,
                passkey: None,
                passkey_remember_minutes: None,
                files: None,
            });
        let query = LocalDaemonRequest::GetRoomEnvironmentState(GetRoomEnvironmentStateRequest {
            session_id: "session-1".to_string(),
        });

        assert_eq!(
            session_command_lane_id(&answer, "session-1"),
            "session-1::interaction"
        );
        assert_eq!(session_command_lane_id(&query, "session-1"), "session-1");
    }
}
