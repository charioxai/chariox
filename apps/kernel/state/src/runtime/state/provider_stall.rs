// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The home kernel owns the decision for a stalled turn, including turns that run on a lease.
//! A turn stalls in two ways: its provider went quiet, or a command it runs stands still
//! (row 1964). Each is one decision in the agent's pane, told to the agent above it.
use super::*;
use crate::runtime::process_resources::{background, StillCommand};
use crate::runtime::projection::{AgentPromptRuntimeStatus, AgentWaitKind, STALLED_AFTER_MS};
use crate::session::{RuntimeInteraction, RuntimeSession};

pub mod actions;

pub const PREFIX: &str = "provider-stall-";

pub fn is_provider_stall_decision(interaction: &RuntimeInteraction) -> bool {
    is_provider_stall_decision_id(interaction.id())
        && interaction.kernel_operation_id() == Some(interaction.id())
}

/// A stalled turn's card by its id. Only the kernel raises one with an operation owner, the only kind an
/// answer by id exempts from the owner check.
pub fn is_provider_stall_decision_id(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// A stalled turn's decision shows in its agent's pane, not as a card, but it is the owner's
/// decision like a card's: the owner's agents find it where they find cards (the owner's list,
/// the events of a Room they follow) and answer it there (row 931).
pub fn listed_with_cards(interaction: &RuntimeInteraction) -> bool {
    interaction.is_card() || is_provider_stall_decision(interaction)
}

/// A still-command notice the parent agent or person explicitly dismissed with "Keep waiting"
/// for the remainder of that command in the current turn (row 2820).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SilencedStillCommand {
    pub room: String,
    pub agent: String,
    pub prompt: String,
    pub process_id: String,
}

#[derive(Clone)]
pub struct PublishedStall {
    pub notice: StallNotice,
    pub announced: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct StallNotice {
    pub room: String,
    pub agent: String,
    pub prompt: String,
    pub run: Option<String>,
    pub quiet_since_ms: u64,
    /// The command that stands still; `None` for a quiet provider.
    pub still: Option<StillCommand>,
}

impl StallNotice {
    pub fn id(&self) -> String {
        use sha2::{Digest, Sha256};
        let identity = match &self.still {
            None => serde_json::to_vec(&(
                &self.room,
                &self.agent,
                &self.prompt,
                &self.run,
                self.quiet_since_ms,
            )),
            Some(still) => serde_json::to_vec(&(
                &self.room,
                &self.agent,
                &self.prompt,
                &self.run,
                &still.process_id,
            )),
        };
        let key = Sha256::digest(identity.expect("stall identity serializes"));
        format!("{PREFIX}{key:x}")
    }

