//! Per-agent command lane queueing.

use tokio::sync::oneshot;

use super::command_executor::AgentRuntimeCommandExecutor;
use super::*;
use crate::runtime::command_latency::{
    log_lane_completed, log_lane_dispatched, log_lane_enqueue_failed, log_lane_enqueued,
    CommandTrace, LaneCommandTrace,
};
use crate::runtime::projection::ActorQueueSnapshot;

#[derive(Debug)]
#[allow(
    clippy::enum_variant_names,
    reason = "Actor command names mirror the public prompt operations"
)]
pub(super) enum AgentCommand {
    SubmitPrompt {
        request: crate::local::SubmitPromptRequest,
        skill_selections: Vec<crate::skill::v2::SkillSelection>,
        user_skill_syntax: bool,
        trace_id: String,
        operation_id: String,
        operation_fingerprint: String,
        response_mode: PromptSubmitResponseMode,
    },
    CompletePrompt {
        request: crate::local::CompletePromptRequest,
        target_agent_id: String,
        next_queued_prompt: Option<PromptQueueItem>,
    },
    CancelActivePrompt {
        request: crate::local::CancelActivePromptRequest,
        target_agent_id: String,
        /// Who asked: the Stop is checked against the list this user is shown.
        requester: String,
    },
    SteerQueuedPrompt {
        request: crate::local::SteerQueuedPromptRequest,
    },
    SteerActivePrompt {
        request: crate::local::SteerActivePromptRequest,
        trace_id: String,
        operation_id: String,
        operation_fingerprint: String,
    },
    CancelQueuedPrompt {
        request: crate::local::CancelQueuedPromptRequest,
    },
    UpdateQueuedPrompt {
        request: crate::local::UpdateQueuedPromptRequest,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptSubmitResponseMode {
    Full,
    BatchItem,
}

#[derive(Debug)]
pub(super) struct AgentCommandEnvelope {
    pub(super) command_id: String,
    pub(super) command_type: String,
    pub(super) telemetry: LaneCommandTrace,
    pub(super) external_grant_id: Option<String>,
    pub(super) from_an_agent: bool,
    /// Who sent this by their login, whatever client the request names.
    pub(super) from_a_guest: bool,
    /// MP-08/MP-11: keep the submitting turn, including a missing binding.
    pub(super) sudo_binding: Option<(String, String)>,
    pub(super) agent_user: Option<String>,
    pub(super) command: AgentCommand,
    /// A revocable transport's mark that this command has not begun: a cancelled one is skipped.
    pub(super) start_gate: Option<crate::runtime::start_gate::StartGate>,
    pub(super) result_tx: oneshot::Sender<Result<LocalDaemonResponse, DaemonError>>,
}

impl AgentRuntime {
    /// MP-08/MP-11: hold a real queue until the regression starts its consumer.
    #[cfg(test)]
    pub(crate) async fn paused_agent_lane_for_test(
        &self,
        agent_id: &str,
    ) -> (impl Fn() -> usize, impl std::future::Future<Output = ()>) {
        let (tx, rx) = mpsc::channel(AGENT_COMMAND_QUEUE_LIMIT);
        self.lanes
            .lock()
            .await
            .insert(agent_id.to_owned(), tx.clone());
        let executor = AgentRuntimeCommandExecutor::new(
            self.store
                .prompt_command_service(self.provider_runtime_lanes.clone()),
            self.session_projection.clone(),
            self.agent_runtime_projection.clone(),
            self.prompt_id_allocator.clone(),
        );
        (
            move || tx.capacity(),
            run_agent_command_lane(executor, self.store.state.clone(), agent_id.to_owned(), rx),
        )
    }

    /// Row 1770: the waiting messages told to go now, in the order they stand in the agent's line.
    #[cfg(test)]
    pub(crate) async fn send_now_order_for_test(
        &self,
        agent_id: &str,
    ) -> mpsc::UnboundedReceiver<String> {
        let (tx, mut rx) = mpsc::channel::<AgentCommandEnvelope>(AGENT_COMMAND_QUEUE_LIMIT);
        let (order_tx, order) = mpsc::unbounded_channel();
        self.lanes.lock().await.insert(agent_id.to_owned(), tx);
        tokio::spawn(async move {
            while let Some(envelope) = rx.recv().await {
                if let AgentCommand::SteerQueuedPrompt { request } = envelope.command {
                    let _ = order_tx.send(request.prompt_id);
                }
            }
        });
        order
    }

    pub(super) async fn dispatch_to_agent(
        &self,
        agent_id: String,
        command_trace: CommandTrace,
        kernel_command: &crate::runtime::command::KernelCommand,
        command: AgentCommand,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let external_grant_id = kernel_command.external_grant_id();
        let sudo_binding = self
            .store
            .state
            .with_kernel_command_authority(kernel_command, &command.local_request())
            .sudo_binding();
        let start_gate = crate::runtime::start_gate::current();
        if start_gate.as_ref().is_some_and(|gate| gate.is_cancelled()) {
            return Err(crate::runtime::start_gate::cancelled());
        }
        let lane_key = agent_id;
        let lane = self.agent_lane(&lane_key).await;
        let (result_tx, result_rx) = oneshot::channel();
        let telemetry =
            LaneCommandTrace::new(command_trace, crate::runtime::command_latency::now_ms());
        let queue_depth_before = self.queue_limit.saturating_sub(lane.capacity());
        match lane.try_send(AgentCommandEnvelope {
            command_id: telemetry.command_id().to_string(),
            command_type: telemetry.command_type().to_string(),
            telemetry: telemetry.clone(),
            external_grant_id,
            from_an_agent: kernel_command.is_from_an_agent(),
            from_a_guest: self.store.state.is_sent_for_a_guest(kernel_command),
            sudo_binding,
            agent_user: kernel_command.agent_user(),
            command,
            start_gate,
            result_tx,
        }) {
            Ok(()) => {
                crate::transport::relay_client::release_input_turn();
                let queue_depth_after = self.queue_limit.saturating_sub(lane.capacity());
                log_lane_enqueued(
                    &telemetry,
                    "agent",
                    &lane_key,
                    self.queue_limit,
                    queue_depth_before,
                    queue_depth_after,
                );
            }
            Err(error) => {
                let message = format!("agent command lane overloaded: {error}");
                log_lane_enqueue_failed(
                    &telemetry,
                    "agent",
                    &lane_key,
                    self.queue_limit,
                    queue_depth_before,
                    &message,
                );
                return Err(DaemonError::LocalTransport {
                    operation: "enqueue agent kernel command",
                    message,
                });
            }
        }
        result_rx
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "await agent kernel command",
                message: error.to_string(),
            })?
    }

