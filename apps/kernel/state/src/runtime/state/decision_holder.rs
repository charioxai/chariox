// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! One decision is one card: the interaction a sub-agent raises stays one object, and the
//! kernel only moves its holder (the parent agent that may answer it, or the user). The
//! holder is kernel state for routing and audit; clients never read it. The user sees the card
//! in the top parent's panel from the start and may answer it whoever holds it. Their Inbox
//! (banner, bell, locked screen) lists it once no agent holds it, or while that panel is hidden.
use super::runtime_interaction_state::AgentDecisionAnswer;
use super::*;
use crate::agent::authority_limit::{ancestors, descendants};
use crate::durable_state::agent_lifecycle::{self as ledger, ExecutionState, Operation};
use crate::provider::AgentPermissionLevel;

pub const CHILD_DECISION_EVENT: &str = "child_decision";
/// The answerer was not the holder when the answer reached the interaction lock.
pub const HOLDER_CHANGED: &str = "decision holder changed";
/// A one-line question is at most this many characters in the holder's inbox event.
const QUESTION_LIMIT: usize = 160;
/// The card's own text (the command it allows) is at most this many characters in the event.
const DETAIL_LIMIT: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionHolder {
    User,
    Agent(String),
}

pub struct MovedDecision {
    room: String,
    id: String,
    announce: bool,
}

/// Decisions that never leave the user. Default deny: a decision no case names is the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserOnly {
    /// Secret values, Vault entries and credential prompts.
    Secret,
    Sudo,
    Passkey,
    Payment,
    /// A person-confirmed App action: only the person's Confirm lets it run.
    AppConfirmation,
    /// Provider login, pairing, relay and Cloud identity, human verification.
    SignIn,
    /// Kernel access grants and their extensions.
    AccessGrant,
    /// Browser decisions of the user's own domain.
    UserDomain,
    /// Outbound SMS send-preview confirmation (`sms_reply_approval`).
    SmsSend,
    /// Anything the kernel marked critical.
    Critical,
    /// Any other kernel operation: acquiring or starting a machine, installs, unclassified.
    KernelOperation,
}

/// Why `interaction` can only be answered by the user, if it can.
pub fn user_only(
    pending: &PendingInteraction,
    interaction: &crate::session::RuntimeInteraction,
) -> Option<UserOnly> {
    let operation = interaction.kernel_operation_id().unwrap_or_default();
    let secret = pending.terminal_credential_owner.is_some()
        || interaction.custom_choice().is_some_and(|custom| {
            custom.input_kind() == crate::session::RuntimeInteractionInputKind::Secret
        })
        || interaction
            .choices()
            .iter()
            .any(|choice| choice.vault_unlock().is_some());
    if secret {
        Some(UserOnly::Secret)
    } else if operation.starts_with("sudo:") || interaction.sudo_request().is_some() {
        Some(UserOnly::Sudo)
    } else if operation.starts_with("access-") {
        Some(UserOnly::AccessGrant)
    } else if super::vault_use::is_vault_payment_decision(interaction.id()) {
        Some(UserOnly::Payment)
    } else if interaction.app_confirmation().is_some() {
        Some(UserOnly::AppConfirmation)
    } else if super::messages_runtime::is_sms_send_preview_decision(interaction) {
        Some(UserOnly::SmsSend)
    } else if pending.passkey_prompt.is_some()
        || interaction
            .choices()
            .iter()
            .any(crate::session::RuntimeInteractionChoice::requires_passkey)
    {
        Some(UserOnly::Passkey)
    } else if interaction.provider_login_is_human_only()
        || interaction.handoff().is_some()
        || super::is_handoff_interaction_id(interaction.id())
    {
        Some(UserOnly::SignIn)
    } else if pending.user_domain_interaction.is_some() {
        Some(UserOnly::UserDomain)
    } else if interaction.level() == crate::session::RuntimeInteractionLevel::Critical
        && !super::provider_stall::is_provider_stall_decision(interaction)
    {
        // A stall's error severity does not change its existing parent recovery authority.
        Some(UserOnly::Critical)
    } else if super::agent_task_owner_interactions::is_blocked_task_decision(interaction.id())
        || super::provider_stall::is_provider_stall_decision(interaction)
    {
        // An agent's parent can answer a request to recover its turn.
        None
    } else if super::machine_acquisition::is_machine_acquisition_decision(interaction.id()) {
        // Acquiring a machine is the person's OK or an agent's acting for them.
        None
    } else if interaction.agent_id().is_none()
        || pending.kernel_operation_owner.is_some()
        || pending.kernel_wide_interaction.is_some()
    {
        Some(UserOnly::KernelOperation)
    } else {
        None
    }
}

/// The agent a decision is about: the asker, or the agent a kernel-owned decision concerns.
fn subject_agent(interaction: &crate::session::RuntimeInteraction) -> Option<&str> {
    interaction
        .agent_id()
        .or_else(|| interaction.related_agent_id())
}

impl KernelRuntimeOwnedState {
    pub fn decision_execution_config(
        &self,
        rooms: &crate::session::SessionService,
        room: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
    ) -> crate::session::EffectiveAgentExecutionConfig {
        crate::session::effective_agent_execution_config_with_parents(
            room,
            agent,
            |id| self.agent_store.get_agent(id).ok(),
            |id| rooms.get_session(id).ok(),
        )
    }

