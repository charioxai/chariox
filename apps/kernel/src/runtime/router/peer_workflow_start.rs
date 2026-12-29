// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Peers across kernels: a room agent on a kernel of the same owner starts a workflow run in
//! a room here, through the same InvokeWorkflowEndpoint command a caller on this kernel uses.
use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::{InvokeWorkflowEndpointRequest, LocalDaemonRequest, LocalDaemonResponse};
use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
use crate::transport::relay_peer::{
    PeerAgentRefusal, RelayPeerRequest, RelayPeerResponse, PEER_AGENT_PROTOCOL_VERSION,
};

fn refused(refusal: PeerAgentRefusal) -> RelayPeerResponse {
    RelayPeerResponse::PeerAgentRefused {
        protocol_version: PEER_AGENT_PROTOCOL_VERSION,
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
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id,
            room,
            workflow_ref,
            endpoint_ref,
            prompt,
            ..
        } = request
        else {
            return Err(crate::durable_state::agent_lifecycle::error(
                crate::transport::relay_peer::PEER_AGENT_VERSION_MISMATCH,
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
        let command_key = peer_workflow_start_key(kernel, &request_id);
        let host_daemon_id = self.runtime_state.config_snapshot().await.daemon_id;
        // Crash recovery: if B committed workflow/gate admission with this peer
        // request identity before saving `peer_agent_requests`, recover the
        // original run, queued prompt, or gate entry instead of starting twice.
        if let Some(record) = store.peer_workflow_start_record(&host_daemon_id, &command_key)? {
            let recovered = self
                .recover_peer_workflow_start_answer(&host_daemon_id, record)
                .await?;
            store.remember_peer_agent_request_answer(
                kernel,
                &request_id,
                &serde_json::to_string(&recovered).map_err(|error| {
                    crate::durable_state::agent_lifecycle::error(error.to_string())
                })?,
            )?;
            return Ok(recovered);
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
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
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
                protocol_version: PEER_AGENT_PROTOCOL_VERSION,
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
                    protocol_version: PEER_AGENT_PROTOCOL_VERSION,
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

    async fn recover_peer_workflow_start_answer(
        &self,
        host_daemon_id: &str,
        record: crate::durable_state::workflow_invocation_provenance::PeerWorkflowStartRecord,
    ) -> Result<RelayPeerResponse, DaemonError> {
        use crate::durable_state::workflow_invocation_provenance::PeerWorkflowStartRecord;
        let store = self.runtime_state.durable_state_store();
        match record {
            PeerWorkflowStartRecord::GateEntry {
                session_id,
                workflow_id,
                endpoint_id,
                entry_id,
            } => {
                let session = self.runtime_state.session_snapshot(&session_id).await.ok();
                let (workflow_alias, endpoint_alias) =
                    workflow_aliases_for_recovery(session.as_ref(), &workflow_id, &endpoint_id);
                Ok(RelayPeerResponse::RoomWorkflowStarted {
                    protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                    duplicate: true,
                    disposition: "entry_accepted".into(),
                    workflow_run_id: entry_id,
                    queued_prompt_id: None,
                    queue_id: None,
                    workflow_id,
                    workflow_alias,
                    endpoint_id,
                    endpoint_alias,
                    status: Some("accepted".into()),
                })
            }
            PeerWorkflowStartRecord::QueuedPrompt {
                session_id,
                workflow_id,
                endpoint_id,
                queue_item_id,
            } => {
                let session = self.runtime_state.session_snapshot(&session_id).await.ok();
                let (workflow_alias, endpoint_alias) =
                    workflow_aliases_for_recovery(session.as_ref(), &workflow_id, &endpoint_id);
                if let Some(session) = session.as_ref() {
                    if let Some(run) = session
                        .workflow_runs()
                        .iter()
                        .find(|run| run.queue_item_id() == Some(queue_item_id.as_str()))
                    {
                        return Ok(RelayPeerResponse::RoomWorkflowStarted {
                            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                            duplicate: true,
                            disposition: "invoked".into(),
                            workflow_run_id: run.id().to_string(),
                            queued_prompt_id: None,
                            queue_id: None,
                            workflow_id,
                            workflow_alias,
                            endpoint_id,
                            endpoint_alias,
                            status: Some(format!("{:?}", run.status()).to_lowercase()),
                        });
                    }
                    if let Some(queued) = session
                        .workflow_queued_prompts()
                        .iter()
                        .find(|item| item.id() == queue_item_id)
                    {
                        return Ok(RelayPeerResponse::RoomWorkflowStarted {
                            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                            duplicate: true,
                            disposition: "enqueued".into(),
                            workflow_run_id: queued
                                .workflow_run_id()
                                .unwrap_or_default()
                                .to_string(),
                            queued_prompt_id: Some(queued.id().to_string()),
                            queue_id: Some(queued.queue_id().to_string()),
                            workflow_id,
                            workflow_alias,
                            endpoint_id,
                            endpoint_alias,
                            status: Some("enqueued".into()),
                        });
                    }
                }
                if let Ok(page) = store.list_workflow_runs_page(
                    host_daemon_id,
                    &session_id,
                    Some(&workflow_id),
                    None,
                    256,
                ) {
                    if let Some(run) = page
                        .workflow_runs
                        .iter()
                        .find(|run| run.queue_item_id() == Some(queue_item_id.as_str()))
                    {
                        return Ok(RelayPeerResponse::RoomWorkflowStarted {
                            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                            duplicate: true,
                            disposition: "invoked".into(),
                            workflow_run_id: run.id().to_string(),
                            queued_prompt_id: None,
                            queue_id: None,
                            workflow_id,
                            workflow_alias,
                            endpoint_id,
                            endpoint_alias,
                            status: Some(format!("{:?}", run.status()).to_lowercase()),
                        });
                    }
                }
                Ok(RelayPeerResponse::RoomWorkflowStarted {
                    protocol_version: PEER_AGENT_PROTOCOL_VERSION,
                    duplicate: true,
                    disposition: "enqueued".into(),
                    workflow_run_id: String::new(),
                    queued_prompt_id: Some(queue_item_id),
                    queue_id: None,
                    workflow_id,
                    workflow_alias,
                    endpoint_id,
                    endpoint_alias,
                    status: Some("enqueued".into()),
                })
            }
        }
    }
}

fn workflow_aliases_for_recovery(
    session: Option<&crate::session::RuntimeSession>,
    workflow_id: &str,
    endpoint_id: &str,
) -> (Option<String>, Option<String>) {
    let Some(session) = session else {
        return (None, None);
    };
    let workflow = session
        .workflows()
        .iter()
        .find(|workflow| workflow.id() == workflow_id);
    let workflow_alias = workflow.and_then(|w| w.alias().map(str::to_string));
    let endpoint_alias = workflow.and_then(|w| {
        w.endpoints()
            .iter()
            .find(|ep| ep.id() == endpoint_id)
            .and_then(|ep| ep.alias().map(str::to_string))
    });
    (workflow_alias, endpoint_alias)
}