    async fn agent_lane(&self, agent_id: &str) -> mpsc::Sender<AgentCommandEnvelope> {
        let mut lanes = self.lanes.lock().await;
        if let Some(lane) = lanes.get(agent_id) {
            return lane.clone();
        }
        let (tx, rx) = mpsc::channel(AGENT_COMMAND_QUEUE_LIMIT);
        lanes.insert(agent_id.to_string(), tx.clone());
        let prompt_commands = self
            .store
            .prompt_command_service(self.provider_runtime_lanes.clone());
        let executor = AgentRuntimeCommandExecutor::new(
            prompt_commands,
            self.session_projection.clone(),
            self.agent_runtime_projection.clone(),
            self.prompt_id_allocator.clone(),
        );
        tokio::spawn(run_agent_command_lane(
            executor,
            self.store.state.clone(),
            agent_id.to_string(),
            rx,
        ));
        tx
    }

    pub(crate) async fn queue_snapshots(&self) -> Vec<ActorQueueSnapshot> {
        let lanes = self.lanes.lock().await;
        let mut snapshots = lanes
            .iter()
            .map(|(agent_id, sender)| {
                ActorQueueSnapshot::new(
                    agent_id.clone(),
                    self.queue_limit,
                    self.queue_limit.saturating_sub(sender.capacity()),
                )
            })
            .collect::<Vec<_>>();
        snapshots.sort_by(|left, right| left.lane_id.cmp(&right.lane_id));
        snapshots
    }

    pub(crate) async fn remove_agent_lane(&self, agent_id: &str) {
        self.lanes.lock().await.remove(agent_id);
    }

    pub(crate) async fn remove_agent_lanes<'a>(
        &self,
        agent_ids: impl IntoIterator<Item = &'a str>,
    ) {
        let mut lanes = self.lanes.lock().await;
        for agent_id in agent_ids {
            lanes.remove(agent_id);
        }
    }
}

