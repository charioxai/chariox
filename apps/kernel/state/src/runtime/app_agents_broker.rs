//! Broker methods for App-originated person notifications (`host.notify_person`)
//! and agent listing/prompting (`agents.list`, `agents.prompt`) (Row 1403).
//!
//! - `host.notify_person {title, body?, tag?}` -> `{ok: true, noticeId}`
//! - `agents.list {}` -> `{items: [{id, kind, name, roomId, roomName, machineName, status}]}`
//! - `agents.prompt {targetId, kind?, roomId?, machineId?, text, idempotencyKey?}` -> `{ok: true, promptId}`
//!   once the person picked that agent for this App; `PERMISSION_REQUIRED` when the person has not
//!   allowed it in the picker, and `PERMISSION_DENIED` if denied. A repeat under the same
//!   `idempotencyKey` sends nothing and gets the first answer. With another machine's `machineId`:
//!   `MACHINE_UNREACHABLE` (retryable) while it is off.
//!
//! `agents.*` requires signed manifest `capabilities.agents` (`read`/`select`/`activate`
//! to list; `activate` to prompt). App identity (`displayName`, `appId`) always comes
//! from the verified signed manifest, never from request fields.
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_operation_budget::AppOperationBudget;
use super::state::app_agent_prompt_card::{AppPromptAnswer, AppPromptFailure, AppPromptSender};
use super::state::app_agent_remote_prompt::RemotePromptTarget;
use crate::agent::AgentState;
use crate::durable_state::{StoredNotice, APP_NOTIFY_NOTICE_PREFIX};
use crate::local::PersonInboxPriority;
use crate::session::SessionStatus;
use chariox_app_package::AssetAccess;
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const MAX_NOTICE_TITLE_BYTES: usize = 256;
pub const MAX_NOTICE_BODY_BYTES: usize = 4 * 1024;
pub const MAX_NOTICE_TAG_BYTES: usize = 128;
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 256;
pub const MAX_AGENT_PROMPT_BYTES: usize = 32 * 1024;

