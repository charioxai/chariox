//! Row 1473: the first time an App prompts one of the person's agents, the person decides on one
//! card naming the App, the agent and what it will send: Allow once, Always or Deny. Always and
//! Deny are kept per App and agent (`durable_state::app_agent_permissions`) and the person revokes
//! them in Settings > Apps. While the card is open the App's prompts to that agent wait here; the
//! App's call never waits on a person. They are kept on disk too, so after a restart the person is
//! asked again. Only the person answers: no agent, not even one reaching the
//! Room, decides what an App may tell an agent.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::KernelRuntimeState;
use crate::durable_state::app_agent_permissions::{
    AgentPermissionCommand, AgentPromptDecision, AgentPromptPermission, HeldAppPrompt,
    SentAppPrompt,
};
use crate::session::{
    PromptOrigin, PromptQueueItem, PromptStatus, RuntimeInteraction, RuntimeInteractionChoice,
    RuntimeInteractionChoiceStyle,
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

/// The App a prompt comes from, as its verified manifest names it.
#[derive(Clone)]
pub(crate) struct AppPromptSender {
    pub(crate) owner: String,
    pub(crate) installation: String,
    pub(crate) app_id: String,
    pub(crate) app_display_name: String,
}

/// The App, the agent and the words a card shows.
pub(crate) struct AppAgentPromptRequest {
    pub(crate) sender: AppPromptSender,
    pub(crate) agent_id: String,
    pub(crate) agent_label: String,
    pub(crate) session_id: String,
    /// The words the App wrote, as the agent will receive them.
    pub(crate) text: String,
    pub(crate) prompt: PromptQueueItem,
    /// The App's own key for this prompt: a repeat under it is the same prompt.
    pub(crate) key: Option<String>,
    /// Set for a prompt that waited on a card before a restart: its record and its deadline.
    held: Option<(String, u64)>,
}

impl AppAgentPromptRequest {
    fn card_key(&self) -> CardKey {
        (
            self.sender.owner.clone(),
            self.sender.installation.clone(),
            self.agent_id.clone(),
        )
    }
}

type CardKey = (String, String, String);
/// A held prompt, its record on disk, the Room it goes to and the App's key for it.
struct HeldPrompt {
    id: Option<String>,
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

/// How a card ended.
enum CardOutcome {
    Answered(String),
    /// The person's time was over.
    Expired,
    /// It closed without the person: its prompts stay kept for the next start.
    Closed,
}

/// The open cards, by owner, installation and agent.
#[derive(Clone, Default)]
pub(crate) struct HeldAppPrompts {
    cards: Arc<std::sync::Mutex<BTreeMap<CardKey, OpenCard>>>,
    /// Held from looking a key up until its prompt is sent and remembered, so a repeat that
    /// arrives meanwhile finds the first one.
    pub(super) keyed: Arc<tokio::sync::Mutex<()>>,
    /// Set once the prompts that waited before this start wait again. No App prompts before.
    restored: Arc<tokio::sync::OnceCell<()>>,
}

impl KernelRuntimeState {
    /// Decides an App's prompt to an agent: sent, refused, or held on the person's card.
    async fn gate_app_agent_prompt(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptGate, &'static str> {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation, agent) = (
            request.sender.owner.clone(),
            request.sender.installation.clone(),
            request.agent_id.clone(),
        );
        let kept = tokio::task::spawn_blocking(move || {
            store.app_agent_permission(&owner, &installation, &agent, None)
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
        let key = request.card_key();
        if request.key.is_some() && self.holds_app_key(&key, &request.key)? {
            // A repeat of a waiting one adds nothing.
            return Ok(());
        }
        let kept_before = request.held.is_some();
        let (held_id, answer_by_ms) = match request.held.clone() {
            Some(held) => held,
            None => self.keep_held_prompt(&request).await?,
        };
        let held = self
            .join_or_open_card(key, request, held_id.clone(), answer_by_ms)
            .await;
        if held.is_err() && !kept_before {
            self.release_held_prompts(vec![held_id]).await;
        }
        held
    }

    fn holds_app_key(&self, card: &CardKey, key: &Option<String>) -> Result<bool, &'static str> {
        let cards = self
            .app_agent_prompts
            .cards
            .lock()
            .map_err(|_| "STORAGE_UNAVAILABLE")?;
        Ok(cards
            .get(card)
            .is_some_and(|open| open.prompts.iter().any(|held| &held.key == key)))
    }

    async fn join_or_open_card(
        &self,
        key: CardKey,
        request: AppAgentPromptRequest,
        held_id: String,
        answer_by_ms: u64,
    ) -> Result<(), &'static str> {
        let card_id = format!("app-agent-prompt-{}", uuid::Uuid::new_v4());
        {
            let mut held = self
                .app_agent_prompts
                .cards
                .lock()
                .map_err(|_| "STORAGE_UNAVAILABLE")?;
            if let Some(open) = held.get_mut(&key) {
                // One card per App and agent: a later prompt waits on the open one.
                if open.prompts.len() >= MAX_HELD {
                    return Err("LIMIT_EXCEEDED");
                }
                open.prompts.push(HeldPrompt {
                    id: Some(held_id),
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
                        id: Some(held_id),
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
                &request.sender.owner,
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
            let window = answer_by_ms.saturating_sub(crate::session::unix_epoch_ms());
            let answer = tokio::time::timeout(Duration::from_millis(window), receiver).await;
            let expired = crate::session::unix_epoch_ms() >= answer_by_ms;
            let outcome = match answer {
                Ok(Ok(answer)) if answer.status == "answered" => {
                    CardOutcome::Answered(answer.choice_id.unwrap_or_default())
                }
                Err(_) => CardOutcome::Expired,
                _ if expired => CardOutcome::Expired,
                // Chariox stops, or the Room went away: the next start asks again if it can.
                _ => CardOutcome::Closed,
            };
            // No-op once answered: closes a card that expired unanswered on every screen.
            let _ = state
                .owned
                .timeout_runtime_interaction(&session_id, &card_id);
            state.resolve_card(&key, &card_id, outcome).await;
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
        let mut released = Vec::new();
        for open in retired {
            let _ = self
                .owned
                .timeout_runtime_interaction(&open.session_id, &open.card_id);
            released.extend(open.prompts.into_iter().filter_map(|held| held.id));
        }
        if !released.is_empty() {
            let state = self.clone();
            tokio::spawn(async move { state.release_held_prompts(released).await });
        }
    }

    /// The person's answer, or how the card ended without one. A card retired meanwhile (the App
    /// was uninstalled) keeps and sends nothing.
    async fn resolve_card(&self, key: &CardKey, card_id: &str, outcome: CardOutcome) {
        let _keyed = self.app_agent_prompts.keyed.lock().await;
        let Some(held) = self.take_held(key, card_id) else {
            return;
        };
        let choice = match &outcome {
            CardOutcome::Answered(choice) => Some(choice.as_str()),
            CardOutcome::Expired => None,
            CardOutcome::Closed => return,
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
                        remote: None,
                    },
                })
            })
            .await;
            if !matches!(kept, Ok(Ok(()))) {
                tracing::warn!("the person's answer on an app agent prompt card was not kept");
            }
        }
        if !matches!(choice, Some(ALLOW_ONCE | ALWAYS)) {
            self.release_held_prompts(held.into_iter().filter_map(|held| held.id).collect())
                .await;
            return;
        }
        for mut prompt in held {
            let held_id = prompt.id.take();
            if let Err(error) = self.send_app_agent_prompt(key, prompt).await {
                tracing::warn!(%error, "an allowed app agent prompt could not be sent");
            }
            self.release_held_prompts(held_id.into_iter().collect())
                .await;
        }
    }

    /// Keeps a waiting prompt on disk before the App is told that it waits.
    async fn keep_held_prompt(
        &self,
        request: &AppAgentPromptRequest,
    ) -> Result<(String, u64), &'static str> {
        let held = HeldAppPrompt {
            id: uuid::Uuid::new_v4().to_string(),
            owner: request.sender.owner.clone(),
            installation: request.sender.installation.clone(),
            agent_id: request.agent_id.clone(),
            app_id: request.sender.app_id.clone(),
            app_display_name: request.sender.app_display_name.clone(),
            text: request.text.clone(),
            key: request.key.clone(),
            answer_by_ms: crate::session::unix_epoch_ms() + ANSWER_WINDOW.as_millis() as u64,
        };
        let kept = (held.id.clone(), held.answer_by_ms);
        let store = self.owned.durable_state_store.clone();
        tokio::task::spawn_blocking(move || {
            store.app_agent_permission_command(AgentPermissionCommand::Hold(held))
        })
        .await
        .map_err(|_| "STORAGE_UNAVAILABLE")??;
        Ok(kept)
    }

    async fn release_held_prompts(&self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let store = self.owned.durable_state_store.clone();
        let released = tokio::task::spawn_blocking(move || {
            store.app_agent_permission_command(AgentPermissionCommand::Release(ids))
        })
        .await;
        if !matches!(released, Ok(Ok(()))) {
            tracing::warn!("a settled app agent prompt is still kept as waiting");
        }
    }

    /// After a start, prompts that waited on the person's card wait on a new one. One whose agent
    /// is gone or whose time is over is dropped; one the person decided on meanwhile follows that.
    /// Run it in a task of its own.
    pub(crate) async fn restore_held_app_agent_prompts(&self) -> Result<(), &'static str> {
        self.app_agent_prompts
            .restored
            .get_or_try_init(|| async {
                let store = self.owned.durable_state_store.clone();
                let waiting = tokio::task::spawn_blocking(move || store.app_agent_held_prompts())
                    .await
                    .map_err(|_| "STORAGE_UNAVAILABLE")??;
                let _keyed = self.app_agent_prompts.keyed.lock().await;
                for held in waiting {
                    self.restore_held_app_agent_prompt(held).await;
                }
                Ok(())
            })
            .await
            .map(|_| ())
    }

    /// The runtime pump asks for it until it is done; the pump itself never waits on it.
    pub(super) fn schedule_held_app_agent_prompts(&self) {
        if self.app_agent_prompts.restored.initialized() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            if let Err(code) = state.restore_held_app_agent_prompts().await {
                tracing::warn!(code, "waiting app agent prompts could not be read yet");
            }
        });
    }

    async fn restore_held_app_agent_prompt(&self, held: HeldAppPrompt) {
        let id = held.id.clone();
        let sender = AppPromptSender {
            owner: held.owner,
            installation: held.installation,
            app_id: held.app_id,
            app_display_name: held.app_display_name,
        };
        let over = if held.answer_by_ms <= crate::session::unix_epoch_ms() {
            true
        } else {
            match self.app_agent_prompt(sender, &held.agent_id, None, &held.text, held.key) {
                Ok(mut request) => {
                    request.held = Some((id.clone(), held.answer_by_ms));
                    match self.prompt_agent_once(request).await {
                        Ok(AppPromptAnswer::Held) | Err(AppPromptFailure::Gate(_)) => false,
                        Ok(_) | Err(AppPromptFailure::Send(_)) => true,
                    }
                }
                Err((code, _)) => matches!(code, "AGENT_NOT_FOUND" | "AGENT_UNAVAILABLE"),
            }
        };
        if over {
            self.release_held_prompts(vec![id]).await;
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
            agent_label: self.app_prompt_agent_label(agent_id),
            agent_id: agent_id.to_owned(),
            session_id,
            text: text.to_owned(),
            prompt,
            key,
            held: None,
            sender,
        })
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
        if !self.app_agent_prompts.restored.initialized() {
            // In its own task: this App's deadline must not end it halfway.
            let state = self.clone();
            tokio::spawn(async move { state.restore_held_app_agent_prompts().await })
                .await
                .unwrap_or(Err("STORAGE_UNAVAILABLE"))
                .map_err(AppPromptFailure::Gate)?;
        }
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

    /// Under the `keyed` lock: the first answer again if this key was sent, else the prompt's way.
    async fn prompt_agent_once(
        &self,
        request: AppAgentPromptRequest,
    ) -> Result<AppPromptAnswer, AppPromptFailure> {
        if let Some(key) = request.key.clone() {
            let store = self.owned.durable_state_store.clone();
            let (owner, installation, agent) = request.card_key();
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
        let card_key = request.card_key();
        let held = HeldPrompt {
            id: None,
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
    /// `ListAppAgentPermissions`, `RevokeAppAgentPermission` and `SetAppAgentPermission`: what the
    /// person kept for one App, listed for Settings > Apps and ended there, and the answer they give
    /// while choosing an agent for the App. Only the owner reaches this (`app_control_requests`).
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
}

impl KernelRuntimeState {
    /// The person's answer before the App has anything to send. Messages that already wait on the
    /// first-use card for this agent follow it, and the card closes.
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
        let key = (owner.to_owned(), installation.to_owned(), agent_id);
        let (owner, installation, agent_id) = key.clone();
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
        let open = self.app_agent_prompts.cards.lock().ok().and_then(|cards| {
            cards
                .get(&key)
                .map(|open| (open.card_id.clone(), open.session_id.clone()))
        });
        if let Some((card_id, session_id)) = open {
            let choice = match decision {
                AgentPromptDecision::Always => ALWAYS,
                AgentPromptDecision::Deny => DENY,
            };
            self.resolve_card(&key, &card_id, CardOutcome::Answered(choice.to_owned()))
                .await;
            let _ = self
                .owned
                .timeout_runtime_interaction(&session_id, &card_id);
        }
        Ok(())
    }
}

#[cfg(test)]
impl KernelRuntimeState {
    /// What a stop of Chariox does to open cards.
    pub(crate) fn close_decisions_for_shutdown(&self) {
        self.owned.sweep_kernel_operation_interactions(true);
    }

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
        format!(
            "{APP_AGENT_PROMPT_OPERATION}{}",
            request.sender.installation
        ),
        title(&request.sender.app_display_name, &request.agent_label),
        message(
            &request.sender.app_display_name,
            &request.agent_label,
            &preview,
        ),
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
            sender: AppPromptSender {
                owner: "owner".into(),
                installation: "inst".into(),
                app_id: "com.chariox.todo".into(),
                app_display_name: "ToDo".into(),
            },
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
            held: None,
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
