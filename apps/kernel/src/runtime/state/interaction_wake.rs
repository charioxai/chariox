//! MP-08 / MP-09 / MP-10 / MP-11: task-owned questions use the ordinary wake ledger.
use super::wake_driver::{Cancel, Liveness, Recovery, WakeDriver};
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, AgentWake, Operation, WakeEnd,
};
use crate::session::RuntimeInteraction;

pub(super) const KIND: &str = "interaction";

pub(super) struct InteractionWakeDriver {
    owned: KernelRuntimeOwnedState,
}

fn question(wake: &AgentWake) -> Result<RuntimeInteraction, DaemonError> {
    let interaction: RuntimeInteraction = serde_json::from_value(wake.detail.clone())
        .map_err(|_| ledger::error("question wake detail is unreadable"))?;
    if interaction.id() != wake.id
        || interaction.agent_id() != Some(wake.agent_id.as_str())
        || interaction.asking_task_id() != Some(wake.task_id.as_str())
    {
        return Err(ledger::error("question wake binding is invalid"));
    }
    Ok(interaction)
}

fn question_type(interaction: &RuntimeInteraction) -> &'static str {
    crate::session::task_question_card_type(
        interaction.id(),
        interaction.secret_request().is_some(),
        interaction.view().is_some(),
    )
}

impl WakeDriver for InteractionWakeDriver {
    fn kind(&self) -> &'static str {
        KIND
    }
    fn arm(&self, wake: &AgentWake) -> Result<(), DaemonError> {
        let interaction = question(wake)?;
        if !self
            .owned
            .pending_interactions
            .write()
            .get(&wake.id)
            .is_some_and(|p| p.belongs_to(&self.owned.session_store))
        {
            let (tx, _rx) = tokio::sync::oneshot::channel();
            self.owned.register_runtime_interaction(
                crate::runtime::state::runtime_interaction_owned_state::InteractionRequest(
                    super::InteractionSurface::named(question_type(&interaction)),
                    interaction,
                ),
                &wake.room_id,
                tx,
                None,
                None,
                None,
            )?;
        }
        let registered = self
            .owned
            .pending_interactions
            .write()
            .get(&wake.id)
            .cloned()
            .filter(|p| {
                p.belongs_to(&self.owned.session_store)
                    && p.async_task_id.as_deref() == Some(wake.task_id.as_str())
            })
            .ok_or_else(|| ledger::error("asking task ended before the question was registered"))?;
        if !self.owned.agent_interaction_is_live(&registered) {
            return Err(ledger::error("asking task ended before question recovery"));
        }
        let current = self
            .owned
            .durable_state_store
            .agent_wake(&wake.id)?
            .ok_or_else(|| ledger::error("question wake unavailable"))?;
        if current.state == "starting" {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::WakeVerified {
                    id: wake.id.clone(),
                    now: crate::session::unix_epoch_ms(),
                })?;
        } else if current.state != "running" {
            return Err(ledger::error("question is no longer pending"));
        }
        if let Err(error) = self
            .owned
            .hand_on_decision_at_raise(&wake.room_id, &wake.id)
        {
            tracing::warn!(interaction_id=%wake.id, error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                "question keeps its holder at raise");
        }
        Ok(())
    }
    fn cancel(&self, wake: &AgentWake) -> Result<Cancel, DaemonError> {
        self.owned.remove_async_question(
            wake,
            "Question withdrawn because the asking agent or its wait was cancelled",
        )?;
        Ok(Cancel::Done)
    }
    fn recover(&self, wake: &AgentWake) -> Recovery {
        // What a payment card approves lives only in kernel memory, so its Allow could approve
        // nothing after a restart: the card is withdrawn and the agent asks again.
        if super::vault_use::is_vault_payment_decision(&wake.id)
            && !self.owned.vault_payment_asked(&wake.id)
        {
            return Recovery::Lost(
                "the payment ask ended with the restart; fill the card again to ask again".into(),
            );
        }
        if wake
            .next_due_ms
            .is_some_and(|deadline| deadline <= crate::session::unix_epoch_ms())
        {
            let _ = self
                .owned
                .remove_async_question(wake, "Question timed out while the kernel was offline");
            return Recovery::Lost("the question expired before anyone answered".into());
        }
        if let Err(error) = self.arm(wake) {
            return Recovery::Lost(error.to_string());
        }
        Recovery::Reattached
    }
    fn liveness(&self, wake: &AgentWake) -> Liveness {
        match question(wake) {
            Ok(_) => Liveness::Live,
            Err(error) => Liveness::Lost(error.to_string()),
        }
    }
}