    /// Whether `self` and `other` represent the same underlying stall. For a still command,
    /// identity is the process inside the turn — switching between quiet-without-output and
    /// dead-still, or a wrapper shell's child command text shifting, must keep the single notice
    /// intact instead of re-notifying the parent or person (row 2820).
    pub fn same_stall(&self, other: &Self) -> bool {
        self.room == other.room
            && self.agent == other.agent
            && self.prompt == other.prompt
            && self.run == other.run
            && match (&self.still, &other.still) {
                (None, None) => self.quiet_since_ms == other.quiet_since_ms,
                (Some(a), Some(b)) => a.process_id == b.process_id,
                _ => false,
            }
    }
}

impl KernelRuntimeState {
    pub async fn reconcile_provider_stalls(&self, now: u64) -> Result<(), DaemonError> {
        let Some(cutoff) = now.checked_sub(STALLED_AFTER_MS) else {
            return Ok(());
        };
        let previous = self.owned.provider_stalls.lock().unwrap().clone();
        let silenced = {
            let snapshot = self.owned.silenced_still_commands.lock().unwrap().clone();
            if !snapshot.is_empty() {
                let stale: Vec<_> = snapshot
                    .iter()
                    .filter(|entry| {
                        !self
                            .owned
                            .session_store
                            .get_session(&entry.room)
                            .ok()
                            .filter(|room| room.status() != crate::session::SessionStatus::Ended)
                            .and_then(|room| {
                                self.owned
                                    .prompt_state_owner
                                    .active_prompt_for_agent(&room, &entry.agent)
                            })
                            .is_some_and(|prompt| prompt.id() == entry.prompt)
                    })
                    .cloned()
                    .collect();
                if !stale.is_empty() {
                    let mut guard = self.owned.silenced_still_commands.lock().unwrap();
                    for entry in &stale {
                        guard.remove(entry);
                        // A tool that moved to the background may have outlived its prompt.
                        // Honour the answer in this sweep before dropping the old notice.
                    }
                }
            }
            snapshot
        };
        let rooms = self
            .owned
            .prompt_state_owner
            .rooms_with_running_prompts_before(cutoff);
        let mut stalled = BTreeMap::new();
        for room in rooms {
            let Ok(room) = self.stall_room(&room) else {
                continue;
            };
            let activity = self.agent_activity_for_session_at(&room, None, now);
            let tool_outputs: BTreeMap<String, (Option<u64>, Option<String>)> = {
                let prompt_activity = self.owned.prompt_activity.read();
                activity
                    .iter()
                    .filter_map(|(agent_id, current)| {
                        let run_id = current.active_turn.as_ref()?.provider_run_id.as_deref()?;
                        let output = prompt_activity.get(run_id)?.running_tool_output();
                        Some((agent_id.clone(), output))
                    })
                    .collect()
            };
            for agent in room.agents().iter().filter(|agent| !agent.archived()) {
                let Some(current) = activity.get(agent.id()) else {
                    continue;
                };
                let (last_output_at_ms, last_output_line) = tool_outputs
                    .get(agent.id())
                    .cloned()
                    .unwrap_or((None, None));
                let notice = stall_notice_with_tool_output(
                    &room,
                    agent.id(),
                    current,
                    (last_output_at_ms, last_output_line),
                    now,
                    previous.get(agent.id()),
                    &silenced,
                )
                .filter(|notice| notice.still.is_some() || current.liveness.stalled);
                if let Some(notice) = notice {
                    stalled.insert(agent.id().to_owned(), notice);
                }
            }
        }

        // OpenCode's foreground wait ends on timeout. Even if the turn already
        // settled, its child can still need the very same decision.
        let mut shells = BTreeMap::new();
        for active in background::active(now) {
            let background::ActiveShell {
                shell,
                process_id,
                still,
            } = active;
            // The provider handed off to this command during the active turn. Silence
            // alone in that same turn does not mean the provider needs recovery, including
            // after Keep waiting; a shell left running from an earlier turn must never
            // suppress provider-stall detection on later turns of the reused run.
            if shell.prompt.as_deref().is_some_and(|prompt| {
                stalled.get(&shell.agent).is_some_and(|n| {
                    n.run.as_deref() == Some(shell.run.as_str())
                        && n.prompt == prompt
                        && n.still.is_none()
                })
            }) {
                stalled.remove(&shell.agent);
            }
            // Honour a Keep waiting answer clicked before OpenCode's foreground timeout
            // even after the prompt settles and removes the per-prompt silence entry.
            let call_question_id = format!("call-{}", shell.call);
            if silenced.iter().any(|s| {
                s.agent == shell.agent
                    && (s.process_id == process_id || s.process_id == call_question_id)
            }) {
                background::announced(&shell);
                continue;
            }
            let Some(still) = still else {
                continue;
            };
            let prev = previous.get(&shell.agent).map(|p| &p.notice).filter(|n| {
                n.run.as_deref() == Some(shell.run.as_str())
                    && n.still
                        .as_ref()
                        .is_some_and(|s| s.process_id == still.process_id)
            });
            if stalled
                .get(&shell.agent)
                .and_then(|n| n.still.as_ref())
                .is_some_and(|s| s.process_id == still.process_id)
            {
                // A later tool in the same process domain cannot claim this command.
                stalled.remove(&shell.agent);
            }
            if shell.announced && prev.is_none() {
                continue;
            }
            if prev.is_none() && stalled.contains_key(&shell.agent) {
                continue;
            }
            let Ok(room) = self.stall_room(&shell.room) else {
                continue;
            };
            if !tracks_stalls(&room)
                || !room
                    .agents()
                    .iter()
                    .any(|a| a.id() == shell.agent && !a.archived())
                || room
                    .active_interaction_for_agent(&shell.agent)
                    .is_some_and(|i| !is_provider_stall_decision(i))
            {
                continue;
            }
            let notice = StallNotice {
                room: shell.room.clone(),
                agent: shell.agent.clone(),
                prompt: prev.map_or_else(|| shell.call.clone(), |n| n.prompt.clone()),
                run: Some(shell.run.clone()),
                quiet_since_ms: still.since_ms,
                still: Some(still),
            };
            stalled.insert(shell.agent.clone(), notice);
            shells.insert(shell.agent.clone(), shell);
        }

        for (agent, published) in &previous {
            let notice = &published.notice;
            if stalled
                .get(agent)
                .is_none_or(|current| !current.same_stall(notice))
            {
                if self.owned.session_store.get_session(&notice.room).is_ok() {
                    self.owned
                        .timeout_runtime_interaction(&notice.room, &notice.id())?;
                }
                self.owned.provider_stalls.lock().unwrap().remove(agent);
            }
        }
        let mut recipients = BTreeSet::new();
        for (agent, notice) in stalled {
            match self
                .publish_provider_stall(
                    &notice,
                    previous
                        .get(&agent)
                        .filter(|entry| entry.notice.same_stall(&notice)),
                    now,
                )
                .await
            {
                Ok(recipient) => {
                    if let Some(shell) = shells.get(&agent) {
                        background::announced(shell);
                    }
                    recipients.extend(recipient);
                }
                Err(error) => {
                    tracing::warn!(%error, agent_id = %agent, "provider stall decision could not be published");
                }
            }
        }
        // Queue every sibling's event before the parent claims a wake. Delivery may contact
        // another kernel, so it must leave the sweep free to clear cards on progress.
        for (room, holder) in recipients {
            let state = self.as_kernel();
            tokio::spawn(async move {
                if let Err(error) = state.deliver_agent_inbox(&room, &holder).await {
                    tracing::warn!(%error, "provider stall decision delivery deferred");
                }
            });
        }
        Ok(())
    }

