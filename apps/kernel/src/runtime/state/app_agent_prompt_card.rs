//! Row 1473 / issue 467: picking an agent for an App stores permission for that exact agent
//! (`durable_state::app_agent_permissions`), and the person revokes it in Settings > Apps.
//! `agents.prompt` checks the stored permission and sends immediately when allowed, or refuses
//! immediately when the person has not allowed (or has denied) that App to message that agent.
//! No confirmation card is raised and no prompts are held.
use std::sync::Arc;

use super::KernelRuntimeState;
use crate::durable_state::app_agent_permissions::{
    AgentPermissionCommand, AgentPromptDecision, AgentPromptPermission, SentAppPrompt,
};
use crate::session::{PromptOrigin, PromptQueueItem, PromptStatus};

/// What happens to an App's prompt to one agent.
#[derive(Debug, PartialEq, Eq)]
enum AppPromptGate {
    /// The person picked and allowed this agent: send it.
    Send,
    /// The person explicitly denied this agent.
    Denied,
    /// The person has not allowed this App to message this agent.
    NotAllowed,
}

/// What the App is told about its prompt.
#[derive(Debug)]
pub(crate) enum AppPromptAnswer {
    Sent(String),
    Denied,
    NotAllowed,
}

#[derive(Debug)]
pub(crate) enum AppPromptFailure {
    /// The person's permission could not be read.
    Gate(&'static str),
    Send(crate::DaemonError),
}

/// The App a prompt comes from, as its verified manifest names it.
#[derive(Clone)]
pub(crate) struct AppPromptSender {
    pub(crate) owner: String,
    pub(crate) installation: String,
    pub(crate) app_id: String,
    pub(crate) app_display_name: String,
}

/// The App, the agent and the prompt ready to deliver once permission is confirmed.
pub(crate) struct AppAgentPromptRequest {
    pub(crate) sender: AppPromptSender,
    pub(crate) agent_id: String,
    pub(crate) session_id: String,
    pub(crate) prompt: PromptQueueItem,
    /// The App's own key for this prompt: a repeat under it is the same prompt.
    pub(crate) key: Option<String>,
}

impl AppAgentPromptRequest {
    fn permission_key(&self) -> (String, String, String) {
        (
            self.sender.owner.clone(),
            self.sender.installation.clone(),
            self.agent_id.clone(),
        )
    }
}

/// Serializes keyed App prompts so a repeat arriving in flight finds the first send.
#[derive(Clone, Default)]
pub(crate) struct HeldAppPrompts {
    pub(super) keyed: Arc<tokio::sync::Mutex<()>>,
}

impl KernelRuntimeState {
    /// Checks whether the person allowed this App to message this local agent.
    async fn gate_app_agent_prompt(
        &self,
        request: &AppAgentPromptRequest,
    ) -> Result<AppPromptGate, &'static str> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation, agent) = request.permission_key();
        let kept = tokio::task::spawn_blocking(move || {
            store.app_agent_permission(&owner, &installation, &agent, None)
        })
        .await
        .map_err(|_| "STORAGE_UNAVAILABLE")??;
        Ok(match kept {
            Some(AgentPromptDecision::Always) => AppPromptGate::Send,
            Some(AgentPromptDecision::Deny) => AppPromptGate::Denied,
            None => AppPromptGate::NotAllowed,
        })
    }

