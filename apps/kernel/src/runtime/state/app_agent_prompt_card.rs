//! Row 1473: the first time an App prompts one of the person's agents, the person decides on one
//! card naming the App, the agent and what it will send: Allow once, Always or Deny. Always and
//! Deny are kept per App and agent (`durable_state::app_agent_permissions`) and the person revokes
//! them in Settings > Apps. While the card is open the App's prompts to that agent wait here; the
//! App's call never waits on a person. Only the person answers: no agent, not even one reaching the
//! Room, decides what an App may tell an agent.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::KernelRuntimeState;
use crate::durable_state::app_agent_permissions::{
    AgentPermissionCommand, AgentPromptDecision, AgentPromptPermission, SentAppPrompt,
};
use crate::session::{
    PromptQueueItem, RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
};

/// Every card's kernel operation starts with this; it makes the card the person's alone.
pub(crate) const APP_AGENT_PROMPT_OPERATION: &str = "app-agent-prompt:";
pub(crate) const CARD_TYPE: &str = "app_agent_prompt";
pub(crate) const ALLOW_ONCE: &str = "allow_once";
pub(crate) const ALWAYS: &str = "always";
pub(crate) const DENY: &str = "deny";
/// An App usually prompts in the background, so the person may answer much later.
const ANSWER_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);
/// Prompts one card holds; later ones in the same window are dropped and the App told.
pub(crate) const MAX_HELD: usize = 20;
const PREVIEW_CHARS: usize = 400;

/// What happens to an App's prompt to one agent.
#[derive(Debug, PartialEq, Eq)]
enum AppPromptGate {
    /// The person said Always: send it.
    Send,
    /// The person said Deny.
    Denied,
    /// It waits on the person's card.
    Held,
}

/// What the App is told about its prompt.
#[derive(Debug)]
pub(crate) enum AppPromptAnswer {
    Sent(String),
    Denied,
    Held,
}

#[derive(Debug)]
pub(crate) enum AppPromptFailure {
    /// The person's decision could not be read or asked for.
    Gate(&'static str),
    Send(crate::DaemonError),
}

/// The App, the agent and the words a card shows.
pub(crate) struct AppAgentPromptRequest {
    pub(crate) owner: String,
    pub(crate) installation: String,
    pub(crate) app_display_name: String,
    pub(crate) agent_id: String,
    pub(crate) agent_label: String,
    pub(crate) session_id: String,
    /// The words the App wrote, as the agent will receive them.
    pub(crate) text: String,
    pub(crate) prompt: PromptQueueItem,
    /// The App's own key for this prompt: a repeat under it is the same prompt.
    pub(crate) key: Option<String>,
}

type CardKey = (String, String, String);
/// A held prompt, the Room it goes to and the App's key for it.
struct HeldPrompt {
    session_id: String,
    prompt: PromptQueueItem,
    key: Option<String>,
}

/// One open card and the prompts waiting on it. An answer applies only while its own card is
/// still here: uninstalling the App retires the card, so a late answer keeps and sends nothing.
struct OpenCard {
    card_id: String,
    session_id: String,
    prompts: Vec<HeldPrompt>,
}

/// The open cards, by owner, installation and agent.
#[derive(Clone, Default)]
pub(crate) struct HeldAppPrompts {
    cards: Arc<std::sync::Mutex<BTreeMap<CardKey, OpenCard>>>,
    /// Held from looking a key up until its prompt is sent and remembered, so a repeat that
    /// arrives meanwhile finds the first one.
    keyed: Arc<tokio::sync::Mutex<()>>,
}

impl KernelRuntimeState {
    /// Decides an App's prompt to an agent: sent, refused, or held on the person's card.
    async fn gate_app_agent_prompt(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptGate, &'static str> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation, agent) = (
            request.owner.clone(),
            request.installation.clone(),
            request.agent_id.clone(),
        );
        let kept = tokio::task::spawn_blocking(move || {
            store.app_agent_permission(&owner, &installation, &agent)
        })
        .await
        .map_err(|_| "STORAGE_UNAVAILABLE")??;
        match kept {
            Some(AgentPromptDecision::Always) => Ok(AppPromptGate::Send),
            Some(AgentPromptDecision::Deny) => Ok(AppPromptGate::Denied),
            None => self
                .hold_for_card(request)
                .await
                .map(|()| AppPromptGate::Held),
        }
    }

