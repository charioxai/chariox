// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1216: a card outlives the call that raised it.
//!
//! A blocking call that asks the person (a popup with `wait: true`, an App confirmation, an owner
//! wait) binds its card to an `owner_wait` source of the asking turn's work as it raises it. The
//! call still returns the answer it gets. A call that ends first (the provider dropped or timed
//! out the call, or the turn ended or was stopped) leaves the card open: its answer, expiry or
//! withdrawal reaches the agent's inbox once and wakes it. An asker with no running turn has no
//! work to own the answer, so its card still closes with its call.
use super::owner_wait::KIND;
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, WakeEnd};
use std::sync::atomic::{AtomicBool, Ordering};

pub type Resolution = Result<PendingInteractionResolution, tokio::sync::oneshot::error::RecvError>;

/// What the kernel does with an answer that arrives after the call: it returns the inbox payload
/// the agent reads (`status` and `message`, and any detail), or `None` to tell nothing.
pub type AfterCall = Box<
    dyn FnOnce(
            KernelRuntimeState,
            Resolution,
        ) -> futures_util::future::BoxFuture<'static, Option<serde_json::Value>>
        + Send,
>;

pub struct CardCall {
    state: KernelRuntimeState,
    room: String,
    card_id: String,
    /// The `owner_wait` wake the answer reaches the agent on once the call is gone.
    wake: Option<String>,
    /// The asking agent and the turn that raised the card.
    turn: Option<(String, String)>,
    receiver: Option<tokio::sync::oneshot::Receiver<PendingInteractionResolution>>,
    after_call: Option<AfterCall>,
    /// Set when a hot reload handed the waiting call to the next kernel.
    handed_over: Option<Arc<AtomicBool>>,
    /// The call itself told the agent where the answer arrives.
    released: bool,
}

impl KernelRuntimeState {
    /// Binds the open card `card_id` of `agent` to its turn's work, so it outlives the call.
    pub fn card_call(
        &self,
        room: &str,
        agent: Option<&str>,
        card_id: &str,
        label: &str,
        receiver: tokio::sync::oneshot::Receiver<PendingInteractionResolution>,
        handed_over: Option<Arc<AtomicBool>>,
    ) -> CardCall {
        let bound = agent.and_then(|agent| {
            self.bind_card_to_turn(room, agent, card_id, label)
                .unwrap_or_else(|error| {
                    tracing::warn!(interaction_id = card_id, error = %crate::secret_redaction::redact_secrets(&error.to_string()),
                        "card closes with its call: its answer could not be bound to the agent's work");
                    None
                })
        });
        let (wake, turn) = match bound {
            Some((wake, prompt)) => (Some(wake), agent.map(|agent| (agent.to_owned(), prompt))),
            None => (None, None),
        };
        CardCall {
            state: self.clone(),
            room: room.into(),
            card_id: card_id.into(),
            wake,
            turn,
            receiver: Some(receiver),
            after_call: None,
            handed_over,
            released: false,
        }
    }

    fn bind_card_to_turn(
        &self,
        room: &str,
        agent: &str,
        card_id: &str,
        label: &str,
    ) -> Result<Option<(String, String)>, DaemonError> {
        let Ok(task) = self.asking_task_for_turn(room, agent) else {
            return Ok(None);
        };
        let mut wake = super::tool_dispatch::agent_wakes::new_wake(
            &task,
            KIND,
            format!("{label}: waiting for the person"),
            crate::session::unix_epoch_ms(),
        );
        wake.state = "starting".into();
        wake.detail = serde_json::json!({ "interaction_id": card_id });
        self.arm_wake_source(&task, &wake)?;
        self.wake_sink(KIND).verified(&wake.id)?;
        let bound = self
            .owned
            .pending_interactions
            .write()
            .get_mut(card_id)
            .map(|pending| pending.answer_wake = Some(wake.id.clone()))
            .is_some();
        if !bound {
            // The card ended while its source was armed: nothing is left to wait on.
            self.settle_card_wake_quietly(&wake.id);
            return Ok(None);
        }
        Ok(Some((wake.id, task.prompt_id)))
    }

    /// Ends a card's source without telling the agent: the call returned the answer itself.
    fn settle_card_wake_quietly(&self, wake: &str) {
        match self
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::SettleSupersededWake { id: wake.into() })
        {
            Ok(crate::durable_state::agent_lifecycle::Outcome::Wakes(wakes)) => {
                if let Some(wake) = wakes.first() {
                    self.refresh_wake_projection(&wake.room_id);
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(wake_id = wake, error = %crate::secret_redaction::redact_secrets(&error.to_string()),
                    "answered card's source retained for scheduler reconciliation");
            }
        }
    }

    /// Tells the agent its call ended with the card still open, as context in its inbox.
    fn tell_card_still_open(&self, wake: &str) {
        let Ok(Some(wake)) = self.owned.durable_state_store.agent_wake(wake) else {
            return;
        };
        let card = wake.detail["interaction_id"].as_str().unwrap_or_default();
        let mut event = crate::durable_state::agent_lifecycle::occurrence(
            &wake.room_id,
            &wake.agent_id,
            &wake.id,
            &format!("{}-still-open", wake.id),
            "card_still_open",
            serde_json::json!({
                "task_id": wake.task_id,
                "interaction_id": card,
                "registration_id": wake.registration_id,
                "message": format!(
                    "Your call ended before the person answered card {card}. The card stays open; its answer arrives in your inbox (registration {}) and wakes you. Withdraw it with chariox.events.cancel_wake {card} if it is no longer needed.",
                    wake.registration_id
                ),
            }),
        );
        if wake.for_a_guest || wake.detail["for_a_guest"] == true {
            event.payload["for_a_guest"] = true.into();
        }
        if let Err(error) = self
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(event))
        {
            tracing::warn!(wake_id = %wake.id, error = %crate::secret_redaction::redact_secrets(&error.to_string()),
                "agent not told that its card stays open");
        }
    }

    fn report_card_answer(&self, wake: &str, payload: serde_json::Value) {
        let sink = self.wake_sink(KIND);
        if !sink.awaits_occurrence(wake) {
            return;
        }
        let summary = payload["message"].as_str().map(str::to_owned);
        let reported = sink.occurred(super::wake_driver::WakeOccurrence {
            wake_id: wake.into(),
            occurrence_id: format!("{wake}-answered"),
            kind: "owner_answer".into(),
            payload,
            summary,
            end: Some(WakeEnd::Succeeded),
        });
        if let Err(error) = reported {
            tracing::warn!(wake_id = wake, %error, "card answer could not reach the agent");
        }
    }
}