    /// A child can ask its assistant a question while the assistant waits for
    /// a separate answer. This does not grant authority over other Rooms' cards.
    pub fn ancestor_can_hold(
        &self,
        rooms: &crate::session::SessionService,
        ancestor: &crate::agent::AgentInstance,
        child_decision: Option<&crate::session::RuntimeInteraction>,
    ) -> bool {
        let Ok(session) = rooms.get_session(ancestor.session_id()) else {
            return false;
        };
        let turn_recovery =
            child_decision.is_some_and(super::provider_stall::is_provider_stall_decision);
        let assistant_question = session.is_assistant_agent(ancestor)
            && child_decision.is_some_and(|card| {
                super::agent_task_owner_interactions::is_blocked_task_decision(card.id())
                    || (card.agent_id().is_some()
                        && card.kind() == crate::session::RuntimeInteractionKind::Choice)
            });
        if ancestor.archived()
            || session.status() == crate::session::SessionStatus::Ended
            // A stalled-turn decision uses the parent's existing control of child turns.
            || (!turn_recovery
                && self
                    .decision_execution_config(rooms, &session, ancestor)
                    .permission_level
                    == AgentPermissionLevel::Required)
            || (!assistant_question && session.active_interaction_for_agent(ancestor.id()).is_some())
        {
            return false;
        }
        let past_deadline = self
            .durable_state_store
            .agent_deadline(session.id(), ancestor.id())
            .ok()
            .flatten()
            .is_some_and(|deadline| {
                deadline.state == crate::local::AgentDeadlineState::Reached
                    || deadline.deadline_ms <= crate::session::unix_epoch_ms()
            });
        let ended = self
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(ancestor.id()))
            .ok()
            .and_then(|mut tasks| tasks.pop())
            .is_some_and(|task| match task.state {
                ExecutionState::Cancelled => true,
                ExecutionState::Blocked if assistant_question => {
                    let id = super::agent_task_owner_interactions::question_card_id(&task);
                    !session
                        .active_interactions()
                        .iter()
                        .any(|card| card.id() == id)
                }
                ExecutionState::Blocked => true,
                _ => false,
            });
        !past_deadline && !ended
    }

    /// The nearest ancestor above `from` that may answer `interaction`, or the user.
    fn eligible_holder(
        &self,
        rooms: &crate::session::SessionService,
        pending: &PendingInteraction,
        interaction: &crate::session::RuntimeInteraction,
        from: &str,
        accepts: impl Fn(&crate::agent::AgentInstance) -> bool,
    ) -> DecisionHolder {
        if user_only(pending, interaction).is_some() {
            return DecisionHolder::User;
        }
        let agents = self.agent_store.list_agents();
        let Some(start) = agents.iter().find(|agent| agent.id() == from) else {
            return DecisionHolder::User;
        };
        if start.answers_visitor() {
            return DecisionHolder::User;
        }
        ancestors(start, &agents)
            .into_iter()
            .find(|ancestor| {
                accepts(ancestor) && self.ancestor_can_hold(rooms, ancestor, Some(interaction))
            })
            .map_or(DecisionHolder::User, |ancestor| {
                DecisionHolder::Agent(ancestor.id().to_owned())
            })
    }

    /// Whether `holder` may still answer: it is an ancestor of the asker that can hold now.
    pub fn holder_may_answer(
        &self,
        rooms: &crate::session::SessionService,
        pending: &PendingInteraction,
        interaction: &crate::session::RuntimeInteraction,
        holder: &str,
    ) -> bool {
        subject_agent(interaction).is_some_and(|asker| {
            self.eligible_holder(rooms, pending, interaction, asker, |agent| {
                agent.id() == holder
            }) != DecisionHolder::User
        })
    }

    /// The holder of a decision at the moment it is raised.
    pub fn decision_holder_at_raise(
        &self,
        rooms: &crate::session::SessionService,
        pending: &PendingInteraction,
        interaction: &crate::session::RuntimeInteraction,
    ) -> DecisionHolder {
        subject_agent(interaction).map_or(DecisionHolder::User, |agent| {
            self.eligible_holder(rooms, pending, interaction, agent, |_| true)
        })
    }

    /// Where the user sees a decision of a sub-agent: the top parent's panel. `None` for an
    /// agent that has no parent.
    pub fn decision_shown_in(
        &self,
        session_id: &str,
        interaction: &crate::session::RuntimeInteraction,
    ) -> Option<String> {
        let agents = self.agent_store.get_session_agents(session_id);
        let subject = agents
            .iter()
            .find(|agent| Some(agent.id()) == subject_agent(interaction))?;
        ancestors(subject, &agents)
            .last()
            .map(|top| top.id().to_owned())
            // A kernel decision has no agent subject for clients to fall back to.
            .or_else(|| {
                interaction
                    .related_agent_id()
                    .map(|_| subject.id().to_owned())
            })
    }

    /// The decisions currently held by `holder`, including cards raised in a different Room.
    pub fn decisions_held_by(&self, holder: &str) -> Vec<String> {
        self.pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| pending.holder == DecisionHolder::Agent(holder.to_owned()))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The cards of these Rooms that some agent, not the user, holds. It takes the interaction
    /// store's lock once, and not at all when no Room has a card.
    pub fn cards_agents_hold<'a>(
        &self,
        sessions: impl IntoIterator<Item = &'a crate::session::RuntimeSession>,
    ) -> std::collections::HashSet<String> {
        if sessions
            .into_iter()
            .all(|session| session.active_interactions().is_empty())
        {
            return Default::default();
        }
        self.pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| pending.holder != DecisionHolder::User)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The held cards of these Rooms the person's Inbox and Room list leave to the agent. A card
    /// whose panel is hidden is not among them: nobody would see it there.
    pub fn cards_left_to_agents<'a>(
        &self,
        sessions: impl IntoIterator<Item = &'a crate::session::RuntimeSession> + Clone,
    ) -> std::collections::HashSet<String> {
        let mut held = self.cards_agents_hold(sessions.clone());
        if held.is_empty() {
            return held;
        }
        for card in sessions
            .into_iter()
            .flat_map(|session| session.active_interactions())
        {
            let panel = card
                .shown_in_agent_id()
                .or(card.agent_id())
                .or(card.related_agent_id());
            if held.contains(card.id())
                && panel.is_some_and(|agent| {
                    self.agent_store
                        .get_agent(agent)
                        .is_ok_and(|agent| agent.hidden())
                })
            {
                held.remove(card.id());
            }
        }
        held
    }

    /// Withdraws the `child_decision` event `holder` was sent for `interaction_id`: an event not
    /// yet delivered expires, a delivered one is closed as handled. Never fails the caller.
    pub fn withdraw_child_decision_event(
        &self,
        session_id: &str,
        holder: &str,
        tenure: u32,
        interaction_id: &str,
    ) {
        let events = match self.child_decision_events(session_id, holder, tenure, interaction_id) {
            Ok(events) => events,
            Err(error) => return log_withdraw_failure(interaction_id, &error),
        };
        self.withdraw_child_decision_event_rows(interaction_id, events);
    }

    /// Reconciles every open `child_decision` row for `interaction_id` across all earlier tenures
    /// and previous holders, keeping only `keep_occurrence` (if any).
    pub fn withdraw_stale_child_decision_events(
        &self,
        interaction_id: &str,
        keep_occurrence: Option<&str>,
    ) {
        let events = match self
            .durable_state_store
            .open_child_decision_events_for_card(interaction_id, keep_occurrence)
        {
            Ok(events) => events,
            Err(error) => return log_withdraw_failure(interaction_id, &error),
        };
        self.withdraw_child_decision_event_rows(interaction_id, events);
    }

    fn withdraw_child_decision_event_rows(
        &self,
        interaction_id: &str,
        events: Vec<ledger::InboxEvent>,
    ) {
        for event in events {
            let operation = match event.state.as_str() {
                "pending" => Operation::Expire {
                    room: event.room_id,
                    agent: event.agent_id,
                    sequence: event.sequence,
                },
                "expired" | "handled" | "submitting" | "uncertain" | "blocked" => continue,
                _ => Operation::Ack {
                    room: event.room_id,
                    agent: event.agent_id,
                    sequence: event.sequence,
                    handled: true,
                    now: crate::session::unix_epoch_ms(),
                    reader: None,
                },
            };
            if let Err(error) = self.durable_state_store.agent_lifecycle(operation) {
                log_withdraw_failure(interaction_id, &error);
            }
        }
    }

    /// The `child_decision` events `holder` was sent for `interaction_id` in its `tenure`.
    fn child_decision_events(
        &self,
        session_id: &str,
        holder: &str,
        tenure: u32,
        interaction_id: &str,
    ) -> Result<Vec<ledger::InboxEvent>, DaemonError> {
        self.durable_state_store.agent_inbox_occurrence(
            session_id,
            holder,
            &child_decision_occurrence(interaction_id, holder, tenure),
        )
    }

    /// The decisions `holder` already had: its event for the current tenure is recorded and no
    /// longer waiting to be delivered (a turn that never read a steered event gives it back as
    /// pending, and an in-flight or not-yet-recorded event has not reached the holder yet).
    fn decisions_seen_by(&self, session_id: &str, holder: &str) -> Vec<String> {
        let held = self
            .pending_interactions
            .write()
            .iter()
            .filter(|(_, pending)| pending.holder == DecisionHolder::Agent(holder.to_owned()))
            .map(|(id, pending)| (id.clone(), pending.holder_tenure))
            .collect::<Vec<_>>();
        held.into_iter()
            .filter(|(id, tenure)| {
                // An unreadable inbox must not keep the decision from the user.
                self.child_decision_events(session_id, holder, *tenure, id)
                    .map_or(true, |events| {
                        !events.is_empty()
                            && !events.iter().any(|event| {
                                matches!(event.state.as_str(), "pending" | "submitting")
                            })
                    })
            })
            .map(|(id, _)| id)
            .collect()
    }

    /// Whether `id`'s event for this tenure reached a running task or newly started active turn
    /// of `agent` other than the `settled` one: that turn was handed the decision, so another task
    /// of the agent ending does not take it away.
    fn handed_to_another_running_task(
        &self,
        sessions: &crate::session::SessionService,
        session_id: &str,
        agent: &str,
        settled: &str,
        interaction_id: &str,
        tenure: u32,
    ) -> bool {
        let Ok(events) = self.child_decision_events(session_id, agent, tenure, interaction_id)
        else {
            return false;
        };
        let Ok(tasks) = self
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent))
        else {
            return false;
        };
        let active_prompt = sessions.get_session(session_id).ok().and_then(|session| {
            self.prompt_state_owner
                .active_prompt_for_agent(&session, agent)
                .map(|prompt| prompt.id().to_owned())
        });
        events
            .iter()
            .filter(|event| event.state != "pending")
            .filter_map(|event| event.target_prompt_id.as_ref().or(event.prompt_id.as_ref()))
            .any(|prompt| {
                (active_prompt.as_deref() == Some(prompt.as_str())
                    && !tasks.iter().any(|task| {
                        task.task_id == settled
                            && (&task.prompt_id == prompt
                                || task.pending_prompt_id.as_ref() == Some(prompt))
                    }))
                    || tasks.iter().any(|task| {
                        task.task_id != settled
                            && task.state == ExecutionState::Working
                            && (&task.prompt_id == prompt
                                || task.pending_prompt_id.as_ref() == Some(prompt))
                    })
            })
    }

    /// Row 2760: when `agent` finishes a normal `Done` turn (`prompt`), any held decision whose
    /// `child_decision` event is still pending stays with `agent`, and any held decision that was
    /// only steered into that ending turn (never given a turn of its own) is re-queued for
    /// `agent`'s next turn (deferred from steering so it waits for an idle turn and cannot loop).
    /// Returns pending `child_decision` sequences that should wake `agent`'s next turn.
    fn requeue_decisions_steered_into_ended_turn(
        &self,
        holder_room: &str,
        agent: &str,
        settled: &str,
        prompt: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let _mutation =
            self.pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "Interaction store is unavailable".into(),
                })?;
        let mut wake = Vec::new();
        for id in self.decisions_held_by(agent) {
            let Some(pending) = self.pending_interactions.write().get(&id).cloned() else {
                continue;
            };
            if pending.holder != DecisionHolder::Agent(agent.to_owned()) {
                continue;
            }
            let Ok(events) =
                self.child_decision_events(holder_room, agent, pending.holder_tenure, &id)
            else {
                continue;
            };
            let mut has_pending = false;
            for event in &events {
                if event.state == "pending" {
                    wake.push(event.sequence);
                    has_pending = true;
                }
            }
            if has_pending {
                if pending.holder_tenure > 0 {
                    let keep = child_decision_occurrence(&id, agent, pending.holder_tenure);
                    self.withdraw_stale_child_decision_events(&id, Some(&keep));
                }
                continue;
            }
            if events.iter().any(|event| event.state == "submitting") {
                continue;
            }
            // Only recover a missing event when `holder_tenure > 0` (meaning `hand_decision_to`
            // already raised tenure in a prior attempt and `Occur` failed). An unhanded async
            // question registered at tenure 0 has not run `hand_on_decision_at_raise` yet and
            // must not be given a tenure-0 event alongside the tenure-1 event `arm()` creates.
            let missing_event = events.is_empty() && pending.holder_tenure > 0;
            let steered_into_ended_turn = !missing_event
                && events.iter().any(|event| {
                    event.state == "accepted" && event.target_prompt_id.as_deref() == Some(prompt)
                });
            if !missing_event && !steered_into_ended_turn {
                continue;
            }
            let (handed_elsewhere, can_still_hold) = {
                let sessions = self.session_store.write();
                let handed_elsewhere = self.handed_to_another_running_task(
                    &sessions,
                    holder_room,
                    agent,
                    settled,
                    &id,
                    pending.holder_tenure,
                );
                let can_still_hold = !handed_elsewhere
                    && sessions
                        .get_session(&pending.session_id)
                        .ok()
                        .and_then(|session| {
                            session
                                .active_interactions()
                                .iter()
                                .find(|interaction| interaction.id() == id)
                                .map(|interaction| {
                                    self.holder_may_answer(&sessions, &pending, interaction, agent)
                                })
                        })
                        .unwrap_or(false);
                (handed_elsewhere, can_still_hold)
            };
            if handed_elsewhere || !can_still_hold {
                continue;
            }
            let current_tenure = if missing_event {
                pending.holder_tenure
            } else {
                let holder = DecisionHolder::Agent(agent.to_owned());
                self.hand_decision_to(&pending.session_id, &id, &holder)?;
                pending.holder_tenure + 1
            };
            if let Some((_, _, stored)) =
                self.record_child_decision_event_inner(&pending.session_id, &id, true)?
            {
                if stored.state == "pending" {
                    wake.push(stored.sequence);
                }
            }
            let keep = child_decision_occurrence(&id, agent, current_tenure);
            self.withdraw_stale_child_decision_events(&id, Some(&keep));
        }
        Ok(wake)
    }

    /// The held decisions no agent will answer, as `(holder's Room, holder, id)`: the holder may
    /// no longer answer (gone, archived, its Room or time limit over, or waiting itself), or every
    /// event of the current tenure ended without reaching it (given up on, or retired by a time
    /// limit or a restart).
    fn decisions_no_agent_will_answer(&self) -> Vec<(String, String, String)> {
        let held = self
            .pending_interactions
            .write()
            .iter()
            .filter_map(|(id, pending)| match &pending.holder {
                DecisionHolder::Agent(holder) => {
                    Some((id.clone(), holder.clone(), pending.clone()))
                }
                DecisionHolder::User => None,
            })
            .collect::<Vec<_>>();
        held.into_iter()
            .filter_map(|(id, holder, pending)| {
                let room = self.agent_store.get_agent(&holder).map_or_else(
                    |_| pending.session_id.clone(),
                    |agent| agent.session_id().to_owned(),
                );
                let may_answer = {
                    let sessions = self.session_store.write();
                    let interaction = sessions
                        .get_session(&pending.session_id)
                        .ok()?
                        .active_interactions()
                        .iter()
                        .find(|interaction| interaction.id() == id)?
                        .clone();
                    self.holder_may_answer(&sessions, &pending, &interaction, &holder)
                };
                let wake_ended = || {
                    self.child_decision_events(&room, &holder, pending.holder_tenure, &id)
                        .is_ok_and(|events| {
                            !events.is_empty()
                                && events.iter().all(|event| {
                                    matches!(event.state.as_str(), "failed" | "blocked" | "expired")
                                })
                        })
                };
                (!may_answer || wake_ended()).then_some((room, holder, id))
            })
            .collect()
    }

    /// Withdraws all open `child_decision` events for `interaction_id` once the decision is no
    /// longer pending (including any earlier-tenure occurrence that survived a prior Ack failure).
    pub fn withdraw_settled_child_decision(
        &self,
        interaction_id: &str,
        _pending: &PendingInteraction,
    ) {
        self.withdraw_stale_child_decision_events(interaction_id, None);
    }

    /// Moves every decision `agent` holds to the next holder above it, at once and without a
    /// model turn. Returns the decisions whose new holder is an agent, to be announced.
    fn move_decisions_up_from(
        &self,
        holder_room: &str,
        agent: &str,
        only: Option<&str>,
        settled: Option<&str>,
    ) -> Result<Vec<MovedDecision>, DaemonError> {
        let empty = std::collections::HashSet::new();
        self.move_decisions_up_from_excluding(holder_room, agent, only, settled, &empty)
    }

    fn move_decisions_up_from_excluding(
        &self,
        holder_room: &str,
        agent: &str,
        only: Option<&str>,
        settled: Option<&str>,
        excluding: &std::collections::HashSet<&str>,
    ) -> Result<Vec<MovedDecision>, DaemonError> {
        let _mutation =
            self.pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "Interaction store is unavailable".into(),
                })?;
        let mut moved = Vec::new();
        for id in self.decisions_held_by(agent) {
            if only.is_some_and(|only| only != id) {
                continue;
            }
            let mut sessions = self.session_store.write();
            let Some(pending) = self.pending_interactions.write().get(&id).cloned() else {
                continue;
            };
            if settled.is_some_and(|task| {
                self.handed_to_another_running_task(
                    &sessions,
                    holder_room,
                    agent,
                    task,
                    &id,
                    pending.holder_tenure,
                )
            }) {
                continue;
            }
            let session_id = pending.session_id.as_str();
            let mut session = sessions.get_session(session_id)?.clone();
            let Some(interaction) = session
                .active_interactions()
                .iter()
                .find(|interaction| interaction.id() == id)
                .cloned()
            else {
                continue;
            };
            // Skip cards whose asker is departing in the same deletion step so neither the person
            // nor a surviving parent receives a false alert or wake for a disappearing question.
            if subject_agent(&interaction).is_some_and(|asker| excluding.contains(asker)) {
                continue;
            }
            let ask = interaction.clone();
            let holder =
                self.eligible_holder(&sessions, &pending, &interaction, agent, |candidate| {
                    !excluding.contains(candidate.id())
                });
            let old_tenure = pending.holder_tenure;
            self.hand_decision_to(session_id, &id, &holder)?;
            let mut handed_to_user = false;
            match &holder {
                DecisionHolder::User => {
                    let shown = self.decision_shown_in(session_id, &interaction);
                    session.show_interaction_in(&id, shown.clone());
                    // The follower hears of it now: it was not listed while an agent held it.
                    let mut pending = pending.clone();
                    pending.holder = DecisionHolder::User;
                    self.publish_outside_interaction(
                        session_id,
                        &interaction.shown_in(shown),
                        InteractionPhase::Pending(&pending),
                    )?;
                    sessions.restore_session(session);
                    handed_to_user = true;
                }
                DecisionHolder::Agent(_) => {}
            }
            drop(sessions);
            if handed_to_user {
                self.alert_owner_of_handed_up_task(&id);
                self.alert_owner_of_ask(session_id, &ask);
            }
            self.withdraw_child_decision_event(holder_room, agent, old_tenure, &id);
            moved.push(MovedDecision {
                room: session_id.to_owned(),
                id,
                announce: !handed_to_user,
            });
        }
        Ok(moved)
    }

    /// A blocked task's card nobody above could hold reaches the person now, so they are alerted to it.
    fn alert_owner_of_handed_up_task(&self, interaction_id: &str) {
        let Some((task_id, _)) = interaction_id
            .strip_prefix(super::agent_task_owner_interactions::BLOCKED_TASK_DECISION_PREFIX)
            .and_then(|rest| rest.rsplit_once('-'))
        else {
            return;
        };
        let Ok(Some(task)) = self.durable_state_store.agent_task(task_id) else {
            return;
        };
        if let Err(error) = self.emit_task_owner_notification(&task, interaction_id) {
            tracing::warn!(%error, interaction_id, "handed-up task alert failed");
        }
    }

    /// The authority above or of `agent` changed (its permission or mode): every open decision of
    /// its subtree is checked again under the interaction lock, exactly as for a move in the tree.
    pub fn recheck_subtree_decisions(
        &self,
        agent: &str,
    ) -> Result<Vec<MovedDecision>, DaemonError> {
        let _mutation =
            self.pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "Interaction store is unavailable".into(),
                })?;
        self.move_subtree_decisions(agent)
    }

    /// `agent` was just placed elsewhere in the tree; the caller holds the interaction lock. Every
    /// open decision its subtree raised follows it: every card is shown in the new top panel, and
    /// one held by an agent that is no longer above the asker, or can no longer hold
    /// under the new parent chain, goes to the nearest ancestor that may hold it, or the user.
    /// Returns the decisions affected and their Rooms.
    pub fn move_subtree_decisions(&self, agent: &str) -> Result<Vec<MovedDecision>, DaemonError> {
        let agents = self.agent_store.list_agents();
        let root = self.agent_store.get_agent(agent)?;
        let mut subtrees = std::collections::BTreeMap::<_, std::collections::HashSet<_>>::new();
        for child in std::iter::once(&root).chain(descendants(agent, &agents)) {
            subtrees
                .entry(child.session_id())
                .or_default()
                .insert(child.id());
        }
        let mut moved = Vec::new();
        for (room, subtree) in subtrees {
            self.move_room_subtree_decisions(room, &subtree, &mut moved)?;
        }
        Ok(moved)
    }

    fn move_room_subtree_decisions(
        &self,
        session_id: &str,
        subtree: &std::collections::HashSet<&str>,
        moved: &mut Vec<MovedDecision>,
    ) -> Result<(), DaemonError> {
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(session_id)?.clone();
        let open = session
            .active_interactions()
            .iter()
            .filter(|interaction| subject_agent(interaction).is_some_and(|s| subtree.contains(s)))
            .cloned()
            .collect::<Vec<_>>();
        let (mut placed, mut withdraw) = (Vec::new(), Vec::new());
        for interaction in open {
            let id = interaction.id().to_owned();
            let Some(mut pending) = self.pending_interactions.write().get(&id).cloned() else {
                continue;
            };
            // Above the asker is not enough: a new parent chain can lower the holder's authority.
            let rehanded = match pending.holder.clone() {
                DecisionHolder::Agent(holder)
                    if self.holder_may_answer(&sessions, &pending, &interaction, &holder) =>
                {
                    false
                }
                DecisionHolder::Agent(holder) => {
                    withdraw.push((holder, pending.holder_tenure, id.clone()));
                    let holder = self.decision_holder_at_raise(&sessions, &pending, &interaction);
                    self.hand_decision_to(session_id, &id, &holder)?;
                    pending.hand_to(holder);
                    true
                }
                DecisionHolder::User => false,
            };
            // Every card follows its subtree to the new top panel, whoever holds it.
            let shown = self.decision_shown_in(session_id, &interaction);
            if shown.as_deref() != interaction.shown_in_agent_id() || rehanded {
                session.show_interaction_in(&id, shown.clone());
                moved.push(MovedDecision {
                    room: session_id.to_owned(),
                    id,
                    announce: rehanded && pending.holder != DecisionHolder::User,
                });
                placed.push((interaction.shown_in(shown), pending, rehanded));
            }
        }
        // A recheck that moved no card leaves the session as it is.
        if !placed.is_empty() {
            sessions.restore_session(session);
        }
        drop(sessions);
        for (holder, tenure, id) in &withdraw {
            if let Ok(agent) = self.agent_store.get_agent(holder) {
                self.withdraw_child_decision_event(agent.session_id(), holder, *tenure, id);
            }
        }
        // The follower hears of each card the user holds where it is now listed, and the person
        // is alerted when a card newly moves from an agent holder to them.
        for (interaction, pending, rehanded) in &placed {
            if pending.holder == DecisionHolder::User {
                if *rehanded {
                    self.alert_owner_of_handed_up_task(interaction.id());
                    self.alert_owner_of_ask(session_id, interaction);
                }
                self.publish_outside_interaction(
                    session_id,
                    interaction,
                    InteractionPhase::Pending(pending),
                )?;
            }
        }
        Ok(())
    }
}