    pub async fn publish_provider_stall(
        &self,
        notice: &StallNotice,
        previous: Option<&PublishedStall>,
        now: u64,
    ) -> Result<Option<(String, String)>, DaemonError> {
        if previous.is_some_and(|entry| entry.announced) {
            return Ok(None);
        }
        if previous.is_none() {
            self.raise_provider_stall(notice, now).await?;
            self.owned.provider_stalls.lock().unwrap().insert(
                notice.agent.clone(),
                PublishedStall {
                    notice: notice.clone(),
                    announced: false,
                },
            );
        }
        let recipient = self
            .owned
            .record_child_decision_event(&notice.room, &notice.id())?;
        if let Some(entry) = self
            .owned
            .provider_stalls
            .lock()
            .unwrap()
            .get_mut(&notice.agent)
        {
            entry.announced = true;
        }
        Ok(recipient)
    }

    pub fn stall_room(&self, id: &str) -> Result<RuntimeSession, DaemonError> {
        let mut room = self.owned.session_store.get_session(id)?;
        if tracks_stalls(&room) {
            room.set_agents(self.owned.agent_store.get_session_agents(id));
            self.owned
                .prompt_state_owner
                .project_into_session(&mut room);
        }
        Ok(room)
    }

    pub async fn raise_provider_stall(
        &self,
        notice: &StallNotice,
        now: u64,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(&notice.agent)?;
        let name = agent.alias().unwrap_or(agent.agent_ref());
        let minutes = now.saturating_sub(notice.quiet_since_ms) / 60_000;
        let provider = super::provider_auth_recovery::provider_label(agent.provider());
        if let Some(still) = &notice.still {
            return self.raise_still_command(notice, still, &agent, now).await;
        }
        let workflow_node = self
            .stall_room(&notice.room)?
            .active_prompt_for_agent(agent.id())
            .is_some_and(|prompt| prompt.workflow_node_run_id().is_some());
        let message = format!(
            "{name} has been waiting for its provider ({provider}) for {minutes} minutes without progress."
        );
        let message = if workflow_node {
            format!("{message} Its turn is a workflow step: Resume sends the same step again in its run.")
        } else {
            message
        };
        let choices = actions::RecoveryAction::choices(workflow_node || agent.answers_visitor());
        self.ask_stall_decision(
            notice,
            &agent,
            "Agent stalled",
            &message,
            choices,
            crate::session::RuntimeInteractionLevel::Critical,
        )
        .await
    }