impl KernelRuntimeState {
    pub(crate) fn with_interaction_answerer(
        &self,
        caller: &crate::runtime::command::KernelCaller,
    ) -> Self {
        let mut state = self.clone();
        state.interaction_answerer = Some(caller.clone());
        state
    }

    pub(super) fn schedule_question_answer_delivery(&self, id: &str) -> Result<(), DaemonError> {
        if let Some(wake) = self.owned.durable_state_store.agent_wake(id)? {
            if wake.kind == KIND && wake.state == "exited" {
                self.schedule_wake_delivery(&wake);
            }
        }
        Ok(())
    }

    pub(super) fn register_interaction_wake_driver(&mut self) {
        let driver = Arc::new(InteractionWakeDriver {
            owned: self.owned.clone(),
        });
        let source: Arc<dyn WakeDriver> = driver.clone();
        self.owned
            .agent_wakes
            .drivers
            .register_weak(Arc::downgrade(&source));
        self.interaction_wake_driver = Some(driver);
    }

    pub(super) fn arm_interaction_wake(
        &self,
        room: &str,
        agent: &str,
        interaction: RuntimeInteraction,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let task = self.asking_task_for_turn(room, agent)?;
        self.arm_interaction_wake_for_task(&task, interaction)
    }

    pub(super) fn asking_task_for_turn(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<AgentTaskExecution, DaemonError> {
        if !self.room_agent_tools_enabled() {
            return Err(ledger::error("async questions require Room event tools"));
        }
        let session = self.owned.session_store.get_session(room)?;
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .filter(|p| p.status() == crate::session::PromptStatus::Running)
            .ok_or_else(|| ledger::error("async question requires a running turn"))?;
        self.owned
            .durable_state_store
            .agent_turn_task(room, agent, prompt.id())?
            .ok_or_else(|| ledger::error("asking task unavailable in this turn"))
    }

    pub(super) fn arm_interaction_wake_for_task(
        &self,
        task: &AgentTaskExecution,
        interaction: RuntimeInteraction,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if task.wait.is_some() {
            return Err(ledger::error(
                "Wait already accepted. End this provider turn without more tools",
            ));
        }
        let card_type = question_type(&interaction);
        let interaction = interaction
            .with_asking_task_id(task.task_id.clone())
            .with_card_type(card_type);
        let mut wake = super::tool_dispatch::agent_wakes::new_wake(
            task,
            KIND,
            "Question awaiting an answer".into(),
            crate::session::unix_epoch_ms(),
        );
        wake.id = interaction.id().into();
        wake.registration_id = format!("completion-{}", wake.id);
        wake.state = "starting".into();
        wake.next_due_ms = interaction.timeout_sec().map(|seconds| {
            interaction
                .requested_at_ms()
                .saturating_add(seconds.saturating_mul(1000))
        });
        wake.detail = serde_json::to_value(interaction)
            .map_err(|_| ledger::error("question encoding failed"))?;
        self.arm_wake_source(task, &wake)?;
        // The source can finish after popup validation but before registration.
        // Once the question exists, its condition is the current durable source.
        if let Err(error) = self.reconcile_question_condition(&wake) {
            tracing::warn!(wake_id=%wake.id, error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                "person card condition retained for scheduler reconciliation");
        }
        self.refresh_wake_projection(&task.room_id);
        Ok(crate::transport::runtime_tools::RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "interaction_id": wake.id, "registration_id": wake.registration_id,
            }),
        })
    }

    /// Person cards: a card that follows `wake` closes on every client when the source
    /// occurs or ends, and its asking agent is told so through the card's own answer.
    pub(super) fn close_cards_following(&self, wake: &AgentWake) {
        // Driver loss and process recovery may dispatch with a pre-transition
        // snapshot. Only the ledger can say whether the source has ended now.
        let wake = match self.owned.durable_state_store.agent_wake(&wake.id) {
            Ok(Some(current)) => current,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(wake_id=%wake.id, error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                    "person card source retained for scheduler reconciliation");
                return;
            }
        };
        let ended = matches!(
            wake.state.as_str(),
            "fired" | "exited" | "lost" | "cancelled"
        );
        if wake.kind == KIND || !(ended || wake.last_sequence.is_some()) {
            return;
        }
        let Ok(session) = self.owned.session_store.get_session(&wake.room_id) else {
            return;
        };
        let how =
            crate::secret_redaction::redact_secrets(&if ended && wake.last_sequence.is_none() {
                format!(
                    "Wake source '{}' ended ({}) without occurring: {}",
                    wake.label, wake.state, wake.summary
                )
            } else if wake.state == "lost" {
                format!(
                    "Wake source '{}' ended (lost): {}",
                    wake.label, wake.summary
                )
            } else {
                format!("Wake source '{}' occurred: {}", wake.label, wake.summary)
            })
            .into_owned();
        for card in session
            .active_interactions()
            .iter()
            .filter(|card| card.closes_with_wake() == Some(wake.id.as_str()))
        {
            if let Err(error) = self
                .owned
                .settle_card_condition_met(&wake.room_id, card.id(), how.clone())
                .and_then(|()| self.schedule_question_answer_delivery(card.id()))
            {
                tracing::warn!(interaction_id=%card.id(), wake_id=%wake.id,
                    error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                    "person card could not close on its condition");
            }
        }
    }

    fn reconcile_question_condition(&self, wake: &AgentWake) -> Result<(), DaemonError> {
        let card = question(wake)?;
        if let Some(source) = card.closes_with_wake() {
            if let Some(source) = self.owned.durable_state_store.agent_wake(source)? {
                self.close_cards_following(&source);
            }
        }
        Ok(())
    }

    /// Runs on the existing scheduler. Both answered and cancelled cards can
    /// survive a crash between the ledger commit and projection cleanup.
    pub(super) fn tick_interaction_wakes(&self, now: u64) -> Result<(), DaemonError> {
        for wake in self.owned.durable_state_store.agent_wakes(None, None)? {
            if wake.kind != KIND {
                continue;
            }
            if let Err(error) = self.tick_interaction_wake(&wake, now) {
                tracing::warn!(wake_id=%wake.id, error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                    "MP-08/MP-09/MP-10/MP-11: question reconciliation failed; other wakes continue");
            }
        }
        Ok(())
    }

    fn tick_interaction_wake(&self, wake: &AgentWake, now: u64) -> Result<(), DaemonError> {
        if matches!(wake.state.as_str(), "exited" | "lost" | "cancelled") {
            let pending = self
                .owned
                .pending_interactions
                .write()
                .get(&wake.id)
                .is_some_and(|p| p.belongs_to(&self.owned.session_store));
            let projected = self
                .owned
                .session_store
                .get_session(&wake.room_id)
                .is_ok_and(|s| s.active_interactions().iter().any(|q| q.id() == wake.id));
            if !pending && !projected {
                return Ok(());
            }
            crate::logging::debug_with_fields(
                "runtime.interaction_wake",
                "reconciling finished question",
                serde_json::json!({"interaction_id": wake.id}),
            );
            self.owned
                .remove_async_question(wake, "Question is no longer pending")?;
            // Ordinary answers dispatch at resolution. Only crash cleanup needs
            // another kick here; terminal receipts belong to history.
            if wake.last_sequence.is_some()
                && wake.last_delivered_at_ms.is_none()
                && !matches!(wake.last_delivery.as_deref(), Some("expired" | "failed"))
            {
                self.schedule_wake_delivery(wake);
            }
        } else if matches!(wake.state.as_str(), "starting" | "running") {
            let task_ended = self
                .owned
                .durable_state_store
                .agent_task(&wake.task_id)?
                .is_none_or(|task| {
                    matches!(
                        task.state,
                        ledger::ExecutionState::Done | ledger::ExecutionState::Cancelled
                    )
                });
            if task_ended {
                self.owned.withdraw_stale_agent_interactions();
                if let Some(current) = self.owned.durable_state_store.agent_wake(&wake.id)? {
                    if matches!(current.state.as_str(), "starting" | "running") {
                        let _ = self.owned.durable_state_store.agent_lifecycle(
                            Operation::SettleSupersededWake {
                                id: wake.id.clone(),
                            },
                        );
                    }
                }
                self.owned
                    .remove_async_question(wake, "Question closed because its wait ended")?;
                return Ok(());
            }
            // Also covers cards reattached after restart, and terminal sources
            // (such as cancelled timers) with no occurrence to trigger delivery.
            self.reconcile_question_condition(wake)?;
            if wake.next_due_ms.is_some_and(|deadline| deadline <= now) {
                self.owned
                    .timeout_runtime_interaction(&wake.room_id, &wake.id)?;
                let mut current = self.owned.durable_state_store.agent_wake(&wake.id)?;
                if current
                    .as_ref()
                    .is_some_and(|w| matches!(w.state.as_str(), "starting" | "running"))
                {
                    // The card had no live in-memory responder (for example orphaned or its
                    // asking task ended); settle the wake terminal so it never wakes again.
                    self.owned
                        .remove_async_question(wake, "Question timed out before anyone answered")?;
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::WakeOccurred {
                            id: wake.id.clone(),
                            occurrence: format!("{}-expired", wake.id),
                            kind: "interaction_withdrawn".into(),
                            payload: serde_json::json!({
                                "interaction_id": wake.id,
                                "status": "timed_out",
                                "reason": "Question expired before anyone answered",
                            }),
                            summary: Some("Question expired before anyone answered".into()),
                            end: Some(WakeEnd::Lost),
                            now,
                        })?;
                    current = self.owned.durable_state_store.agent_wake(&wake.id)?;
                }
                if let Some(current) = current.as_ref() {
                    if current.last_sequence.is_some()
                        && current.last_delivered_at_ms.is_none()
                        && !matches!(current.last_delivery.as_deref(), Some("expired" | "failed"))
                    {
                        self.schedule_wake_delivery(current);
                    }
                }
            }
        }
        Ok(())
    }

    /// Removes any already-settled (`exited`/`lost`/`cancelled`) question card for `(room, agent)`
    /// immediately after a task transition instead of waiting for the next scheduler tick.
    pub(super) fn reconcile_closed_interaction_wakes(&self, room: &str, agent: &str) {
        let Ok(wakes) = self
            .owned
            .durable_state_store
            .agent_wakes(Some(room), Some(agent))
        else {
            return;
        };
        let now = crate::session::unix_epoch_ms();
        for wake in wakes {
            if wake.kind != KIND || !matches!(wake.state.as_str(), "exited" | "lost" | "cancelled")
            {
                continue;
            }
            if let Err(error) = self.tick_interaction_wake(&wake, now) {
                tracing::warn!(wake_id=%wake.id, error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                    "closed question card retained for scheduler reconciliation");
            }
        }
    }

    /// Closes open plain async question cards raised by `(session_id, agent_id)` in earlier turns
    /// when the agent asks again, and optionally supersedes earlier blocked question tasks.
    pub(super) async fn supersede_prior_agent_questions(
        &self,
        session_id: &str,
        agent_id: &str,
        current_task_id: Option<&str>,
        current_prompt_id: Option<&str>,
        exclude_card_id: Option<&str>,
        supersede_blocked_tasks: bool,
    ) -> Result<Vec<String>, DaemonError> {
        let is_plain_async_question = |card: &RuntimeInteraction| {
            card.asking_task_id().is_some()
                && card.view().is_none()
                && card.closes_with_wake().is_none()
                && card.secret_request().is_none()
                && card.handoff().is_none()
                && card.app_confirmation().is_none()
        };
        let candidates: Vec<(String, Option<String>)> = self
            .owned
            .session_store
            .get_session(session_id)?
            .active_interactions()
            .iter()
            .filter(|card| {
                exclude_card_id != Some(card.id())
                    && card.agent_id() == Some(agent_id)
                    && is_plain_async_question(card)
            })
            .map(|card| {
                (
                    card.id().to_owned(),
                    card.asking_task_id().map(str::to_owned),
                )
            })
            .collect();
        let mut superseded = Vec::new();
        for (card_id, asking_task_id) in candidates {
            let same_turn = match current_prompt_id {
                Some(current_prompt) => {
                    match self.owned.durable_state_store.agent_wake_prompt(&card_id)? {
                        Some(recorded) => recorded == current_prompt,
                        None => {
                            self.owned
                                .pending_interactions
                                .write()
                                .get(&card_id)
                                .and_then(|pending| pending.agent_lifetime.as_ref())
                                .and_then(|lifetime| lifetime.prompt_id.as_deref())
                                == Some(current_prompt)
                        }
                    }
                }
                None => current_task_id.is_some() && asking_task_id.as_deref() == current_task_id,
            };
            if same_turn {
                continue;
            }
            if let Ok(ledger::Outcome::Wakes(wakes)) = self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::SettleSupersededWake {
                    id: card_id.clone(),
                })
            {
                if let Some(wake) = wakes.first() {
                    self.owned
                        .remove_async_question(wake, "Replaced by the agent's newer question")?;
                    superseded.push(card_id);
                }
            }
        }
        if !superseded.is_empty() {
            self.refresh_wake_projection(session_id);
        }
        if supersede_blocked_tasks {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::SupersedeAgentQuestions {
                    room: session_id.into(),
                    agent: agent_id.into(),
                    keep_task: current_task_id.map(str::to_owned),
                    now: crate::session::unix_epoch_ms(),
                })?;
            self.retract_stale_task_owner_interactions(session_id).await;
        }
        Ok(superseded)
    }
}