fn log_withdraw_failure(interaction_id: &str, error: &DaemonError) {
    crate::logging::warn_with_fields(
        "runtime.interaction",
        "child decision event could not be withdrawn",
        serde_json::json!({"interaction_id": interaction_id, "error": error.to_string()}),
    );
}

/// One event per holder tenure: the same holder announced again is one event, a holder that
/// gets the decision back after another one held it is a new one.
pub(crate) fn child_decision_occurrence(interaction_id: &str, holder: &str, tenure: u32) -> String {
    format!("child-decision-{interaction_id}-{holder}-{tenure}")
}

/// Redacts secret-shaped values before cutting the card's detail so a cut never leaves half a token.
/// The flag is true when the text was cut: the part that was cut can be the part that matters, so a
/// holder must be able to tell.
fn bounded_detail(message: &str) -> (String, bool) {
    let redacted = crate::secret_redaction::redact_secrets(message);
    let mut detail: String = redacted.chars().take(DETAIL_LIMIT).collect();
    let truncated = redacted.chars().count() > DETAIL_LIMIT;
    if truncated {
        detail.push('…');
    }
    (detail, truncated)
}

/// The one-line `question` and optional `detail` a holder reads in its `child_decision` event.
/// A card with a generic `"Question"` title (or no title) uses its redacted message as the
/// question directly so the holder sees what was asked instead of `"Question"`, keeping `detail`
/// only when the message exceeds `QUESTION_LIMIT`.
fn card_question_and_detail(
    interaction: &crate::session::RuntimeInteraction,
) -> (String, Option<(String, bool)>) {
    let title = interaction
        .title()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let message = interaction.message();
    if let Some(title) = title.filter(|title| !title.eq_ignore_ascii_case("question")) {
        let question = crate::secret_redaction::redact_secrets(title)
            .chars()
            .take(QUESTION_LIMIT)
            .collect::<String>();
        let detail = if message.trim().is_empty() || message == title {
            None
        } else {
            Some(bounded_detail(message))
        };
        return (question, detail);
    }
    if message.trim().is_empty() {
        return (
            title
                .unwrap_or_default()
                .chars()
                .take(QUESTION_LIMIT)
                .collect(),
            None,
        );
    }
    let redacted = crate::secret_redaction::redact_secrets(message);
    let question = redacted.chars().take(QUESTION_LIMIT).collect::<String>();
    let detail = (redacted.chars().count() > QUESTION_LIMIT).then(|| bounded_detail(message));
    (question, detail)
}