    /// The command may be right to wait (for a lock, for another machine), so nothing ends by
    /// itself: the person or the agent above decides, and only this command ends.
    pub async fn raise_still_command(
        &self,
        notice: &StallNotice,
        still: &StillCommand,
        agent: &crate::agent::AgentInstance,
        now: u64,
    ) -> Result<(), DaemonError> {
        let name = agent.alias().unwrap_or(agent.agent_ref());
        let quiet_minutes = now.saturating_sub(notice.quiet_since_ms) / 60_000;
        let age_minutes = now.saturating_sub(still.started_at_ms) / 60_000;
        let age = format_duration_minutes(age_minutes);
        let quiet = format_duration_minutes(quiet_minutes);
        let reason = if still.quiet_without_output {
            format!("It has printed nothing for {quiet}.")
        } else {
            format!("It has done nothing for {quiet}.")
        };
        let last_output = match still.last_output_line.as_deref() {
            Some(line) => format!(" Last output: {line}."),
            None => " No output yet.".to_owned(),
        };
        let command = match still.command.as_str() {
            "" => String::new(),
            command => format!(": {command}"),
        };
        let end = if still.can_end {
            "It may be waiting for something that never comes."
        } else {
            "It may be waiting for something that never comes. Which of the running programs belongs to it is not certain, so it cannot be ended here."
        };
        let message = format!(
            "{name} is waiting for a command started {age} ago{command}. {reason}{last_output} {end}"
        );
        self.ask_stall_decision(
            notice,
            agent,
            "Command stands still",
            &message,
            actions::RecoveryAction::command_choices(still.can_end),
            crate::session::RuntimeInteractionLevel::Warning,
        )
        .await
    }

    pub async fn ask_stall_decision(
        &self,
        notice: &StallNotice,
        agent: &crate::agent::AgentInstance,
        title: &str,
        message: &str,
        choices: Vec<crate::session::RuntimeInteractionChoice>,
        level: crate::session::RuntimeInteractionLevel,
    ) -> Result<(), DaemonError> {
        let id = notice.id();
        let interaction =
            RuntimeInteraction::for_kernel_operation(&id, &id, title, message, choices)
                .without_timeout()
                .with_related_agent_id(agent.id().to_owned())
                .with_level(level);
        let rx = self
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::PaneStatus,
                &notice.room,
                agent.owner_user_id(),
                interaction,
            )
            .await?;
        let state = self.as_kernel();
        let action_notice = notice.clone();
        tokio::spawn(async move {
            let Ok(answer) = rx.await else { return };
            let Some(action) = answer
                .choice_id
                .as_deref()
                .and_then(actions::RecoveryAction::from_choice)
            else {
                return;
            };
            if let Err(error) = state
                .apply_provider_stall_action(&action_notice, action)
                .await
            {
                state.owned.record_error_notice_for_agent(
                    &action_notice.room,
                    None,
                    Some(&action_notice.agent),
                    state
                        .owned
                        .attachment_store
                        .list_session_attachment_ids(&action_notice.room),
                    format!(
                        "Could not {}. {}",
                        if action_notice.still.is_some() {
                            "end the command"
                        } else {
                            "recover the stalled turn"
                        },
                        crate::secret_redaction::redact_secrets(&error.to_string())
                    ),
                );
            }
        });
        Ok(())
    }
}