#[derive(Clone)]
pub struct AppAgentsBroker {
    pub owner: String,
    pub installation: String,
    pub app_id: String,
    pub app_display_name: String,
    pub declared: Vec<AssetAccess>,
    pub host: RoutingHostSlot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotifyPersonParams {
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListAgentsParams {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptAgentParams {
    pub target_id: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub room_id: Option<String>,
    /// The machine the agent is on, as `chariox.ui.pickAgent` gave it. Absent: this one.
    #[serde(default)]
    pub machine_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

impl AppAgentsBroker {
    pub fn new(
        owner: String,
        installation: String,
        app_id: String,
        app_display_name: String,
        declared: Vec<AssetAccess>,
        host: RoutingHostSlot,
    ) -> Self {
        Self {
            owner,
            installation,
            app_id,
            app_display_name,
            declared,
            host,
        }
    }

    pub fn allows_list(&self) -> bool {
        self.declared.iter().any(|access| {
            matches!(
                access,
                AssetAccess::Read | AssetAccess::Select | AssetAccess::Activate
            )
        })
    }

    pub fn allows_prompt(&self) -> bool {
        self.declared.contains(&AssetAccess::Activate)
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        let budget = AppOperationBudget::from_broker(&request);
        budget
            .check()
            .map_err(|_| error("APP_OPERATION_STOPPED", "App operation stopped", false))?;
        let host = self.host.get().ok_or_else(|| {
            error(
                "HOST_UNAVAILABLE",
                "Kernel runtime host is unavailable",
                true,
            )
        })?;
        match request.method.as_str() {
            "host.notify_person" => self.notify_person(&host.state, request.params),
            "agents.list" => self.list_agents(&host.state, request.params),
            "agents.prompt" => {
                self.prompt_agent(&host.state, request.params, request.deadline)
                    .await
            }
            _ => Err(error(
                "METHOD_UNAVAILABLE",
                "App capability is unavailable",
                false,
            )),
        }
    }

    pub fn notify_person(
        &self,
        state: &super::state::KernelRuntimeState,
        params: Value,
    ) -> Result<Value, RemoteError> {
        let input: NotifyPersonParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid notify_person arguments", false))?;
        let title = input.title.trim();
        if title.is_empty() || title.contains('\n') || title.contains('\r') {
            return Err(error(
                "INVALID_ARGUMENT",
                "Notification title must be a single non-empty line",
                false,
            ));
        }
        if title.len() > MAX_NOTICE_TITLE_BYTES {
            return Err(error(
                "LIMIT_EXCEEDED",
                "Notification title exceeds length limit",
                false,
            ));
        }
        let body = match input.body {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.len() > MAX_NOTICE_BODY_BYTES {
                    return Err(error(
                        "LIMIT_EXCEEDED",
                        "Notification body exceeds length limit",
                        false,
                    ));
                }
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };
        let tag = match input.tag {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.len() > MAX_NOTICE_TAG_BYTES || trimmed.chars().any(char::is_control) {
                    return Err(error(
                        "INVALID_ARGUMENT",
                        "Notification tag is invalid or exceeds length limit",
                        false,
                    ));
                }
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };

        let created_at_ms = crate::session::unix_epoch_ms();
        let stamped_title = stamp_app_title(&self.app_display_name, title);
        let agent_id = format!("{APP_NOTIFY_NOTICE_PREFIX}{}", self.installation);
        let notice_id = if let Some(tag) = tag {
            let digest = format!("{:x}", Sha256::digest(tag.as_bytes()));
            let card_id = format!(
                "{APP_NOTIFY_NOTICE_PREFIX}{}:{}",
                self.installation,
                &digest[..16]
            );
            state
                .durable_state_store()
                .replace_person_notice(StoredNotice {
                    card_id: card_id.clone(),
                    owner_user_id: self.owner.clone(),
                    session_id: String::new(),
                    agent_id,
                    title: stamped_title,
                    body,
                    link: None,
                    priority: PersonInboxPriority::Normal,
                    created_at_ms,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                })
                .map_err(|_| {
                    error(
                        "STORAGE_UNAVAILABLE",
                        "Could not store person notification",
                        true,
                    )
                })?;
            card_id
        } else {
            let card_id = format!(
                "{APP_NOTIFY_NOTICE_PREFIX}{created_at_ms}_{:016x}",
                rand::random::<u64>()
            );
            let stored = state
                .durable_state_store()
                .record_person_notice(StoredNotice {
                    card_id,
                    owner_user_id: self.owner.clone(),
                    session_id: String::new(),
                    agent_id,
                    title: stamped_title,
                    body,
                    link: None,
                    priority: PersonInboxPriority::Normal,
                    created_at_ms,
                    read: false,
                    seen_at_ms: None,
                    folded: 0,
                })
                .map_err(|_| {
                    error(
                        "STORAGE_UNAVAILABLE",
                        "Could not store person notification",
                        true,
                    )
                })?;
            stored.card_id
        };
        state.record_person_inbox_change();
        Ok(json!({
            "ok": true,
            "noticeId": notice_id,
        }))
    }

    pub fn list_agents(
        &self,
        state: &super::state::KernelRuntimeState,
        params: Value,
    ) -> Result<Value, RemoteError> {
        if !self.allows_list() {
            return Err(error(
                "CAPABILITY_DENIED",
                "Only an App from Chariox that declares capabilities.agents may list agents",
                false,
            ));
        }
        let _input: ListAgentsParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid agents.list arguments", false))?;

        let sessions = state
            .list_inbox_session_snapshots()
            .into_iter()
            .filter(|session| {
                session.status() != SessionStatus::Ended
                    && state.acts_for_room_owner(session, &self.owner)
            })
            .collect::<Vec<_>>();

        let machine_name = state
            .machine_name()
            .map(|name| name.trim().to_owned())
            .unwrap_or_default();

        let mut items = Vec::new();
        for session in sessions {
            if let Some(assistant) = session.assistant() {
                let Some(agent) = session.agents().iter().find(|agent| {
                    !agent.archived() && !agent.hidden() && agent.parent_agent_id().is_none()
                }) else {
                    continue;
                };
                let name = match assistant.name.trim() {
                    "" => "Assistant".to_owned(),
                    trimmed => trimmed.to_owned(),
                };
                let status = if session.active_prompt_for_agent(agent.id()).is_some() {
                    "working"
                } else if agent.state() == AgentState::Error {
                    "error"
                } else if session.agent_is_waiting(agent.id())
                    || !session.active_interactions().is_empty()
                {
                    "waiting"
                } else {
                    "idle"
                };
                let sort_tier: u8 = if assistant.is_default() { 0 } else { 1 };
                items.push((
                    sort_tier,
                    String::new(),
                    name.to_ascii_lowercase(),
                    agent.id().to_owned(),
                    json!({
                        "id": agent.id(),
                        "kind": "assistant",
                        "name": name,
                        "roomId": session.id(),
                        "roomName": "",
                        "machineName": machine_name,
                        "status": status,
                    }),
                ));
                continue;
            }

            let room_name = session.alias().unwrap_or(session.id()).to_owned();
            for agent in session.agents() {
                if agent.archived() || agent.hidden() || agent.parent_agent_id().is_some() {
                    continue;
                }
                let name = agent
                    .alias()
                    .map(str::to_owned)
                    .unwrap_or_else(|| agent.agent_ref().to_owned());
                let status = if session.active_prompt_for_agent(agent.id()).is_some() {
                    "working"
                } else if agent.state() == AgentState::Error {
                    "error"
                } else if session.agent_is_waiting(agent.id()) {
                    "waiting"
                } else {
                    "idle"
                };
                items.push((
                    2u8,
                    room_name.to_ascii_lowercase(),
                    name.to_ascii_lowercase(),
                    agent.id().to_owned(),
                    json!({
                        "id": agent.id(),
                        "kind": "agent",
                        "name": name,
                        "roomId": session.id(),
                        "roomName": room_name,
                        "machineName": machine_name,
                        "status": status,
                    }),
                ));
            }
        }
        items.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.cmp(&right.2))
                .then_with(|| left.3.cmp(&right.3))
        });
        let items = items.into_iter().map(|entry| entry.4).collect::<Vec<_>>();
        Ok(json!({ "items": items }))
    }

    pub async fn prompt_agent(
        &self,
        state: &super::state::KernelRuntimeState,
        params: Value,
        deadline: tokio::time::Instant,
    ) -> Result<Value, RemoteError> {
        if !self.allows_prompt() {
            return Err(error(
                "CAPABILITY_DENIED",
                "Only an App from Chariox that declares capabilities.agents with \"activate\" may prompt agents",
                false,
            ));
        }
        let input: PromptAgentParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid agents.prompt arguments", false))?;
        let target_id = input.target_id.trim();
        let text = input.text.trim();
        if target_id.is_empty() || text.is_empty() {
            return Err(error(
                "INVALID_ARGUMENT",
                "targetId and text must be non-empty",
                false,
            ));
        }
        if text.len() > MAX_AGENT_PROMPT_BYTES {
            return Err(error(
                "LIMIT_EXCEEDED",
                "Prompt text exceeds length limit",
                false,
            ));
        }
        if input
            .idempotency_key
            .as_deref()
            .is_some_and(|key| key.is_empty() || key.len() > MAX_IDEMPOTENCY_KEY_BYTES)
        {
            return Err(error(
                "INVALID_ARGUMENT",
                "idempotencyKey must be 1 to 256 bytes",
                false,
            ));
        }
        if let Some(kind) = input.kind.as_deref() {
            if !matches!(kind, "assistant" | "agent") {
                return Err(error(
                    "INVALID_ARGUMENT",
                    "kind must be \"assistant\" or \"agent\"",
                    false,
                ));
            }
        }

        let sender = AppPromptSender {
            owner: self.owner.clone(),
            installation: self.installation.clone(),
            app_id: self.app_id.clone(),
            app_display_name: self.app_display_name.clone(),
        };
        if let Some(machine) = input
            .machine_id
            .as_deref()
            .map(str::trim)
            .filter(|machine| !machine.is_empty() && !state.is_this_machine(machine))
        {
            let room = input.room_id.as_deref().map(str::trim).unwrap_or_default();
            if room.is_empty() {
                return Err(error(
                    "INVALID_ARGUMENT",
                    "roomId is required for an agent on another machine",
                    false,
                ));
            }
            let sent = state.prompt_agent_on_machine(
                sender,
                RemotePromptTarget {
                    kernel: machine.to_owned(),
                    room: room.to_owned(),
                    agent: target_id.to_owned(),
                },
                text.to_owned(),
                input.idempotency_key,
            );
            return match tokio::time::timeout_at(deadline, sent).await {
                Ok(Ok(prompt_id)) => Ok(json!({ "ok": true, "promptId": prompt_id })),
                Ok(Err(failure)) => Err(error(
                    failure.code(),
                    failure.message(),
                    failure.retryable(),
                )),
                Err(_) => Err(error(
                    "APP_OPERATION_STOPPED",
                    "App operation timed out",
                    true,
                )),
            };
        }
        let prompt = state
            .app_agent_prompt(
                sender,
                target_id,
                input.room_id.as_deref(),
                text,
                input.idempotency_key,
            )
            .map_err(|(code, message)| error(code, message, false))?;

        // Picking an agent for the App stores permission for that exact agent; unpermitted prompts are refused directly.
        let answer = tokio::time::timeout_at(deadline, state.prompt_agent_for_app(prompt))
            .await
            .map_err(|_| error("APP_OPERATION_STOPPED", "App operation timed out", false))?
            .map_err(|failure| match failure {
                AppPromptFailure::Gate(code) => error(
                    code,
                    "The permission could not be checked. Try again.",
                    true,
                ),
                AppPromptFailure::Send(err) => error("PROMPT_FAILED", &err.to_string(), true),
            })?;
        match answer {
            AppPromptAnswer::Sent(prompt_id) => Ok(json!({ "ok": true, "promptId": prompt_id })),
            AppPromptAnswer::NotAllowed => Err(error(
                "PERMISSION_REQUIRED",
                "You haven't allowed this App to message this agent. Choose the agent in the App again.",
                false,
            )),
            AppPromptAnswer::Denied => Err(error(
                "PERMISSION_DENIED",
                "The person doesn't let this App message this agent; they can change it in Settings > Apps",
                false,
            )),
        }
    }
}

pub fn stamp_app_title(app_display_name: &str, title: &str) -> String {
    let prefix = format!("{app_display_name}: ");
    if title.starts_with(&prefix) {
        title.to_owned()
    } else {
        format!("{prefix}{title}")
    }
}

pub fn error(code: &str, message: &str, retryable: bool) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}