impl KernelRuntimeOwnedState {
    /// Records the holder agent's urgent `child_decision` event for its current tenure and returns
    /// that holder. A decision the user holds tells no agent.
    pub fn record_child_decision_event(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<Option<(String, String)>, DaemonError> {
        Ok(self
            .record_child_decision_event_inner(session_id, interaction_id, false)?
            .map(|(room, holder, _)| (room, holder)))
    }

    /// Inserts the holder's `child_decision` event for its current tenure. When `defer_steer` is
    /// true, `attempted_at_ms` is populated before `Operation::Occur` so the row is pending and
    /// deferred from its very first visible write (never steerable into an active/ending turn).
    fn record_child_decision_event_inner(
        &self,
        session_id: &str,
        interaction_id: &str,
        defer_steer: bool,
    ) -> Result<Option<(String, String, ledger::InboxEvent)>, DaemonError> {
        let Some(pending) = self
            .pending_interactions
            .write()
            .get(interaction_id)
            .cloned()
        else {
            return Ok(None);
        };
        let DecisionHolder::Agent(holder) = pending.holder else {
            return Ok(None);
        };
        let holder_room = self.agent_store.get_agent(&holder)?.session_id().to_owned();
        let session = self.session_store.get_session(session_id)?;
        let Some(interaction) = session
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == interaction_id)
        else {
            return Ok(None);
        };
        let child = subject_agent(interaction).unwrap_or_default();
        let alias = self
            .agent_store
            .get_agent(child)
            .ok()
            .and_then(|agent| agent.alias().map(str::to_owned));
        let (question, detail) = card_question_and_detail(interaction);
        let mut payload = serde_json::json!({
            "interaction_id": interaction_id,
            "child_agent_id": child,
            "child_alias": alias,
            "question": question,
            "choices": interaction.choices().iter().map(|choice| {
                let mut item = serde_json::json!({
                    "id": choice.id(),
                    "label": choice.label(),
                });
                if let Some(description) = choice.description() {
                    item["description"] = description.into();
                }
                item
            }).collect::<Vec<_>>(),
            "text_allowed": interaction.custom_choice().is_some(),
            "needs_answer": true,
        });
        if let Some(description) = interaction
            .custom_choice()
            .and_then(|custom| custom.description())
        {
            payload["reply_description"] = description.into();
        }
        if session_id != holder_room {
            payload["room_id"] = session_id.into();
        }
        if let Some((detail, truncated)) = detail {
            payload["detail"] = detail.into();
            if truncated {
                payload["detail_truncated"] = true.into();
            }
        }
        let mut event = ledger::occurrence(
            &holder_room,
            &holder,
            child,
            &child_decision_occurrence(interaction_id, &holder, pending.holder_tenure),
            CHILD_DECISION_EVENT,
            payload,
        );
        event.urgent = true;
        if defer_steer {
            event.attempted_at_ms = Some(crate::session::unix_epoch_ms());
        }
        let ledger::Outcome::Event(stored) = self
            .durable_state_store
            .agent_lifecycle(Operation::Occur(event))?
        else {
            unreachable!();
        };
        Ok(Some((holder_room, holder, stored)))
    }