impl KernelRuntimeOwnedState {
    /// The resolution and inbox receipt commit before the card is removed.
    /// Replays see a settled source and cannot produce a second answer.
    pub(super) fn record_async_question_resolution(
        &self,
        interaction: &RuntimeInteraction,
        resolution: &super::PendingInteractionResolution,
        caller: Option<&str>,
        answerer: Option<&crate::runtime::command::KernelCaller>,
    ) -> Result<(), DaemonError> {
        if interaction.asking_task_id().is_none() {
            return Ok(());
        }
        let wake = self
            .durable_state_store
            .agent_wake(interaction.id())?
            .ok_or_else(|| ledger::error("question wake unavailable"))?;
        if !matches!(wake.state.as_str(), "starting" | "running") {
            return Err(ledger::error("question was already answered or withdrawn"));
        }
        // A secret card's answer is the secret itself: the kernel stored it under the entry the card
        // names, so the agent reads the entry and that it was stored, never the value.
        let secret_entry = interaction
            .secret_request()
            .map(|request| request.credential.id.clone());
        let reply = if secret_entry.is_some() {
            None
        } else {
            resolution.reply.clone()
        };
        self.durable_state_store
            .agent_lifecycle(Operation::WakeOccurred {
                id: wake.id.clone(),
                occurrence: format!("{}-resolved", wake.id),
                kind: "interaction_resolved".into(),
                summary: Some(format!("Question {}", resolution.status)),
                payload: serde_json::json!({
                    "interaction_id": wake.id,
                    "status": super::tool_dispatch::popup_status(resolution.status, resolution.choice_id.as_deref()),
                    "choice_id": resolution.choice_id, "reply": reply,
                    "credential_id": secret_entry,
                    "stored": secret_entry.is_some() && resolution.status == "answered"
                        && resolution.choice_id.as_deref() == Some("secret"),
                    "answered_by": answerer.map(|a| a.caller_id.as_str()).or(caller),
                    "user_id": answerer.and_then(|a| a.user_id.as_deref()).or(caller),
                    "agent_id": answerer.and_then(|a| a.metaagent_id.as_deref()),
                    "client_id": answerer.map(|a| a.client_id.as_deref().unwrap_or(&a.caller_id)),
                    "connection_class": answerer.and_then(|a| a.connection_class),
                }),
                end: Some(WakeEnd::Succeeded),
                now: self
                    .pending_interactions
                    .secret_store_accepted_at(interaction.id())
                    .unwrap_or_else(crate::session::unix_epoch_ms),
            })?;
        self.settle_vault_payment(interaction, resolution);
        Ok(())
    }

