//! Peers across kernels: a room agent on a kernel of the same owner starts a workflow run in
//! a room here, through the same InvokeWorkflowEndpoint command a caller on this kernel uses.
use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::{InvokeWorkflowEndpointRequest, LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::transport::relay_peer::{
    PeerAgentRefusal, RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
};

fn refused(refusal: PeerAgentRefusal) -> RelayPeerResponse {
    RelayPeerResponse::PeerAgentRefused {
        protocol_version: RELAY_PEER_PROTOCOL_VERSION,
        refusal,
    }
}

fn peer_workflow_start_key(kernel: &str, request_id: &str) -> String {
    format!("peer-workflow-start-{kernel}-{request_id}")
}

impl CommandRouter {
    /// One `request_id` of one sending kernel starts at most one workflow run: a retry gets the
    /// first answer back, marked as a duplicate. A retry that overlaps the first attempt waits
    /// for it before reading the cached answer.
    pub(super) async fn start_room_workflow(
        &self,
        kernel: &str,
        owner: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let RelayPeerRequest::StartRoomWorkflow {
            protocol_version: RELAY_PEER_PROTOCOL_VERSION,
            request_id,
            room,
            workflow_ref,
            endpoint_ref,
            prompt,
            ..
        } = request
        else {
            return Err(crate::durable_state::agent_lifecycle::error(
                "peer agent protocol version mismatch",
            ));
        };
        if request_id.trim().is_empty() || request_id.len() > 128 {
            return Err(crate::durable_state::agent_lifecycle::error(
                "invalid peer request id",
            ));
        }
        if workflow_ref.trim().is_empty() || endpoint_ref.trim().is_empty() {
            return Ok(refused(PeerAgentRefusal::WorkflowStartRefused {
                message: "workflow_ref and endpoint_ref must be nonempty".into(),
            }));
        }
        let store = self.runtime_state.durable_state_store();
        let _in_flight = self
            .runtime_state
            .claim_peer_spawn_when_free(kernel, &request_id)
            .await;
        if let Some(answer) = store.peer_agent_request_answer(kernel, &request_id)? {
            let mut answer: RelayPeerResponse = serde_json::from_str(&answer)
                .map_err(|error| crate::durable_state::agent_lifecycle::error(error.to_string()))?;
            if let RelayPeerResponse::RoomWorkflowStarted { duplicate, .. } = &mut answer {
                *duplicate = true;
            }
            return Ok(answer);
        }
        let room_id = match self
            .runtime_state
            .admit_room_peer_workflow_start(owner, &room)
        {
            Ok(room_id) => room_id,
            Err(refusal) => return Ok(refused(refusal)),
        };
        let creator = self.runtime_state.room_member_user_id(&room_id, owner);
        let invoke = LocalDaemonRequest::InvokeWorkflowEndpoint(InvokeWorkflowEndpointRequest {
            session_id: room_id,
            workflow_ref,
            endpoint_ref,
            queue_ref: None,
            prompt,
            publication_invocation: None,
        });
        let command_key = peer_workflow_start_key(kernel, &request_id);
        let source = KernelCommandSource::DaemonBackground;
        let caller = KernelCaller {
            user_id: Some(creator),
            ..KernelCaller::for_source(&source)
        };
        let mut command = KernelCommand::from_local_request_with_caller(
            command_key.clone(),
            source,
            caller,
            None,
            None,
            &invoke,
        );
        command.idempotency_key = Some(command_key);
        let answer = match Box::pin(self.dispatch(command, invoke)).await {
            Ok(LocalDaemonResponse::WorkflowRunInvoked {
                workflow_run,
                workflow,
                endpoint,
                ..
            }) => RelayPeerResponse::RoomWorkflowStarted {
                protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                duplicate: false,
                disposition: "invoked".into(),
                workflow_run_id: workflow_run.id().to_string(),
                queued_prompt_id: None,
                queue_id: None,
                workflow_id: workflow.id().to_string(),
                workflow_alias: workflow.alias().map(str::to_string),
                endpoint_id: endpoint.id().to_string(),
                endpoint_alias: endpoint.alias().map(str::to_string),
                status: Some(format!("{:?}", workflow_run.status()).to_lowercase()),
            },
            Ok(LocalDaemonResponse::WorkflowPromptEnqueued {
                queued_prompt,
                workflow,
                endpoint,
                ..
            }) => RelayPeerResponse::RoomWorkflowStarted {
                protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                duplicate: false,
                disposition: "enqueued".into(),
                workflow_run_id: queued_prompt
                    .workflow_run_id()
                    .unwrap_or_default()
                    .to_string(),
                queued_prompt_id: Some(queued_prompt.id().to_string()),
                queue_id: Some(queued_prompt.queue_id().to_string()),
                workflow_id: workflow.id().to_string(),
                workflow_alias: workflow.alias().map(str::to_string),
                endpoint_id: endpoint.id().to_string(),
                endpoint_alias: endpoint.alias().map(str::to_string),
                status: Some("enqueued".into()),
            },
            Ok(LocalDaemonResponse::WorkflowEntryAccepted { entry }) => {
                RelayPeerResponse::RoomWorkflowStarted {
                    protocol_version: RELAY_PEER_PROTOCOL_VERSION,
                    duplicate: false,
                    disposition: "entry_accepted".into(),
                    workflow_run_id: entry.entry_id,
                    queued_prompt_id: None,
                    queue_id: None,
                    workflow_id: entry.workflow_id,
                    workflow_alias: None,
                    endpoint_id: entry.binding_id,
                    endpoint_alias: None,
                    status: Some("accepted".into()),
                }
            }
            Ok(_) => {
                return Ok(refused(PeerAgentRefusal::WorkflowStartRefused {
                    message: "peer workflow start answered with an unexpected response".into(),
                }));
            }
            Err(error) => {
                return Ok(refused(PeerAgentRefusal::WorkflowStartRefused {
                    message: error.to_string(),
                }));
            }
        };
        store.remember_peer_agent_request_answer(
            kernel,
            &request_id,
            &serde_json::to_string(&answer)
                .map_err(|error| crate::durable_state::agent_lifecycle::error(error.to_string()))?,
        )?;
        Ok(answer)
    }
}