    /// Hands the decision to `holder` for a new tenure. The holder is stored first: a pass to the
    /// user leaves no other trace, and a question registered again after a restart keeps it. The
    /// caller holds the interaction lock, so the tenure cannot change in between.
    pub fn hand_decision_to(
        &self,
        session_id: &str,
        interaction_id: &str,
        holder: &DecisionHolder,
    ) -> Result<(), DaemonError> {
        let Some(tenure) = self
            .pending_interactions
            .write()
            .get(interaction_id)
            .map(|pending| pending.holder_tenure + 1)
        else {
            return Ok(());
        };
        self.durable_state_store.record_decision_holder(
            &crate::durable_state::StoredDecisionHolder {
                room_id: session_id.to_owned(),
                interaction_id: interaction_id.to_owned(),
                holder_agent_id: match holder {
                    DecisionHolder::User => None,
                    DecisionHolder::Agent(agent) => Some(agent.clone()),
                },
                tenure,
            },
        )?;
        if let Some(entry) = self.pending_interactions.write().get_mut(interaction_id) {
            entry.hand_to(holder.clone());
        }
        // Who holds a decision decides whether the person's Inbox lists it.
        self.person_inbox_changes.record_change();
        Ok(())
    }

    /// The holder and tenure a question that does not block its turn had before a restart.
    /// `None` when it was never handed on (or was stored by a kernel that predates the stored
    /// holder), or when the stored agent can no longer hold it: it is then handed on at raise.
    pub fn restored_decision_holder(
        &self,
        rooms: &crate::session::SessionService,
        pending: &PendingInteraction,
        interaction: &crate::session::RuntimeInteraction,
    ) -> Result<Option<(DecisionHolder, u32)>, DaemonError> {
        if pending.async_task_id.is_none() {
            return Ok(None);
        }
        let stored = self
            .durable_state_store
            .decision_holder(interaction.id())?
            .filter(|stored| stored.room_id == pending.session_id);
        let Some(stored) = stored.filter(|stored| stored.tenure > 0) else {
            return Ok(None);
        };
        let holder = match stored.holder_agent_id {
            None => DecisionHolder::User,
            Some(holder) => {
                if !self.holder_may_answer(rooms, pending, interaction, &holder) {
                    return Ok(None);
                }
                DecisionHolder::Agent(holder)
            }
        };
        Ok(Some((holder, stored.tenure)))
    }