pub(super) async fn run_agent_command_lane(
    executor: AgentRuntimeCommandExecutor,
    state: KernelRuntimeState,
    agent_id: String,
    mut rx: mpsc::Receiver<AgentCommandEnvelope>,
) {
    while let Some(envelope) = rx.recv().await {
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
        let waits_for_provider = envelope.command.steers_a_queued_prompt();
        let mut running = Box::pin(run_agent_command(
            executor.clone(),
            state.clone(),
            agent_id.clone(),
            envelope,
        ));
        if waits_for_provider {
            // "Send now" answers once the provider has the message. Its first step reserves
            // the message in order; the wait then leaves the lane free for Stop and the rest.
            let first = std::future::poll_fn(|context| {
                std::task::Poll::Ready(std::future::Future::poll(running.as_mut(), context))
            });
            if first.await.is_pending() {
                tokio::spawn(running);
            }
        } else {
            running.await;
        }
    }
}

async fn run_agent_command(
    executor: AgentRuntimeCommandExecutor,
    state: KernelRuntimeState,
    agent_id: String,
    envelope: AgentCommandEnvelope,
) {
    let dispatch_started_at_ms = crate::runtime::command_latency::now_ms();
    log_lane_dispatched(
        &envelope.telemetry,
        "agent",
        &agent_id,
        dispatch_started_at_ms,
    );
    crate::logging::info_with_fields(
        "daemon.kernel_agent_actor",
        "agent kernel command dispatched",
        serde_json::json!({
            "agent_id": agent_id,
            "command_id": envelope.command_id,
            "command_type": envelope.command_type,
        }),
    );
    let authorization = envelope
        .external_grant_id
        .as_deref()
        .map(|id| state.authorize_external_request(id, &envelope.command.local_request()))
        .transpose();
    let result = envelope
        .telemetry
        .scope(async {
            match authorization {
                Err(error) => Err(error),
                Ok(_) => {
                    let executor = match envelope.external_grant_id {
                        Some(id) => executor.with_external_authority(
                            id,
                            envelope.command.local_request(),
                            envelope.sudo_binding,
                        ),
                        None => executor.clone(),
                    };
                    executor
                        .with_agent_user(envelope.agent_user)
                        .sent_by(envelope.from_an_agent, envelope.from_a_guest)
                        .execute(envelope.command)
                        .await
                }
            }
        })
        .await;
    log_lane_completed(
        &envelope.telemetry,
        "agent",
        &agent_id,
        dispatch_started_at_ms,
        &result,
    );
    let _ = envelope.result_tx.send(result);
}

impl AgentCommand {
    /// A waiting message of the person. An agent's message in the queue has its own inbox
    /// record and no reservation, so it keeps its turn in the lane.
    fn steers_a_queued_prompt(&self) -> bool {
        matches!(self, Self::SteerQueuedPrompt { request }
            if crate::session::QueuedAgentMessage::sequence_of(&request.prompt_id).is_none())
    }

    fn local_request(&self) -> crate::local::LocalDaemonRequest {
        use crate::local::LocalDaemonRequest;
        match self {
            Self::SubmitPrompt {
                request,
                skill_selections,
                ..
            } if !skill_selections.is_empty() => {
                LocalDaemonRequest::SkillsV2(crate::skill::v2::SkillsV2Request::Submit {
                    session_id: request.session_id.clone(),
                    attachment_id: request.attachment_id.clone(),
                    target_agent_id: request.target_agent_id.clone().unwrap_or_default(),
                    prompt: request.prompt.clone(),
                    attachments: request.attachments.clone(),
                    selections: skill_selections.clone(),
                })
            }
            Self::SubmitPrompt { request, .. } => LocalDaemonRequest::SubmitPrompt(request.clone()),
            Self::CompletePrompt { request, .. } => {
                LocalDaemonRequest::CompletePrompt(request.clone())
            }
            Self::CancelActivePrompt { request, .. } => {
                LocalDaemonRequest::CancelActivePrompt(request.clone())
            }
            Self::SteerQueuedPrompt { request } => {
                LocalDaemonRequest::SteerQueuedPrompt(request.clone())
            }
            Self::SteerActivePrompt { request, .. } => {
                LocalDaemonRequest::SteerActivePrompt(request.clone())
            }
            Self::CancelQueuedPrompt { request } => {
                LocalDaemonRequest::CancelQueuedPrompt(request.clone())
            }
            Self::UpdateQueuedPrompt { request } => {
                LocalDaemonRequest::UpdateQueuedPrompt(request.clone())
            }
        }
    }
}
