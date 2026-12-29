// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Issue 467: an App prompts one of the person's agents on another of their machines. The person's
//! answer is kept on the App's machine and is read there before anything is sent; they give it when
//! they choose the agent for the App, so nothing is asked here. The other machine takes the prompt
//! as it takes one of an App of its own, once per request, so an App may repeat a prompt whose
//! answer was lost. A machine that is off is the App's to try again.
use super::app_agent_prompt_card::AppPromptSender;
use super::KernelRuntimeState;
use crate::durable_state::app_agent_permissions::{
    AgentPermissionCommand, AgentPromptDecision, RemoteAgent, SentAppPrompt,
};
use crate::local::{AppAgentMachine, AppRequestErrorCode};
use crate::transport::relay_peer::{
    PeerAgentAddress, PeerAgentRefusal, PeerAppStamp, RelayPeerRequest, RelayPeerResponse,
    PEER_AGENT_PROTOCOL_VERSION,
};
use crate::DaemonError;
use sha2::{Digest, Sha256};

const MAX_ID_BYTES: usize = 128;
const MAX_LABEL_CHARS: usize = 300;
const MAX_MESSAGE_BYTES: usize = 32 * 1024;

pub struct RemotePromptTarget {
    pub kernel: String,
    pub room: String,
    pub agent: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemotePromptFailure {
    /// The person has not decided about this App and agent.
    NotAsked,
    Denied,
    NotSignedIn,
    Unreachable,
    AgentGone,
    Refused,
    Storage,
}

impl RemotePromptFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotAsked => "PERMISSION_REQUIRED",
            Self::Denied => "PERMISSION_DENIED",
            Self::NotSignedIn => "NOT_SIGNED_IN",
            Self::Unreachable => "MACHINE_UNREACHABLE",
            Self::AgentGone => "AGENT_NOT_FOUND",
            Self::Refused => "PROMPT_FAILED",
            Self::Storage => "STORAGE_UNAVAILABLE",
        }
    }

    /// Words an App may show to a person.
    pub fn message(self) -> &'static str {
        match self {
            Self::NotAsked => "You haven't allowed this App to message this agent. Choose the agent in the App again.",
            Self::Denied => "The person doesn't let this App message this agent; they can change it in Settings > Apps",
            Self::NotSignedIn => "This machine isn't signed in to Chariox, so it can't reach your other machines.",
            Self::Unreachable => "The agent's machine can't be reached now.",
            Self::AgentGone => "The agent isn't on that machine anymore.",
            Self::Refused => "The agent's machine didn't take the message. Update Chariox on both machines.",
            Self::Storage => "The message could not be kept. Try again.",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::Unreachable | Self::Storage)
    }
}

impl KernelRuntimeState {
    pub fn is_this_machine(&self, kernel: &str) -> bool {
        self.owned.config_projection.snapshot().daemon_id == kernel
    }

    /// The account through which `owner`'s machines reach each other.
    fn shared_owner(&self, owner: &str) -> Option<String> {
        self.owned
            .config_projection
            .snapshot()
            .cloud_relay
            .as_ref()
            .map(|profile| profile.user_id.clone())
            .filter(|cloud| !cloud.is_empty() && self.same_owner(cloud, owner))
    }

    /// The other machine a person's answer is about; `None` when it is this one. The agent itself
    /// is not looked up: its machine may be off while the person decides.
    pub fn remote_agent_for_app(
        &self,
        owner: &str,
        agent_id: &str,
        machine: AppAgentMachine,
    ) -> Result<Option<RemoteAgent>, AppRequestErrorCode> {
        let kernel_id = machine.machine_id.trim();
        let label = machine.agent_label.trim();
        if [kernel_id, agent_id.trim()]
            .iter()
            .any(|id| id.is_empty() || id.len() > MAX_ID_BYTES)
            || label.is_empty()
            || label.chars().count() > MAX_LABEL_CHARS
        {
            return Err(AppRequestErrorCode::InvalidRequest);
        }
        if self.is_this_machine(kernel_id) {
            return Ok(None);
        }
        if self.shared_owner(owner).is_none() {
            return Err(AppRequestErrorCode::Unauthorized);
        }
        Ok(Some(RemoteAgent {
            kernel_id: kernel_id.to_owned(),
            label: label.to_owned(),
        }))
    }