    pub(super) fn remove_async_question(
        &self,
        wake: &AgentWake,
        reason: &str,
    ) -> Result<(), DaemonError> {
        let _mutation = self
            .pending_interactions
            .mutation
            .lock()
            .map_err(|_| ledger::error("interaction store unavailable"))?;
        // A secret answer being stored holds its card; the reservation is made under this same lock.
        if self.pending_interactions.secret_store_in_progress(&wake.id) {
            return Err(ledger::error(
                "The secret is being stored; withdraw again in a moment",
            ));
        }
        let pending = self.pending_interactions.write().remove(&wake.id);
        self.forget_vault_payment_ask(&wake.id);
        if let Some(pending) = pending.as_ref() {
            self.withdraw_settled_child_decision(&wake.id, pending);
        }
        let mut sessions = self.session_store.write();
        let card = sessions
            .get_session(&wake.room_id)
            .ok()
            .and_then(|mut session| {
                let card = session.remove_active_interaction(&wake.id)?;
                sessions.restore_session(session);
                Some(card)
            });
        drop(sessions);
        if let Some(ref pending) = pending {
            self.withdraw_settled_child_decision(&wake.id, pending);
        }
        // After a restart only the card says it was a passkey prompt.
        if pending
            .as_ref()
            .is_some_and(|pending| pending.passkey_prompt.is_some())
            || card.as_ref().is_some_and(|card| {
                card.choices()
                    .iter()
                    .any(crate::session::RuntimeInteractionChoice::requires_passkey)
            })
        {
            self.close_withdrawn_passkey_prompt(&wake.room_id, &wake.id);
        }
        let Some(card) = card else {
            if pending.is_some() {
                self.person_inbox_changes.record_change();
            }
            return Ok(());
        };
        let _ =
            self.publish_outside_interaction(&wake.room_id, &card, InteractionPhase::cancelled());
        self.record_notice_for_agent(
            &wake.room_id,
            None,
            Some(&wake.agent_id),
            self.attachment_store
                .list_session_attachment_ids(&wake.room_id),
            reason,
        );
        self.session_snapshot(&wake.room_id)?;
        self.terminal_stream
            .notify_terminal_projection_change(&wake.room_id);
        self.person_inbox_changes.record_change();
        Ok(())
    }
}