/// A tool's process may be seen a moment before the tool call that started it.
pub const TOOL_START_SLACK_MS: u64 = 2_000;

fn format_duration_minutes(minutes: u64) -> String {
    if minutes == 1 {
        "1 minute".to_owned()
    } else if minutes < 60 {
        format!("{minutes} minutes")
    } else {
        let hours = minutes / 60;
        let rem = minutes % 60;
        if rem == 0 {
            format!("{hours} h")
        } else {
            format!("{hours} h {rem} min")
        }
    }
}

fn tracks_stalls(room: &RuntimeSession) -> bool {
    // Assistants own their prompts in hidden Rooms. A leased worker's backing
    // Room is also hidden, but its home kernel already tracks the same turn.
    room.status() != crate::session::SessionStatus::Ended
        && (!room.is_hidden() || room.assistant().is_some())
}

pub fn stall_notice(
    room: &RuntimeSession,
    agent: &str,
    activity: &crate::runtime::projection::AgentRuntimeActivity,
    now: u64,
) -> Option<StallNotice> {
    stall_notice_with_tool_output(
        room,
        agent,
        activity,
        (None, None),
        now,
        None,
        &BTreeSet::new(),
    )
}

pub fn stall_notice_with_tool_output(
    room: &RuntimeSession,
    agent: &str,
    activity: &crate::runtime::projection::AgentRuntimeActivity,
    output: (Option<u64>, Option<String>),
    now: u64,
    previous: Option<&PublishedStall>,
    silenced: &BTreeSet<SilencedStillCommand>,
) -> Option<StallNotice> {
    let turn = activity.active_turn.as_ref()?;
    let wait = activity.liveness.waiting_on.as_ref()?;
    let prompt = room.active_prompt_for_agent(agent)?;
    if !tracks_stalls(room)
        || !matches!(
            turn.status,
            AgentPromptRuntimeStatus::Running | AgentPromptRuntimeStatus::Settling
        )
        || (turn.prompt_id != prompt.id()
            && prompt.pending_prompt_id() != Some(turn.prompt_id.as_str()))
        || room.active_interaction_for_agent(agent).is_some()
    {
        return None;
    }
    let (quiet_since_ms, still) = match wait.kind {
        AgentWaitKind::Provider => (wait.since_ms, None),
        // Only a command of the tool call the turn waits for: a server that a tool started
        // earlier may rightly stand still.
        AgentWaitKind::Tool if now.saturating_sub(wait.since_ms) >= STALLED_AFTER_MS => {
            let still = crate::runtime::process_resources::still_command_for_key_with_output(
                turn.provider_run_id.as_deref()?,
                wait.since_ms.saturating_sub(TOOL_START_SLACK_MS),
                output.0,
                output.1,
                now,
                &crate::runtime::process_resources::CommandDecisions {
                    pending: previous
                        .map(|p| &p.notice)
                        .filter(|n| {
                            n.room == room.id()
                                && n.prompt == prompt.id()
                                && n.run == turn.provider_run_id
                        })
                        .and_then(|n| n.still.as_ref()),
                    silenced: silenced
                        .iter()
                        .filter(|s| {
                            s.room == room.id() && s.agent == agent && s.prompt == prompt.id()
                        })
                        .map(|s| s.process_id.as_str())
                        .collect(),
                },
            )?;
            (still.since_ms, Some(still))
        }
        _ => return None,
    };
    Some(StallNotice {
        room: room.id().into(),
        agent: agent.into(),
        prompt: prompt.id().to_owned(),
        run: turn.provider_run_id.clone(),
        quiet_since_ms,
        still,
    })
}