    /// How a card names an agent: the Assistant's name, or the agent and its Room.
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

    async fn hold_for_card(&self, request: AppAgentPromptRequest) -> Result<(), &'static str> {
        let key = (
            request.owner.clone(),
            request.installation.clone(),
            request.agent_id.clone(),
        );
        let card_id = format!("app-agent-prompt-{}", uuid::Uuid::new_v4());
        {
            let mut held = self
                .app_agent_prompts
                .cards
                .lock()
                .map_err(|_| "STORAGE_UNAVAILABLE")?;
            if let Some(open) = held.get_mut(&key) {
                // One card per App and agent: a later prompt waits on the open one, a repeat of a
                // waiting one adds nothing.
                if request.key.is_some() && open.prompts.iter().any(|held| held.key == request.key)
                {
                    return Ok(());
                }
                if open.prompts.len() >= MAX_HELD {
                    return Err("LIMIT_EXCEEDED");
                }
                open.prompts.push(HeldPrompt {
                    session_id: request.session_id,
                    prompt: request.prompt,
                    key: request.key,
                });
                return Ok(());
            }
            held.insert(
                key.clone(),
                OpenCard {
                    card_id: card_id.clone(),
                    session_id: request.session_id.clone(),
                    prompts: vec![HeldPrompt {
                        session_id: request.session_id.clone(),
                        prompt: request.prompt.clone(),
                        key: request.key.clone(),
                    }],
                },
            );
        }
        let interaction = card(&card_id, &request);
        let receiver = match self
            .create_kernel_operation_interaction(
                super::InteractionSurface::named(CARD_TYPE),
                &request.session_id,
                &request.owner,
                interaction,
            )
            .await
        {
            Ok(receiver) => receiver,
            Err(error) => {
                tracing::warn!(%error, "app agent prompt card could not be raised");
                self.take_held(&key, &card_id);
                return Err("PROMPT_FAILED");
            }
        };
        let state = self.clone();
        let session_id = request.session_id;
        tokio::spawn(async move {
            let answer = tokio::time::timeout(ANSWER_WINDOW, receiver).await;
            let choice = match answer {
                Ok(Ok(answer)) if answer.status == "answered" => answer.choice_id,
                _ => None,
            };
            // No-op once answered: closes a card that expired unanswered on every screen.
            let _ = state
                .owned
                .timeout_runtime_interaction(&session_id, &card_id);
            state.resolve_card(&key, &card_id, choice.as_deref()).await;
        });
        Ok(())
    }

    /// The prompts waiting on this card, if the card is still the open one for its App and agent.
    fn take_held(&self, key: &CardKey, card_id: &str) -> Option<Vec<HeldPrompt>> {
        let mut held = self.app_agent_prompts.cards.lock().ok()?;
        if held.get(key)?.card_id != card_id {
            return None;
        }
        held.remove(key).map(|open| open.prompts)
    }

    /// Uninstalling an App closes its open cards on every screen and drops what waited on them.
    pub(crate) fn retire_app_agent_prompt_cards(&self, owner: &str, installation: &str) {
        let retired: Vec<OpenCard> = match self.app_agent_prompts.cards.lock() {
            Ok(mut held) => {
                let keys: Vec<CardKey> = held
                    .keys()
                    .filter(|(card_owner, card_installation, _)| {
                        card_owner == owner && card_installation == installation
                    })
                    .cloned()
                    .collect();
                keys.iter().filter_map(|key| held.remove(key)).collect()
            }
            Err(_) => return,
        };
        for open in retired {
            let _ = self
                .owned
                .timeout_runtime_interaction(&open.session_id, &open.card_id);
        }
    }

    /// The person's answer, or none when the card expired or closed unanswered. A card retired
    /// meanwhile (the App was uninstalled) keeps and sends nothing.
    async fn resolve_card(&self, key: &CardKey, card_id: &str, choice: Option<&str>) {
        let _keyed = self.app_agent_prompts.keyed.lock().await;
        let Some(held) = self.take_held(key, card_id) else {
            return;
        };
        let kept = match choice {
            Some(ALWAYS) => Some(AgentPromptDecision::Always),
            Some(DENY) => Some(AgentPromptDecision::Deny),
            _ => None,
        };
        if let Some(decision) = kept {
            let store = self.owned.durable_state_store.clone();
            let (owner, installation, agent_id) = key.clone();
            let kept = tokio::task::spawn_blocking(move || {
                store.app_agent_permission_command(AgentPermissionCommand::Keep {
                    owner,
                    installation,
                    permission: AgentPromptPermission {
                        agent_id,
                        decision,
                        decided_at_ms: crate::session::unix_epoch_ms(),
                    },
                })
            })
            .await;
            if !matches!(kept, Ok(Ok(()))) {
                tracing::warn!("the person's answer on an app agent prompt card was not kept");
            }
        }
        if !matches!(choice, Some(ALLOW_ONCE | ALWAYS)) {
            return;
        }
        for prompt in held {
            if let Err(error) = self.send_app_agent_prompt(key, prompt).await {
                tracing::warn!(%error, "an allowed app agent prompt could not be sent");
            }
        }
    }

    /// Sends one prompt and remembers it under the App's key, if it has one.
    async fn send_app_agent_prompt(
        &self,
        (owner, installation, agent_id): &CardKey,
        held: HeldPrompt,
    ) -> Result<String, crate::DaemonError> {
        let prompt_id = self
            .submit_app_agent_prompt(held.session_id, held.prompt)
            .await?;
        if let Some(key) = held.key {
            let store = self.owned.durable_state_store.clone();
            let sent = SentAppPrompt {
                owner: owner.clone(),
                installation: installation.clone(),
                agent_id: agent_id.clone(),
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

    /// An App's prompt to an agent, from the person's decision to the agent's queue. Under a key
    /// it happens once: a repeat gets the first answer, and the App stopping halfway stops nothing.
    pub(crate) async fn prompt_agent_for_app(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptAnswer, AppPromptFailure> {
        let Some(key) = request.key.clone() else {
            return self.gate_and_send_app_agent_prompt(request).await;
        };
        let state = self.clone();
        tokio::spawn(async move {
            let _keyed = state.app_agent_prompts.keyed.lock().await;
            let store = state.owned.durable_state_store.clone();
            let (owner, installation, agent) = (
                request.owner.clone(),
                request.installation.clone(),
                request.agent_id.clone(),
            );
            let sent = tokio::task::spawn_blocking(move || {
                store.app_agent_sent_prompt(&owner, &installation, &agent, &key)
            })
            .await
            .unwrap_or(Err("STORAGE_UNAVAILABLE"))
            .map_err(AppPromptFailure::Gate)?;
            match sent {
                Some(prompt_id) => Ok(AppPromptAnswer::Sent(prompt_id)),
                None => state.gate_and_send_app_agent_prompt(request).await,
            }
        })
        .await
        .unwrap_or(Err(AppPromptFailure::Gate("PROMPT_FAILED")))
    }

    async fn gate_and_send_app_agent_prompt(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptAnswer, AppPromptFailure> {
        let card_key = (
            request.owner.clone(),
            request.installation.clone(),
            request.agent_id.clone(),
        );
        let held = HeldPrompt {
            session_id: request.session_id.clone(),
            prompt: request.prompt.clone(),
            key: request.key.clone(),
        };
        match self
            .gate_app_agent_prompt(request)
            .await
            .map_err(AppPromptFailure::Gate)?
        {
            AppPromptGate::Send => self
                .send_app_agent_prompt(&card_key, held)
                .await
                .map(AppPromptAnswer::Sent)
                .map_err(AppPromptFailure::Send),
            AppPromptGate::Denied => Ok(AppPromptAnswer::Denied),
            AppPromptGate::Held => Ok(AppPromptAnswer::Held),
        }
    }
}

impl KernelRuntimeState {
    /// `ListAppAgentPermissions` and `RevokeAppAgentPermission`: what the person kept for one App,
    /// listed for Settings > Apps, and ended there. Only the owner reaches this (`app_control_requests`).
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
                agent_name: self
                    .owned
                    .agent_store
                    .get_agent(&permission.agent_id)
                    .map(|_| self.app_prompt_agent_label(&permission.agent_id))
                    .unwrap_or_default(),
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
}

#[cfg(test)]
impl KernelRuntimeState {
    /// The person (the card's operation owner) answers a first-use card, as their terminal would.
    pub(crate) fn answer_app_agent_prompt_card(
        &self,
        session_id: &str,
        card_id: &str,
        choice: &str,
        person: &str,
    ) -> Result<(), crate::error::DaemonError> {
        self.owned
            .resolve_runtime_interaction(session_id, card_id, choice, None, Some(person), false)
            .map(|_| ())
    }
}

/// Is this card one only the person answers?
pub(crate) fn is_app_agent_prompt_operation(operation: &str) -> bool {
    operation.starts_with(APP_AGENT_PROMPT_OPERATION)
}

fn card(card_id: &str, request: &AppAgentPromptRequest) -> RuntimeInteraction {
    let preview: String = request.text.chars().take(PREVIEW_CHARS).collect();
    let preview = if preview.len() < request.text.len() {
        format!("{preview}…")
    } else {
        preview
    };
    RuntimeInteraction::for_kernel_operation(
        card_id.to_owned(),
        format!("{APP_AGENT_PROMPT_OPERATION}{}", request.installation),
        title(&request.app_display_name, &request.agent_label),
        message(&request.app_display_name, &request.agent_label, &preview),
        vec![
            RuntimeInteractionChoice::new(
                ALLOW_ONCE,
                "Allow once",
                ALLOW_ONCE,
                Some(RuntimeInteractionChoiceStyle::Primary),
            )
            .with_description("Send this message"),
            RuntimeInteractionChoice::new(ALWAYS, "Always", ALWAYS, None)
                .with_description("Let this App message this agent from now on"),
            RuntimeInteractionChoice::new(
                DENY,
                "Deny",
                DENY,
                Some(RuntimeInteractionChoiceStyle::Danger),
            )
            .with_description("Don't send it, and refuse this App's messages to this agent"),
        ],
    )
    .with_card_type(CARD_TYPE)
}

fn title(app: &str, agent: &str) -> String {
    format!("Let {app} message {agent}?")
}

fn message(app: &str, agent: &str, preview: &str) -> String {
    format!("{app} wants to send {agent} this message:\n{preview}\nYou can change this in Settings > Apps.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_words_are_its_registered_copy() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../docs/runtime-card-types.json"))
                .unwrap();
        let copy = registry
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["type"] == CARD_TYPE)
            .map(|entry| &entry["copy"])
            .expect("the card type is registered");
        let word = |key: &str| {
            copy[key]
                .as_str()
                .unwrap_or_else(|| panic!("{key} is registered copy"))
        };
        let fill = |text: &str| {
            text.replace("{app}", "ToDo")
                .replace("{agent}", "Planner in Ops")
                .replace("{text}", "Todo due now")
        };
        let request = AppAgentPromptRequest {
            owner: "owner".into(),
            installation: "inst".into(),
            app_display_name: "ToDo".into(),
            agent_id: "agent".into(),
            agent_label: "Planner in Ops".into(),
            session_id: "room".into(),
            text: "Todo due now".into(),
            prompt: PromptQueueItem::new(
                "prompt",
                "attachment",
                "agent",
                "Todo due now",
                crate::session::PromptStatus::Queued,
            ),
            key: None,
        };
        let card = card("app-agent-prompt-1", &request);
        assert_eq!(card.title(), Some(fill(word("title")).as_str()));
        assert_eq!(card.message(), fill(word("message")));
        assert_eq!(card.card_type(), CARD_TYPE);
        assert!(card
            .kernel_operation_id()
            .is_some_and(is_app_agent_prompt_operation));
        let choices: Vec<_> = card
            .choices()
            .iter()
            .map(|choice| (choice.id(), choice.label(), choice.description()))
            .collect();
        assert_eq!(
            choices,
            [
                (
                    ALLOW_ONCE,
                    word("allow_once"),
                    Some(word("allow_once_description"))
                ),
                (ALWAYS, word("always"), Some(word("always_description"))),
                (DENY, word("deny"), Some(word("deny_description"))),
            ]
        );
    }
}