    /// How Settings > Apps names an agent: the Assistant's name, or the agent and its Room.
    pub(crate) fn app_prompt_agent_label(&self, agent_id: &str) -> String {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return "an agent".to_owned();
        };
        let name = agent
            .alias()
            .map(str::to_owned)
            .unwrap_or_else(|| agent.agent_ref().to_owned());
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return name;
        };
        if let Some(assistant) = session.assistant() {
            return match assistant.name.trim() {
                "" => "your Assistant".to_owned(),
                assistant => assistant.to_owned(),
            };
        }
        match session.alias() {
            Some(room) => format!("{name} in {room}"),
            None => name,
        }
    }

    /// An App's prompt as the agent will receive it, with the App named in it.
    pub(crate) fn app_agent_prompt(
        &self,
        sender: AppPromptSender,
        agent_id: &str,
        room_id: Option<&str>,
        text: &str,
        key: Option<String>,
    ) -> Result<AppAgentPromptRequest, (&'static str, &'static str)> {
        let (session_id, source_attachment_id, prompt_id) =
            self.resolve_app_prompt_target(&sender.owner, agent_id, room_id)?;
        let AppPromptSender {
            installation,
            app_id,
            app_display_name,
            ..
        } = &sender;
        let labeled_text = format!("[App: {app_display_name} ({app_id})]\n{text}");
        let hidden_context = format!(
            "<chariox-app-origin app_id=\"{app_id}\" display_name=\"{app_display_name}\" installation_id=\"{installation}\">This prompt was submitted by the verified App {app_display_name} ({app_id}).</chariox-app-origin>",
        );
        let prompt = PromptQueueItem::new(
            prompt_id,
            source_attachment_id,
            agent_id,
            &labeled_text,
            PromptStatus::Queued,
        )
        .with_prompt_origin(PromptOrigin::Notification)
        .with_hidden_system_context(hidden_context);
        Ok(AppAgentPromptRequest {
            agent_id: agent_id.to_owned(),
            session_id,
            prompt,
            key,
            sender,
        })
    }

    /// Sends one prompt and remembers it under the App's key, if it has one.
    async fn send_app_agent_prompt(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<String, crate::DaemonError> {
        let (owner, installation, agent_id) = request.permission_key();
        let prompt_id = self
            .submit_app_agent_prompt(request.session_id, request.prompt)
            .await?;
        if let Some(key) = request.key {
            let store = self.owned.durable_state_store.clone();
            let sent = SentAppPrompt {
                owner,
                installation,
                agent_id,
                key,
                prompt_id: prompt_id.clone(),
            };
            let kept = tokio::task::spawn_blocking(move || {
                store.app_agent_permission_command(AgentPermissionCommand::Sent(sent))
            })
            .await;
            if !matches!(kept, Ok(Ok(()))) {
                tracing::warn!("an app agent prompt was sent but its key was not kept");
            }
        }
        Ok(prompt_id)
    }

    /// An App's prompt to an agent, gated on stored permission. Under a key it happens once:
    /// a repeat gets the first answer, and the App stopping halfway stops nothing.
    pub(crate) async fn prompt_agent_for_app(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptAnswer, AppPromptFailure> {
        if request.key.is_none() {
            return self.gate_and_send_app_agent_prompt(request).await;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let _keyed = state.app_agent_prompts.keyed.lock().await;
            state.prompt_agent_once(request).await
        })
        .await
        .unwrap_or(Err(AppPromptFailure::Gate("PROMPT_FAILED")))
    }

    /// Under the `keyed` lock: the first answer again if this key was sent, else check permission and send.
    async fn prompt_agent_once(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptAnswer, AppPromptFailure> {
        if let Some(key) = request.key.clone() {
            let store = self.owned.durable_state_store.clone();
            let (owner, installation, agent) = request.permission_key();
            let sent = tokio::task::spawn_blocking(move || {
                store.app_agent_sent_prompt(&owner, &installation, &agent, &key)
            })
            .await
            .unwrap_or(Err("STORAGE_UNAVAILABLE"))
            .map_err(AppPromptFailure::Gate)?;
            if let Some(prompt_id) = sent {
                return Ok(AppPromptAnswer::Sent(prompt_id));
            }
        }
        self.gate_and_send_app_agent_prompt(request).await
    }

    async fn gate_and_send_app_agent_prompt(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptAnswer, AppPromptFailure> {
        match self
            .gate_app_agent_prompt(&request)
            .await
            .map_err(AppPromptFailure::Gate)?
        {
            AppPromptGate::Send => self
                .send_app_agent_prompt(request)
                .await
                .map(AppPromptAnswer::Sent)
                .map_err(AppPromptFailure::Send),
            AppPromptGate::Denied => Ok(AppPromptAnswer::Denied),
            AppPromptGate::NotAllowed => Ok(AppPromptAnswer::NotAllowed),
        }
    }
}

impl KernelRuntimeState {
    /// `ListAppAgentPermissions`, `RevokeAppAgentPermission` and `SetAppAgentPermission`: what the
    /// person allowed for one App, stored when they pick an agent and listed or revoked in
    /// Settings > Apps. Only the owner reaches this (`app_control_requests`).
    pub(crate) async fn app_agent_permission_request(
        &self,
        owner: String,
        installation: String,
        request: crate::local::LocalDaemonRequest,
    ) -> Result<crate::local::LocalDaemonResponse, crate::local::AppRequestErrorCode> {
        use crate::local::{
            AppAgentPermissionSummary, AppAgentPromptDecision as Wire, AppRequestErrorCode,
            LocalDaemonRequest, LocalDaemonResponse,
        };
        let revoke = match request {
            LocalDaemonRequest::RevokeAppAgentPermission(request) => Some(request.agent_id),
            LocalDaemonRequest::ListAppAgentPermissions(_) => None,
            LocalDaemonRequest::SetAppAgentPermission(request) => {
                let decision = match request.decision {
                    Wire::Always => AgentPromptDecision::Always,
                    Wire::Deny => AgentPromptDecision::Deny,
                };
                self.set_app_agent_permission(
                    &owner,
                    &installation,
                    request.agent_id,
                    decision,
                    request.machine,
                )
                .await?;
                None
            }
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        };
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let list_installation = installation.clone();
        let kept = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Some(agent_id) = revoke {
                store.app_agent_permission_command(AgentPermissionCommand::Revoke {
                    owner: owner.clone(),
                    installation: list_installation.clone(),
                    agent_id,
                })?;
            }
            store.app_agent_permissions(&owner, &list_installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|code| match code {
            "NOT_FOUND" => AppRequestErrorCode::NotFound,
            _ => AppRequestErrorCode::StorageUnavailable,
        })?;
        let permissions = kept
            .into_iter()
            .map(|permission| AppAgentPermissionSummary {
                agent_name: match permission.remote {
                    Some(remote) => remote.label,
                    None => self
                        .owned
                        .agent_store
                        .get_agent(&permission.agent_id)
                        .map(|_| self.app_prompt_agent_label(&permission.agent_id))
                        .unwrap_or_default(),
                },
                agent_id: permission.agent_id,
                decision: match permission.decision {
                    AgentPromptDecision::Always => Wire::Always,
                    AgentPromptDecision::Deny => Wire::Deny,
                },
                decided_at_ms: permission.decided_at_ms,
            })
            .collect();
        Ok(LocalDaemonResponse::AppAgentPermissions {
            installation_id: installation,
            permissions,
        })
    }

    /// Stores the person's permission for an App to message one exact agent (when picked).
    async fn set_app_agent_permission(
        &self,
        owner: &str,
        installation: &str,
        agent_id: String,
        decision: AgentPromptDecision,
        machine: Option<crate::local::AppAgentMachine>,
    ) -> Result<(), crate::local::AppRequestErrorCode> {
        use crate::local::AppRequestErrorCode;
        let remote = match machine {
            Some(machine) => self.remote_agent_for_app(owner, &agent_id, machine)?,
            None => None,
        };
        if remote.is_none() {
            self.resolve_app_prompt_target(owner, &agent_id, None)
                .map_err(|_| AppRequestErrorCode::NotFound)?;
        }
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let owner = owner.to_owned();
        let installation = installation.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store
                .active_app_release_trust_binding(&owner, &installation)
                .map_err(|_| AppRequestErrorCode::NotFound)?;
            store
                .app_agent_permission_command(AgentPermissionCommand::Keep {
                    owner,
                    installation,
                    permission: AgentPromptPermission {
                        agent_id,
                        decision,
                        decided_at_ms: crate::session::unix_epoch_ms(),
                        remote,
                    },
                })
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        Ok(())
    }
}