    /// A question that does not block its turn is registered, when asked and again after a
    /// restart, with its holder at raise. It goes to the nearest eligible ancestor of the asker
    /// (including one between turns or parked, whose next turn the urgent `child_decision` event
    /// wakes), else to the user's card in the top panel. A decision the user holds, or one already
    /// handed on, stays as it is.
    pub fn hand_on_decision_at_raise(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<(), DaemonError> {
        let _mutation =
            self.pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "Interaction store is unavailable".into(),
                })?;
        let Some(pending) = self
            .pending_interactions
            .write()
            .get(interaction_id)
            .cloned()
        else {
            return Ok(());
        };
        if pending.holder == DecisionHolder::User {
            self.withdraw_stale_child_decision_events(interaction_id, None);
            return Ok(());
        }
        if pending.holder_tenure > 0 {
            let DecisionHolder::Agent(holder) = &pending.holder else {
                return Ok(());
            };
            let holder_room = self.agent_store.get_agent(holder)?.session_id().to_owned();
            let events = self.child_decision_events(
                &holder_room,
                holder,
                pending.holder_tenure,
                interaction_id,
            )?;
            if events.is_empty() {
                // A crash or failed write after `hand_decision_to` raised tenure left no inbox row
                // for this tenure. Repair it deferred under the interaction mutation lock so
                // startup and idle delivery wake the holder.
                let _ = self.record_child_decision_event_inner(session_id, interaction_id, true)?;
            }
            // Always reconcile every earlier open row for this card (across all earlier tenures
            // and previous holders), even when the current tenure's row already exists.
            let keep = child_decision_occurrence(interaction_id, holder, pending.holder_tenure);
            self.withdraw_stale_child_decision_events(interaction_id, Some(&keep));
            return Ok(());
        }
        let mut sessions = self.session_store.write();
        let mut session = sessions.get_session(session_id)?.clone();
        let Some(interaction) = session
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == interaction_id)
            .cloned()
        else {
            return Ok(());
        };
        let holder = self.decision_holder_at_raise(&sessions, &pending, &interaction);
        self.hand_decision_to(session_id, interaction_id, &holder)?;
        if let DecisionHolder::Agent(agent_id) = &holder {
            drop(sessions);
            self.record_child_decision_event(session_id, interaction_id)?;
            let keep =
                child_decision_occurrence(interaction_id, agent_id, pending.holder_tenure + 1);
            self.withdraw_stale_child_decision_events(interaction_id, Some(&keep));
            return Ok(());
        }
        let shown = self.decision_shown_in(session_id, &interaction);
        session.show_interaction_in(interaction_id, shown.clone());
        let mut pending = pending;
        pending.holder = DecisionHolder::User;
        self.publish_outside_interaction(
            session_id,
            &interaction.shown_in(shown),
            InteractionPhase::Pending(&pending),
        )?;
        sessions.restore_session(session);
        drop(sessions);
        self.withdraw_stale_child_decision_events(interaction_id, None);
        self.session_snapshot(session_id)?;
        self.terminal_stream
            .notify_terminal_projection_change(session_id);
        Ok(())
    }
}