    /// Sends an App's prompt to an agent on another machine and answers with its prompt id there.
    pub async fn prompt_agent_on_machine(
        &self,
        sender: AppPromptSender,
        target: RemotePromptTarget,
        text: String,
        key: Option<String>,
    ) -> Result<String, RemotePromptFailure> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (sender.owner.clone(), sender.installation.clone());
        let (agent, kernel, sent_key) = (target.agent.clone(), target.kernel.clone(), key.clone());
        let (decision, sent) = tokio::task::spawn_blocking(move || {
            let decision =
                store.app_agent_permission(&owner, &installation, &agent, Some(&kernel))?;
            let sent = match sent_key {
                Some(key) => store.app_agent_sent_prompt(&owner, &installation, &agent, &key)?,
                None => None,
            };
            Ok::<_, &'static str>((decision, sent))
        })
        .await
        .map_err(|_| RemotePromptFailure::Storage)?
        .map_err(|_| RemotePromptFailure::Storage)?;
        if let Some(prompt_id) = sent {
            return Ok(prompt_id);
        }
        match decision {
            Some(AgentPromptDecision::Always) => {}
            Some(AgentPromptDecision::Deny) => return Err(RemotePromptFailure::Denied),
            None => return Err(RemotePromptFailure::NotAsked),
        }
        let owner = self
            .shared_owner(&sender.owner)
            .ok_or(RemotePromptFailure::NotSignedIn)?;
        let request = RelayPeerRequest::PeerAppMessage {
            protocol_version: PEER_AGENT_PROTOCOL_VERSION,
            request_id: request_id(&sender.installation, &target.agent, key.as_deref()),
            sender: PeerAppStamp {
                kernel_id: self.owned.config_projection.snapshot().daemon_id,
                installation_id: sender.installation.clone(),
                app_id: sender.app_id,
                app_display_name: sender.app_display_name,
            },
            target: PeerAgentAddress {
                room: target.room,
                agent: target.agent.clone(),
            },
            message: text,
        };
        let prompt_id = match self.peer_agent_link(&owner, &target.kernel, request).await {
            Ok(RelayPeerResponse::PeerAppMessageAccepted { prompt_id, .. }) => prompt_id,
            Ok(RelayPeerResponse::PeerAgentRefused {
                refusal: PeerAgentRefusal::RoomUnavailable | PeerAgentRefusal::AgentUnavailable,
                ..
            }) => return Err(RemotePromptFailure::AgentGone),
            Ok(_) => return Err(RemotePromptFailure::Refused),
            Err(error) => {
                tracing::warn!(%error, "an App's message did not reach another machine");
                let retryable =
                    crate::transport::kernel_protocol::map_kernel_error(&error).retryable;
                return Err(if retryable {
                    RemotePromptFailure::Unreachable
                } else {
                    RemotePromptFailure::Refused
                });
            }
        };
        if let Some(key) = key {
            let store = self.owned.durable_state_store.clone();
            let sent = SentAppPrompt {
                owner: sender.owner,
                installation: sender.installation,
                agent_id: target.agent,
                key,
                prompt_id: prompt_id.clone(),
            };
            let kept = tokio::task::spawn_blocking(move || {
                store.app_agent_permission_command(AgentPermissionCommand::Sent(sent))
            })
            .await;
            if !matches!(kept, Ok(Ok(()))) {
                // A repeat still lands once: the other machine knows the request.
                tracing::warn!("an App's message was sent but its key was not kept");
            }
        }
        Ok(prompt_id)
    }

    /// The other machine's side: `kernel` is the authenticated sender, `owner` the person both
    /// machines belong to.
    pub async fn receive_peer_app_message(
        &self,
        kernel: &str,
        owner: &str,
        request_id: String,
        app: PeerAppStamp,
        target: PeerAgentAddress,
        message: String,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let named = |text: &str| !text.trim().is_empty() && text.len() <= 2 * MAX_ID_BYTES;
        if request_id.trim().is_empty()
            || request_id.len() > MAX_ID_BYTES
            || message.trim().is_empty()
            || message.len() > MAX_MESSAGE_BYTES
            || ![&app.installation_id, &app.app_id, &app.app_display_name]
                .iter()
                .all(|text| named(text))
        {
            return Err(crate::durable_state::agent_lifecycle::error(
                "invalid App message",
            ));
        }
        let agent = match self.peer_agent_target(owner, &target) {
            Ok(agent) => agent,
            Err(refusal) => return Ok(refused(refusal)),
        };
        // In its own task: a link that ends meanwhile must not stop it between sending and noting.
        let state = self.clone();
        let (kernel, owner) = (kernel.to_owned(), owner.to_owned());
        tokio::spawn(async move {
            let _one_at_a_time = state.app_agent_prompts.keyed.lock().await;
            let store = &state.owned.durable_state_store;
            let receipt = format!("app:{request_id}");
            if let Some(prompt_id) = store.peer_agent_request_answer(&kernel, &receipt)? {
                return Ok(accepted(true, prompt_id));
            }
            let sender = AppPromptSender {
                owner,
                installation: app.installation_id,
                app_id: app.app_id,
                app_display_name: app.app_display_name,
            };
            let Ok(prompt) = state.app_agent_prompt(
                sender,
                agent.id(),
                Some(agent.session_id()),
                &message,
                None,
            ) else {
                return Ok(refused(PeerAgentRefusal::AgentUnavailable));
            };
            let prompt_id = state
                .submit_app_agent_prompt(prompt.session_id, prompt.prompt)
                .await?;
            if let Err(error) =
                store.remember_peer_agent_request_answer(&kernel, &receipt, &prompt_id)
            {
                tracing::warn!(%error, "an App's message from another machine was taken but not noted");
            }
            Ok(accepted(false, prompt_id))
        })
        .await
        .map_err(|error| crate::durable_state::agent_lifecycle::error(error.to_string()))?
    }
}

fn accepted(duplicate: bool, prompt_id: String) -> RelayPeerResponse {
    RelayPeerResponse::PeerAppMessageAccepted {
        protocol_version: PEER_AGENT_PROTOCOL_VERSION,
        duplicate,
        prompt_id,
    }
}

fn refused(refusal: PeerAgentRefusal) -> RelayPeerResponse {
    RelayPeerResponse::PeerAgentRefused {
        protocol_version: PEER_AGENT_PROTOCOL_VERSION,
        refusal,
    }
}

/// The App's key for this prompt, as the other machine keeps it; without one, each is new.
fn request_id(installation: &str, agent: &str, key: Option<&str>) -> String {
    let Some(key) = key else {
        return uuid::Uuid::new_v4().to_string();
    };
    let call = serde_json::json!([installation, agent, key]).to_string();
    format!("{:x}", Sha256::digest(call))
}