impl CardCall {
    /// The registration the agent can yield on, when the card is bound to its work.
    pub fn registration(&self) -> Option<String> {
        self.wake.as_ref().map(|wake| format!("completion-{wake}"))
    }

    pub fn after_call(mut self, after_call: AfterCall) -> Self {
        self.after_call = Some(after_call);
        self
    }

    /// Waits in the call for the card's end. Cancel-safe: a call dropped while it waits leaves
    /// the card to the agent's work. Once answered here, the card's source ends quietly with the
    /// call, unless the answer is delivered with `deliver`.
    pub async fn answer(&mut self) -> Resolution {
        let receiver = self
            .receiver
            .as_mut()
            .expect("a card call is answered once");
        let resolution = receiver.await;
        self.receiver = None;
        resolution
    }

    /// Whether the turn that raised the card still runs, so the call's result reaches the agent.
    /// A card not bound to a turn has only its call.
    pub fn turn_still_runs(&self) -> bool {
        self.turn.as_ref().is_none_or(|(agent, prompt)| {
            self.state
                .asking_task_for_turn(&self.room, agent)
                .is_ok_and(|task| task.prompt_id == *prompt)
        })
    }

    /// Delivers the answer to the agent's inbox: its turn ended while the call still waited.
    pub fn deliver(mut self, payload: serde_json::Value) {
        if let Some(wake) = self.wake.take() {
            self.state.report_card_answer(&wake, payload);
        }
    }

    /// Closes the card with the call: what it asks can no longer happen.
    pub fn close(mut self) {
        self.receiver = None;
        let _ = self
            .state
            .owned
            .timeout_runtime_interaction(&self.room, &self.card_id);
    }

    /// Ends the call with the card still open, the call's own result telling the agent so.
    pub fn release(mut self) {
        self.released = true;
    }
}

impl Drop for CardCall {
    fn drop(&mut self) {
        if self
            .handed_over
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            return;
        }
        let Some(receiver) = self.receiver.take() else {
            // The call heard the card's end: no card is left behind (no-op once answered).
            let _ = self
                .state
                .owned
                .timeout_runtime_interaction(&self.room, &self.card_id);
            if let Some(wake) = self.wake.take() {
                self.state.settle_card_wake_quietly(&wake);
            }
            return;
        };
        let stopping = self.state.owned.kernel_stopping.load(Ordering::SeqCst);
        let runtime = tokio::runtime::Handle::try_current()
            .ok()
            .filter(|_| !stopping);
        let wake = self.wake.take();
        let after_call = self.after_call.take();
        let Some(runtime) = runtime.filter(|_| wake.is_some() || after_call.is_some()) else {
            // No work owns the answer and nothing applies it (or the kernel is stopping, whose
            // rules end the card): the card ends with its call. No-op once it was answered.
            let _ = self
                .state
                .owned
                .timeout_runtime_interaction(&self.room, &self.card_id);
            return;
        };
        if let Some(wake) = wake.as_deref().filter(|_| !self.released) {
            self.state.tell_card_still_open(wake);
        }
        let state = self.state.clone();
        let card = self.card_id.clone();
        runtime.spawn(async move {
            let resolution = receiver.await;
            // The kernel is going away: the next kernel ends this wake as lost and tells the agent.
            if resolution.is_err() && state.owned.kernel_stopping.load(Ordering::SeqCst) {
                return;
            }
            let payload = match after_call {
                Some(after_call) => after_call(state.clone(), resolution).await,
                None => Some(answer_payload(&card, resolution)),
            };
            if let (Some(wake), Some(payload)) = (wake, payload) {
                state.report_card_answer(&wake, payload);
            }
        });
    }
}

/// How a card's end reads in the agent's inbox when the call that asked is gone.
pub fn answer_payload(card: &str, resolution: Resolution) -> serde_json::Value {
    match resolution {
        Ok(resolution) => {
            let status = super::tool_dispatch::popup_status(
                resolution.status,
                resolution.choice_id.as_deref(),
            );
            let message = match (resolution.status, resolution.reply.as_deref()) {
                ("answered", Some(reply)) => format!("The person answered card {card}: {reply}"),
                ("answered", None) => format!("The person answered card {card}."),
                (_, _) if resolution.is_timed_out() => {
                    format!("Card {card} expired before the person answered.")
                }
                (status, _) => format!("Card {card} closed without an answer ({status})."),
            };
            let mut payload = serde_json::json!({
                "interaction_id": card,
                "status": status,
                "choice_id": resolution.choice_id,
                "reply": resolution.reply,
                "message": message,
            });
            if !resolution.files.is_empty() {
                payload["files"] = serde_json::to_value(&resolution.files).unwrap_or_default();
            }
            payload
        }
        Err(_) => serde_json::json!({
            "interaction_id": card,
            "status": "withdrawn",
            "message": format!("Card {card} was withdrawn before the person answered."),
        }),
    }
}