impl KernelRuntimeState {
    /// The held cards of these Rooms that the person's Inbox and Room list leave to the agent.
    pub fn cards_left_to_agents<'a>(
        &self,
        sessions: impl IntoIterator<Item = &'a crate::session::RuntimeSession> + Clone,
    ) -> std::collections::HashSet<String> {
        self.owned.cards_left_to_agents(sessions)
    }

    /// Sends the holder agent its urgent `child_decision` event. A decision the user holds
    /// tells no agent.
    pub async fn announce_child_decision(
        &self,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<(), DaemonError> {
        let Some((holder_room, holder)) = self
            .owned
            .record_child_decision_event(session_id, interaction_id)?
        else {
            return Ok(());
        };
        Box::pin(self.deliver_agent_inbox(&holder_room, &holder)).await
    }

    /// Shows the cards that moved to the user and tells each new holder agent.
    pub async fn finish_moved_decisions(&self, moved: &[MovedDecision]) -> Result<(), DaemonError> {
        for room in moved
            .iter()
            .map(|decision| &decision.room)
            .collect::<std::collections::BTreeSet<_>>()
        {
            self.owned.session_snapshot(room)?;
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(room);
        }
        for decision in moved {
            if decision.announce {
                self.announce_child_decision(&decision.room, &decision.id)
                    .await?;
            }
        }
        Ok(())
    }

    /// `agent` ended, errored or was cancelled: the decisions it held move up at once.
    /// `settled` is the task whose end this follows: a decision another running task of the agent
    /// was handed stays with it. `None` when the agent itself is gone.
    pub async fn move_decisions_up(
        &self,
        session_id: &str,
        agent: &str,
        settled: Option<&str>,
    ) -> Result<(), DaemonError> {
        self.move_decisions_up_matching(session_id, agent, None, settled)
            .await
            .map(|_| ())
    }

    /// No decision stays with an agent that will not answer it: each moves up, to the next agent
    /// that may answer it or to the person.
    pub async fn move_unanswerable_decisions_up(&self) {
        for (room, holder, id) in self.owned.decisions_no_agent_will_answer() {
            if let Err(error) = self
                .move_decisions_up_matching(&room, &holder, Some(&id), None)
                .await
            {
                tracing::warn!(%error, interaction_id = %id, "a decision stays with its holder until the next pass");
            }
        }
    }

    /// Moves every decision held by `agent` up past any departing agents in `excluding`, so a
    /// Room or subtree deletion never hands a card to another agent being deleted in the same step.
    pub async fn move_decisions_up_excluding(
        &self,
        session_id: &str,
        agent: &str,
        excluding: &std::collections::HashSet<&str>,
    ) -> Result<(), DaemonError> {
        let moved = self
            .owned
            .move_decisions_up_from_excluding(session_id, agent, None, None, excluding)?;
        self.finish_moved_decisions(&moved).await
    }

    /// `agent` finished a normal turn (`Done`): decisions that arrived while the turn was ending
    /// (pending or steered into that ending turn without getting a turn of their own) stay with
    /// `agent` and wake its next turn; only decisions that already had their own turn move up.
    pub async fn settle_done_turn_decisions(
        &self,
        session_id: &str,
        agent: &str,
        settled: &str,
        prompt: &str,
    ) -> Result<(), DaemonError> {
        let wake = self
            .owned
            .requeue_decisions_steered_into_ended_turn(session_id, agent, settled, prompt)?;
        self.move_seen_decisions_up(session_id, agent, Some(settled))
            .await?;
        if let Some(&sequence) = wake.first() {
            drop(self.spawn_agent_inbox_delivery(
                session_id.to_owned(),
                agent.to_owned(),
                sequence,
            ));
            self.schedule_agent_lifecycle_sweep();
        }
        Ok(())
    }

    /// `agent` yielded: it runs again only when one of its sources fires, so a decision it already
    /// had would wait on it for nobody. Those move up; one it was not given yet still wakes it.
    pub async fn move_seen_decisions_up(
        &self,
        session_id: &str,
        agent: &str,
        settled: Option<&str>,
    ) -> Result<(), DaemonError> {
        for id in self.owned.decisions_seen_by(session_id, agent) {
            self.move_decisions_up_matching(session_id, agent, Some(&id), settled)
                .await?;
        }
        Ok(())
    }

    async fn move_decisions_up_matching(
        &self,
        session_id: &str,
        agent: &str,
        only: Option<&str>,
        settled: Option<&str>,
    ) -> Result<usize, DaemonError> {
        let moved = self
            .owned
            .move_decisions_up_from(session_id, agent, only, settled)?;
        self.finish_moved_decisions(&moved).await?;
        Ok(moved.len())
    }

    /// `agent pass`: the holder hands the decision to the next holder above it.
    pub async fn pass_child_decision(
        &self,
        session_id: &str,
        holder: &str,
        interaction_id: &str,
    ) -> Result<ChildDecisionStatus, DaemonError> {
        let status = self.child_decision_gate(session_id, holder, interaction_id);
        if status != ChildDecisionStatus::Answered {
            return Ok(status);
        }
        Ok(
            match self
                .move_decisions_up_matching(session_id, holder, Some(interaction_id), None)
                .await?
            {
                0 => ChildDecisionStatus::NotHolder,
                _ => ChildDecisionStatus::Passed,
            },
        )
    }

    /// Whether `interaction_id` in `card_room` is a child decision currently held by `holder`, or
    /// one already settled after having been offered to `holder` for that room.
    pub fn caller_handles_room_child_decision(
        &self,
        holder_room: &str,
        holder: &str,
        card_room: &str,
        interaction_id: &str,
    ) -> bool {
        if let Some(pending) = self.owned.pending_interactions.write().get(interaction_id) {
            return pending.session_id == card_room
                && pending.holder == DecisionHolder::Agent(holder.to_owned());
        }
        self.owned
            .durable_state_store
            .agent_work_inbox(holder_room, holder, 0, None)
            .is_ok_and(|events| {
                events.iter().any(|event| {
                    event.kind == CHILD_DECISION_EVENT
                        && event.payload["interaction_id"] == interaction_id
                        && event
                            .payload
                            .get("room_id")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(holder_room)
                            == card_room
                })
            })
    }

    /// `agent answer`: only the current holder answers; the answer is a choice id or free text.
    /// A holder refused because it may no longer answer (a permission change above it, its own
    /// question to the user, its deadline) does not keep the decision: it moves on at once.
    pub async fn answer_child_decision(
        &self,
        session_id: &str,
        holder: &str,
        interaction_id: &str,
        answer: &str,
    ) -> Result<ChildDecisionStatus, DaemonError> {
        let status = self.answer_held_child_decision(session_id, holder, interaction_id, answer)?;
        if status == ChildDecisionStatus::NotHolder {
            self.move_decisions_up_matching(session_id, holder, Some(interaction_id), None)
                .await?;
        }
        Ok(status)
    }

    fn answer_held_child_decision(
        &self,
        session_id: &str,
        holder: &str,
        interaction_id: &str,
        answer: &str,
    ) -> Result<ChildDecisionStatus, DaemonError> {
        let status = self.child_decision_gate(session_id, holder, interaction_id);
        if status != ChildDecisionStatus::Answered {
            return Ok(status);
        }
        let Some(card_room) = self
            .owned
            .pending_interactions
            .write()
            .get(interaction_id)
            .map(|pending| pending.session_id.clone())
        else {
            return Ok(ChildDecisionStatus::SettledByUser);
        };
        let session_id = card_room.as_str();
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(interaction) = session
            .active_interactions()
            .iter()
            .find(|interaction| interaction.id() == interaction_id)
        else {
            return Ok(ChildDecisionStatus::SettledByUser);
        };
        let child = subject_agent(interaction).unwrap_or_default().to_owned();
        let (choice_id, reply) = if interaction.choice(answer).is_some() {
            (answer.to_owned(), None)
        } else if interaction.choices().is_empty() && matches!(answer, "cancel" | "dismiss") {
            ("cancel".to_owned(), None)
        } else if let Some(custom) = interaction.custom_choice() {
            (custom.id().to_owned(), Some(answer))
        } else {
            return Ok(ChildDecisionStatus::InvalidAnswer);
        };
        match self.owned.resolve_runtime_interaction_routed(
            session_id,
            interaction_id,
            &choice_id,
            reply,
            None,
            false,
            None,
            false,
            false,
            None,
            Some(AgentInteractionAnswer::Holder(holder)),
        ) {
            Ok(outcome) => {
                self.audit_interaction_answered(
                    session_id,
                    interaction_id,
                    &choice_id,
                    None,
                    Some(AgentDecisionAnswer::Parent {
                        holder,
                        child: &child,
                    }),
                );
                if outcome == crate::local::InteractionOutcome::Dismissed {
                    return Ok(ChildDecisionStatus::Dismissed);
                }
                self.schedule_question_answer_delivery(interaction_id)?;
                Ok(ChildDecisionStatus::Answered)
            }
            Err(error) => match error.to_string() {
                text if text.contains(HOLDER_CHANGED) => Ok(ChildDecisionStatus::NotHolder),
                text if text.contains("not pending") || text.contains("no longer pending") => {
                    Ok(ChildDecisionStatus::SettledByUser)
                }
                _ => Err(error),
            },
        }
    }

    /// A decision no longer pending was settled if `holder` was ever sent it, else it is not
    /// one `holder` knows. An unreadable inbox reads as settled, the old answer.
    fn settled_or_unknown(
        &self,
        session_id: &str,
        holder: &str,
        interaction_id: &str,
    ) -> ChildDecisionStatus {
        let offered = self
            .owned
            .durable_state_store
            .agent_work_inbox(session_id, holder, 0, None)
            .map_or(true, |events| {
                events.iter().any(|event| {
                    event.kind == CHILD_DECISION_EVENT
                        && event.payload["interaction_id"] == interaction_id
                })
            });
        if offered {
            ChildDecisionStatus::SettledByUser
        } else {
            ChildDecisionStatus::UnknownInteraction
        }
    }

    /// Whether `holder` holds the decision now: `Answered` stands for "may go on".
    fn child_decision_gate(
        &self,
        session_id: &str,
        holder: &str,
        interaction_id: &str,
    ) -> ChildDecisionStatus {
        let caller_is_in_room = self
            .owned
            .agent_store
            .get_agent(holder)
            .is_ok_and(|agent| agent.session_id() == session_id);
        match self
            .owned
            .pending_interactions
            .write()
            .get(interaction_id)
            .filter(|pending| {
                pending.session_id == session_id
                    || pending.holder == DecisionHolder::Agent(holder.to_owned())
                        && caller_is_in_room
            }) {
            None => self.settled_or_unknown(session_id, holder, interaction_id),
            Some(pending) if pending.holder != DecisionHolder::Agent(holder.to_owned()) => {
                ChildDecisionStatus::NotHolder
            }
            Some(_) => ChildDecisionStatus::Answered,
        }
    }
}

/// The typed result of `agent answer` and `agent pass`; the kernel adds no error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildDecisionStatus {
    Answered,
    /// The waiting card was hidden everywhere while its child keeps waiting.
    Dismissed,
    Passed,
    /// The caller does not hold this decision (any more).
    NotHolder,
    /// The decision was answered, withdrawn or timed out before this answer arrived.
    SettledByUser,
    /// The caller was never offered a decision with this id.
    UnknownInteraction,
    /// The answer is neither a choice of the decision nor free text it accepts.
    InvalidAnswer,
}
