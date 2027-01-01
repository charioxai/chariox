// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A12: wiring to ordinary prompt admission.
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, ExecutionState, Operation, Outcome,
};

/// Row 1477: default base backoff in milliseconds before retrying a retryable provider error on a
/// `/goal` continuation turn (`2s`, `4s`, `8s`).
pub const DEFAULT_GOAL_CONTINUATION_RETRY_BASE_MS: u64 = 2_000;
/// Row 1477: maximum automatic retries on retryable provider errors before a `/goal` blocks.
pub const GOAL_CONTINUATION_MAX_RETRIES: u32 = 3;
/// Row 1477: maximum automatic retries when a provider stops responding (`StreamEnded`) on an
/// ordinary non-goal turn before emitting a `"stopped, send again"` failure notice.
pub const UNRESPONSIVE_TURN_MAX_RETRIES: u32 = 2;
/// Row 1601: maximum automatic continuations when a provider process dies mid-turn
/// (`ProviderCrashed`) on an ordinary non-goal turn before surfacing the failure notice.
pub const PROVIDER_CRASHED_TURN_MAX_RETRIES: u32 = 1;

/// How an automatic recovery turn should be phrased for the restarted provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnresponsiveRetryMode {
    /// Re-submit the original request text (e.g. silent `StreamEnded` retry).
    ResendRequest,
    /// Continue after a mid-turn provider crash without re-sending already executed steps.
    ContinueCrashedTurn,
}

/// Whether `prompt_id` belongs to an active, unpaused `/goal` work turn (initial or continuation,
/// excluding completion checks) that should retry with backoff on retryable provider errors.
pub fn is_goal_continuation_turn(task: &AgentTaskExecution, prompt_id: &str) -> bool {
    if task.state != ExecutionState::Working
        || ledger::goals::is_check(task, prompt_id)
        || ledger::goals::is_completion_check_prompt_id(prompt_id)
        || task.pending_prompt_id.as_deref().is_some_and(|pending| {
            pending != prompt_id
                || ledger::goals::is_check(task, pending)
                || ledger::goals::is_completion_check_prompt_id(pending)
        })
    {
        return false;
    }
    task.goal.as_ref().is_some_and(|goal| !goal.paused)
}

fn is_terminal_attachment(attachment: &crate::attachment::RuntimeAttachment) -> bool {
    matches!(
        attachment.capability_level(),
        crate::attachment::ClientCapabilityLevel::FullTerminal
            | crate::attachment::ClientCapabilityLevel::InteractiveStructured
    )
}

/// `admitted_attachment_level` gives an agent this level, or a terminal's when it asks for one and
/// acts for the owner.
fn is_agent_attachment(attachment: &crate::attachment::RuntimeAttachment) -> bool {
    attachment.capability_level() == crate::attachment::ClientCapabilityLevel::AutomationOnly
}

/// A control arrives only as the request of the owner's terminal or of an agent that acts for the
/// owner; the router checks that before it gets here.
pub fn may_control_goals(attachment: &crate::attachment::RuntimeAttachment, owner: &str) -> bool {
    attachment.owner_user_id() == owner
        && (is_terminal_attachment(attachment) || is_agent_attachment(attachment))
}

#[derive(Debug, PartialEq, Eq)]
pub struct GoalPrompt {
    pub objective: String,
    pub minutes: u32,
}

pub fn parse_goal_prompt(text: &str) -> Result<Option<GoalPrompt>, DaemonError> {
    let text = text.trim();
    let Some(rest) = text
        .strip_prefix("/goal")
        .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
    else {
        return Ok(None);
    };
    let mut rest = rest.trim();
    let mut minutes = 10;
    if let Some(options) = rest.strip_prefix("--interval ") {
        let (n, objective) = options
            .split_once(char::is_whitespace)
            .ok_or_else(|| ledger::error("usage: /goal [--interval 1–60] <objective>"))?;
        minutes = n
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=60).contains(n))
            .ok_or_else(|| ledger::error("goal interval must be 1–60 minutes"))?;
        rest = objective.trim();
    }
    if rest.is_empty() || rest.len() > ledger::goals::RESULT_LIMIT {
        return Err(ledger::error("usage: /goal [--interval 1–60] <objective>"));
    }
    Ok(Some(GoalPrompt {
        objective: rest.into(),
        minutes,
    }))
}

/// Row 1465: the text and goal of an edited queued `/goal`. Plain text is the new objective with
/// the same check-in interval; a new `/goal [--interval N] <objective>` is parsed and validated as
/// at admission, and its objective becomes the text.
pub fn edited_queued_goal(
    text: &str,
    current: &crate::session::PendingGoal,
) -> Result<(String, crate::session::PendingGoal), DaemonError> {
    if let Some(goal) = parse_goal_prompt(text)? {
        return Ok((
            goal.objective.clone(),
            crate::session::PendingGoal {
                objective: goal.objective,
                minutes: goal.minutes,
            },
        ));
    }
    let objective = text.trim();
    if objective.is_empty() || objective.len() > ledger::goals::RESULT_LIMIT {
        return Err(ledger::error("usage: /goal [--interval 1–60] <objective>"));
    }
    Ok((
        objective.to_string(),
        crate::session::PendingGoal {
            objective: objective.to_string(),
            minutes: current.minutes,
        },
    ))
}

pub fn goal_resume_has_unsettled_turn(task: &AgentTaskExecution, active: Option<&str>) -> bool {
    active.is_some_and(|id| {
        id == task.prompt_id
            || task.pending_prompt_id.as_deref() == Some(id)
            || task
                .goal
                .as_ref()
                .is_some_and(|goal| goal.original_prompt_id == id)
            || ledger::completion::evaluation(task)
                .is_some_and(|check| check.prompt_id == id || check.work_prompt_id == id)
    })
}

/// Row 1649: the first messages of goals that are admitted but not yet active or queued, by prompt
/// id. The agent of such a goal is still starting, so its turn shows nowhere else.
#[derive(Clone, Default)]
pub struct GoalFirstMessages(Arc<std::sync::Mutex<std::collections::HashSet<String>>>);

impl GoalFirstMessages {
    fn ids(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Marks the message as on its way until the returned value is dropped.
    pub fn send(&self, prompt_id: &str) -> GoalFirstMessage {
        self.ids().insert(prompt_id.to_string());
        GoalFirstMessage {
            messages: self.clone(),
            prompt_id: prompt_id.to_string(),
        }
    }
}

pub struct GoalFirstMessage {
    messages: GoalFirstMessages,
    prompt_id: String,
}

impl Drop for GoalFirstMessage {
    fn drop(&mut self) {
        self.messages.ids().remove(&self.prompt_id);
    }
}

/// What the end of a completion check's service bound did to its task.
pub enum CheckExpiry {
    Retried,
    Blocked(Box<AgentTaskExecution>),
    Unchanged,
}

impl KernelRuntimeOwnedState {
    fn ensure_no_other_unfinished_goal(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        if self
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))?
            .iter()
            .any(|t| {
                t.goal.is_some()
                    && t.task_id != prompt_id
                    && !matches!(
                        t.state,
                        ledger::ExecutionState::Done | ledger::ExecutionState::Cancelled
                    )
            })
        {
            return Err(ledger::error(
                "this agent already has an unfinished goal; resume, edit or cancel it",
            ));
        }
        Ok(())
    }

    /// `agent_user`: whom the agent acts for that sent this request itself. An agent's attachment
    /// is always an automated one, and so are those that deliver schedules, App prompts and
    /// messages; their words may come from outside, so without a sending agent they start no goal.
    pub fn validate_goal_request(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        agent_user: Option<&str>,
    ) -> Result<(), DaemonError> {
        if !self.config_projection.snapshot().room_agent_tools {
            return Err(ledger::error(
                "hybrid goals require room agent tools; update the kernel configuration",
            ));
        }
        let attachment = self.ensure_attachment_in_session(session_id, attachment_id)?;
        let session = self.session_store.get_session(session_id)?;
        let agent = self.agent_store.get_agent(agent_id)?;
        let agent_of_owner = agent_user.is_some_and(|user| {
            self.room_member_user_id_in(session.owner_user_id(), user) == session.owner_user_id()
        });
        if attachment.owner_user_id() != session.owner_user_id()
            || !(is_terminal_attachment(&attachment)
                || (agent_of_owner && is_agent_attachment(&attachment)))
            || agent.session_id() != session.id()
            || agent.is_metaagent()
        {
            return Err(ledger::error(
                "only the room owner can start a goal on an ordinary room agent",
            ));
        }
        self.ensure_no_other_unfinished_goal(session.id(), agent.id(), prompt_id)?;
        let tasks = self
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent.id()))?;
        let (active, queued) = self.prompt_state_owner.state_parts(&session, agent.id());
        let queued_goal = active
            .into_iter()
            .chain(queued)
            // A turn whose goal already started keeps the field; only a goal still waiting counts.
            .any(|p| {
                p.id() != prompt_id
                    && p.pending_goal().is_some()
                    && !tasks
                        .iter()
                        .any(|t| t.task_id == p.id() && t.goal.is_some())
            });
        if queued_goal {
            return Err(ledger::error(
                "this agent already has a goal waiting in its queue; remove it from the queue first",
            ));
        }
        Ok(())
    }

    pub fn validate_goal_prompt(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        agent_user: Option<&str>,
    ) -> Result<(), DaemonError> {
        if parse_goal_prompt(prepared.prompt.prompt())?.is_none() {
            return Ok(());
        }
        self.validate_goal_request(
            &prepared.session_id,
            prepared.prompt.target_agent_id(),
            prepared.prompt.source_attachment_id(),
            prepared.prompt.id(),
            agent_user,
        )
    }

    /// Admits the goal a `/goal` prompt names. A prompt that will wait in its agent's queue keeps
    /// the goal on the prompt and starts it when its turn starts (`start_pending_goal`): until
    /// then the agent shows only the queued prompt, never a working goal (Row 1465).
    pub fn admit_goal_prompt(
        &self,
        prepared: &mut crate::app::KernelPreparedPromptSubmission,
        waits_in_queue: bool,
        agent_user: Option<&str>,
    ) -> Result<(), DaemonError> {
        let Some(goal) = parse_goal_prompt(prepared.prompt.prompt())? else {
            return Ok(());
        };
        self.validate_goal_prompt(prepared, agent_user)?;
        if waits_in_queue {
            prepared.prompt = prepared
                .prompt
                .clone()
                .with_prompt_text(goal.objective.clone());
            prepared
                .prompt
                .set_pending_goal(crate::session::PendingGoal {
                    objective: goal.objective,
                    minutes: goal.minutes,
                });
            return Ok(());
        }
        self.start_goal(
            &prepared.session_id,
            prepared.prompt.id(),
            goal.objective.clone(),
            goal.minutes,
        )?;
        prepared.prompt = prepared.prompt.clone().with_prompt_text(goal.objective);
        Ok(())
    }

    /// Whether a `/goal` prompt for a local agent waits behind other work: the queue owner would
    /// queue it (the agent runs or queues a turn, or it is forced), or it waits for a provider
    /// launch or a Vault unlock.
    /// A remote agent's goal starts at admission as before; its worker owns the queue.
    pub fn goal_prompt_waits_in_queue(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        queued_for_launch: bool,
    ) -> Result<bool, DaemonError> {
        if parse_goal_prompt(prepared.prompt.prompt())?.is_none() {
            return Ok(false);
        }
        let agent_id = prepared.prompt.target_agent_id();
        if self
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .is_some()
        {
            return Ok(false);
        }
        if queued_for_launch {
            return Ok(true);
        }
        let session = self.session_store.get_session(&prepared.session_id)?;
        Ok(self.prompt_state_owner.admission_would_queue(
            &session,
            &prepared.prompt,
            prepared.force_queue,
        ))
    }

    /// Starts the goal a queued `/goal` prompt carries once its turn binds its provider run.
    /// A goal that cannot start leaves the turn running as ordinary work, with a log line.
    pub fn start_pending_goal(&self, room: &str, agent: &str, prompt: &str) {
        let active = self
            .session_store
            .get_session(room)
            .ok()
            .and_then(|session| {
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, agent)
            });
        let active_id = active.as_ref().map(|active| active.id().to_string());
        let Some(active) = active.filter(|active| active.id() == prompt) else {
            crate::logging::warn_with_fields(
                "runtime.agent_goal",
                "a turn bound its run while another prompt was active; a queued goal on it cannot start",
                serde_json::json!({"room_id": room, "agent_id": agent, "prompt_id": prompt, "active_prompt_id": active_id}),
            );
            return;
        };
        let Some(goal) = active.pending_goal().cloned() else {
            return;
        };
        if let Err(error) = self.start_goal(room, prompt, goal.objective, goal.minutes) {
            crate::logging::warn_with_fields(
                "runtime.agent_goal",
                "a queued goal did not start with its turn",
                serde_json::json!({"room_id": room, "agent_id": agent, "prompt_id": prompt, "error": error.to_string()}),
            );
        }
    }

    fn start_goal(
        &self,
        room: &str,
        task: &str,
        objective: String,
        minutes: u32,
    ) -> Result<(), DaemonError> {
        self.durable_state_store
            .agent_lifecycle(Operation::StartGoal {
                task: task.into(),
                owner: self.session_store.get_session(room)?.owner_user_id().into(),
                // The owner typed the objective; Room protection covers values
                // the product holds, never the owner's own text.
                objective,
                minutes,
                now: crate::session::unix_epoch_ms(),
            })?;
        Ok(())
    }

    /// Row 1649: a Resume before the goal's first message arrived would send the work twice. Ask
    /// this before looking for an active turn: the message turns active before it leaves this set.
    pub fn ensure_goal_first_message_arrived(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        if task.goal.as_ref().is_some_and(|goal| {
            self.goal_first_messages
                .ids()
                .contains(&goal.original_prompt_id)
        }) {
            return Err(ledger::error(
                "the agent is still starting. Wait until it has started, then press Resume again",
            ));
        }
        Ok(())
    }

    pub fn clear_goal_continuation_retries(&self, task_id: &str) {
        self.goal_continuation_retries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(task_id);
    }

    pub fn clear_unresponsive_turn_retries(&self, agent_id: &str) {
        self.unresponsive_turn_retries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(agent_id);
    }

    pub fn next_unresponsive_turn_retry(
        &self,
        agent_id: &str,
        max_retries: u32,
    ) -> Option<(u32, u64)> {
        let mut retries = self
            .unresponsive_turn_retries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = retries
            .get(agent_id)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        if next > max_retries {
            retries.remove(agent_id);
            return None;
        }
        retries.insert(agent_id.to_string(), next);
        let base_ms = self
            .goal_continuation_retry_base_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        let shift = next.saturating_sub(1).min(4);
        let delay_ms = base_ms.saturating_mul(1u64 << shift);
        Some((next, delay_ms))
    }

    pub fn next_goal_continuation_retry_attempt(&self, task_id: &str) -> Option<(u32, u64)> {
        let mut retries = self
            .goal_continuation_retries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = retries.get(task_id).copied().unwrap_or(0).saturating_add(1);
        if next > GOAL_CONTINUATION_MAX_RETRIES {
            retries.remove(task_id);
            return None;
        }
        retries.insert(task_id.to_string(), next);
        let base_ms = self
            .goal_continuation_retry_base_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        let shift = next.saturating_sub(1).min(4);
        let delay_ms = base_ms.saturating_mul(1u64 << shift);
        Some((next, delay_ms))
    }

    pub fn try_schedule_goal_continuation_retry(
        &self,
        task: &AgentTaskExecution,
        prompt_id: &str,
        reason: &str,
    ) -> Result<Option<(AgentTaskExecution, u64)>, DaemonError> {
        if !is_goal_continuation_turn(task, prompt_id) {
            return Ok(None);
        }
        let Some((attempt, delay_ms)) = self.next_goal_continuation_retry_attempt(&task.task_id)
        else {
            return Ok(None);
        };
        let Outcome::Task(next) =
            self.durable_state_store
                .agent_lifecycle(Operation::RetryGoalContinuation {
                    task: task.task_id.clone(),
                    prompt: prompt_id.to_string(),
                    attempt,
                    max_attempts: GOAL_CONTINUATION_MAX_RETRIES,
                    reason: reason.to_string(),
                    now: crate::session::unix_epoch_ms(),
                })?
        else {
            return Ok(None);
        };
        Ok(Some((next, delay_ms)))
    }

    /// Admit a `/goal` edited onto an already-queued prompt. Callers must run
    /// `validate_goal_request` before taking the `prompt_state_owner` lock; this method
    /// re-checks the unfinished-goal invariant and touches only `durable_state_store`.
    pub fn start_edited_queued_goal(
        &self,
        session_id: &str,
        agent_id: &str,
        owner_user_id: &str,
        prompt_id: &str,
        goal: &GoalPrompt,
    ) -> Result<(), DaemonError> {
        self.ensure_no_other_unfinished_goal(session_id, agent_id, prompt_id)?;
        let owner = owner_user_id.to_string();
        let now = crate::session::unix_epoch_ms();
        let created_task = if self
            .durable_state_store
            .agent_turn_or_continuation_task(session_id, agent_id, prompt_id)?
            .is_none()
        {
            self.durable_state_store.agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: session_id.into(),
                agent: agent_id.into(),
                prompt: prompt_id.into(),
                run: None,
                now,
            })?;
            true
        } else {
            false
        };
        if let Err(err) = self
            .durable_state_store
            .agent_lifecycle(Operation::StartGoal {
                task: prompt_id.into(),
                owner,
                objective: goal.objective.clone(),
                minutes: goal.minutes,
                now,
            })
        {
            if created_task {
                let _ = self.withdraw_agent_task(prompt_id);
            }
            return Err(err);
        }
        Ok(())
    }
}

pub struct GoalControlInput<'a> {
    pub session_id: &'a str,
    pub owner: &'a str,
    pub target_agent_id: Option<&'a str>,
    pub goal_id: &'a str,
    pub revision: u64,
    pub action: &'a str,
    pub value: Option<String>,
    pub sudo: Option<&'a crate::local::KernelSudoTurn>,
}

impl KernelRuntimeState {
    pub fn spawn_unresponsive_turn_retry(
        &self,
        room_id: String,
        agent_id: String,
        original_prompt: crate::session::PromptQueueItem,
        delay_ms: u64,
        mode: UnresponsiveRetryMode,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            let Ok(agent) = state.owned.agent_store.get_agent(&agent_id) else {
                state.owned.clear_unresponsive_turn_retries(&agent_id);
                return;
            };
            if agent.archived() || agent.session_id() != room_id {
                state.owned.clear_unresponsive_turn_retries(&agent_id);
                return;
            }
            let Ok(session) = state.owned.session_store.get_session(&room_id) else {
                state.owned.clear_unresponsive_turn_retries(&agent_id);
                return;
            };
            if session.status() == crate::session::SessionStatus::Ended {
                state.owned.clear_unresponsive_turn_retries(&agent_id);
                return;
            }
            // Another message may have started a turn meanwhile. The failure notice was held back
            // for this retry, so it still goes out and waits in the queue behind that turn.
            let retry_result = match mode {
                UnresponsiveRetryMode::ResendRequest => {
                    state
                        .retry_stalled_prompt(&agent, &original_prompt, None)
                        .await
                }
                UnresponsiveRetryMode::ContinueCrashedTurn => {
                    state
                        .continue_crashed_prompt(&agent, &original_prompt)
                        .await
                }
            };
            if let Err(error) = retry_result {
                state.owned.clear_unresponsive_turn_retries(&agent_id);
                crate::logging::warn_with_fields(
                    "daemon.provider",
                    "automatic retry after unresponsive provider failed",
                    serde_json::json!({
                        "session_id": room_id,
                        "agent_id": agent_id,
                        "prompt_id": original_prompt.id(),
                        "error": crate::secret_redaction::redact_secrets(&error.to_string()).into_owned(),
                    }),
                );
            }
        });
    }

    pub fn spawn_goal_continuation_retry(
        &self,
        task: AgentTaskExecution,
        source_attachment_id: String,
        delay_ms: u64,
    ) {
        let state = self.clone();
        let task_id = task.task_id.clone();
        let expected_pending_prompt_id = task.pending_prompt_id.clone();
        let expected_objective_revision = task.goal.as_ref().map(|g| g.objective_revision);
        let room_id = task.room_id.clone();
        tokio::spawn(async move {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            let Ok(Some(current)) = state.owned.durable_state_store.agent_task(&task_id) else {
                state.owned.clear_goal_continuation_retries(&task_id);
                return;
            };
            // An owner control (pause/cancel/edit/resume) or another transition supersedes this
            // scheduled retry, while a harmless `goal interval` update preserves the same pending
            // continuation prompt and objective revision.
            if expected_pending_prompt_id.is_none()
                || current.pending_prompt_id != expected_pending_prompt_id
                || current.state != ExecutionState::Working
                || current.goal.as_ref().is_none_or(|g| {
                    g.paused || Some(g.objective_revision) != expected_objective_revision
                })
            {
                return;
            }
            let context = state
                .owned
                .goal_continuation_context(&current)
                .ok()
                .flatten()
                .unwrap_or_else(|| "Continue working toward the goal.".to_string());
            let attachment = state
                .owned
                .agent_store
                .get_agent(&current.agent_id)
                .ok()
                .and_then(|agent| {
                    state
                        .ensure_agent_message_attachment(&current.room_id, &agent)
                        .ok()
                })
                .unwrap_or(source_attachment_id);
            if let Err(error) =
                Box::pin(state.dispatch_task_continuation(&current, &attachment, context)).await
            {
                let safe_error =
                    crate::secret_redaction::redact_secrets(&error.to_string()).into_owned();
                let prompt = state
                    .owned
                    .durable_state_store
                    .agent_task(&current.task_id)
                    .ok()
                    .flatten()
                    .map_or_else(|| current.prompt_id.clone(), |t| t.prompt_id);
                if let Ok(Some((next, next_delay_ms))) = state
                    .owned
                    .try_schedule_goal_continuation_retry(&current, &prompt, &safe_error)
                {
                    state.publish_task_change(&room_id);
                    state.spawn_goal_continuation_retry(next, attachment, next_delay_ms);
                    return;
                }
                state
                    .owned
                    .clear_goal_continuation_retries(&current.task_id);
                let _ = state
                    .owned
                    .durable_state_store
                    .agent_lifecycle(Operation::Block {
                        task: current.task_id.clone(),
                        prompt,
                        reason: format!(
                            "Goal continuation retry failed after {GOAL_CONTINUATION_MAX_RETRIES} attempts: {safe_error}; inspect and resume"
                        ),
                    });
                state.publish_task_change(&room_id);
            }
        });
    }

    pub fn goal_status_for_room(
        &self,
        session_id: &str,
        target_agent_id: Option<&str>,
    ) -> Result<Vec<AgentTaskExecution>, DaemonError> {
        Ok(self
            .owned
            .durable_state_store
            .agent_tasks(Some(session_id), target_agent_id)?
            .into_iter()
            .filter(|task| task.goal.is_some())
            .collect())
    }

    pub async fn control_goal_for_owner(
        &self,
        input: GoalControlInput<'_>,
    ) -> Result<AgentTaskExecution, DaemonError> {
        let GoalControlInput {
            session_id,
            owner,
            target_agent_id,
            goal_id,
            revision,
            action,
            value,
            sudo,
        } = input;
        let started = std::time::Instant::now();
        let session = self.owned.session_store.get_session(session_id)?;
        if session.owner_user_id() != owner {
            return Err(ledger::error("only the room owner controls a goal"));
        }
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), target_agent_id)?
            .into_iter()
            .find(|t| t.goal.as_ref().is_some_and(|g| g.id == goal_id))
            .ok_or_else(|| ledger::error("goal unavailable in this room"))?;
        if action == "resume" {
            self.ensure_goal_resume_ready(&session, &task)?;
        }
        let looked_up = std::time::Instant::now();
        if action != "interval" {
            self.owned.clear_goal_continuation_retries(&task.task_id);
        }
        // A goal's cancel ends its task as any cancellation does, decided with queued activation.
        let Outcome::Task(next) = self.owned.commit_task_cancellation(
            session.id(),
            &task.agent_id,
            Operation::ControlGoal {
                task: task.task_id.clone(),
                owner: owner.into(),
                revision,
                action: action.into(),
                value,
                now: crate::session::unix_epoch_ms(),
            },
        )?
        else {
            unreachable!()
        };
        let committed = std::time::Instant::now();
        self.retract_stale_task_owner_interactions(&next.room_id)
            .await;
        if action == "resume" {
            let resumed = async {
                if let Some(sudo) = sudo {
                    self.bind_sudo_goal_resume(sudo, &next)?;
                }
                let agent = self.owned.agent_store.get_agent(&next.agent_id)?;
                let attachment = self.ensure_agent_message_attachment(&next.room_id, &agent)?;
                Box::pin(
                    self.dispatch_task_continuation_with_context(
                        &next,
                        &attachment,
                        self.owned
                            .goal_continuation_context(&next)?
                            .unwrap_or_default(),
                        sudo.map(|_| "The owner explicitly resumed this existing goal with /sudo /goal resume and authorized a fresh task-bound sudo window with a passkey. This kernel continuation is the receipt of that owner action; no separate inbox receipt is required. The existing live sudo window applies to this task and its correlated continuations. Use chariox_kernel_request for the remaining kernel operations while the window is live. The continuation itself does not mint authority, and cannot answer approvals. Never ask for or accept a passkey in agent output.".to_owned()),
                    ),
                )
                .await
            }
            .await;
            if let Err(error) = resumed {
                // A failed authorization or dispatch cannot leave resumed work
                // claiming to run without an executor. Keep the original task.
                self.owned.durable_state_store.agent_lifecycle(Operation::Block {
                    task: next.task_id.clone(), prompt: next.prompt_id.clone(),
                    reason: format!("Goal resume failed: {}. Retry /sudo /goal resume when the provider is ready.", crate::secret_redaction::redact_secrets(&error.to_string())),
                })?;
                self.owned.session_snapshot(session.id())?;
                self.owned
                    .terminal_stream
                    .notify_terminal_projection_change(session.id());
                return Err(error);
            }
        } else if action == "cancel" {
            Box::pin(self.cancel_agent_task_resources(&next)).await?;
        } else if action == "pause" {
            self.stop_goal_turn(&task).await?;
        } else if action == "edit" {
            if next.state == ExecutionState::Working && next.pending_prompt_id.is_some() {
                let continued = async {
                    self.stop_goal_turn(&task).await?;
                    let agent = self.owned.agent_store.get_agent(&next.agent_id)?;
                    let attachment = self.ensure_agent_message_attachment(&next.room_id, &agent)?;
                    Box::pin(
                        self.dispatch_task_continuation_with_context(
                            &next,
                            &attachment,
                            self.owned
                                .goal_continuation_context(&next)?
                                .unwrap_or_default(),
                            None,
                        ),
                    )
                    .await
                }
                .await;
                if let Err(error) = continued {
                    // A failed stop or dispatch cannot leave an edited running goal claiming to run
                    // without an executor. Clear the pending continuation and block cleanly.
                    let pending = next
                        .pending_prompt_id
                        .clone()
                        .unwrap_or_else(|| next.prompt_id.clone());
                    let _ = self.owned.durable_state_store.agent_lifecycle(
                        Operation::EndFailedTurn {
                            task: next.task_id.clone(),
                            prompt: pending,
                            reason: format!(
                                "Goal edit could not start the updated objective: {}. Resume when the provider is ready.",
                                crate::secret_redaction::redact_secrets(&error.to_string())
                            ),
                        },
                    );
                    self.owned.session_snapshot(session.id())?;
                    self.owned
                        .terminal_stream
                        .notify_terminal_projection_change(session.id());
                    return Err(error);
                }
            } else {
                self.stop_goal_turn(&task).await?;
            }
        }
        let effects_completed = std::time::Instant::now();
        let snapshot = self.owned.session_snapshot(session.id())?;
        self.owned
            .terminal_stream
            .notify_terminal_projection_change(session.id());
        let task = snapshot
            .agent_tasks()
            .iter()
            .find(|t| t.task_id == next.task_id)
            .cloned()
            .ok_or_else(|| ledger::error("controlled task projection unavailable"))?;
        crate::runtime::command_latency::log_goal_control_phases(
            &task.task_id,
            action,
            looked_up.duration_since(started),
            committed.duration_since(looked_up),
            effects_completed.duration_since(committed),
            effects_completed.elapsed(),
        );
        Ok(task)
    }

    pub async fn stop_goal_turn(&self, task: &AgentTaskExecution) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(&task.room_id)?;
        let check = ledger::completion::evaluation(task)
            .filter(|e| e.result.is_none())
            .map(|e| e.prompt_id.as_str());
        if let Some(queue) = session.queued_prompts_for_agent(&task.agent_id) {
            for prompt in queue.iter().filter(|p| {
                p.id() == task.prompt_id
                    || Some(p.id()) == task.pending_prompt_id.as_deref()
                    || Some(p.id()) == check
            }) {
                self.owned.cancel_queued_prompt_of_any_window(
                    &task.room_id,
                    &task.agent_id,
                    prompt.source_attachment_id(),
                    prompt.id(),
                )?;
            }
        }
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .filter(|p| {
                p.id() == task.prompt_id
                    || Some(p.id()) == task.pending_prompt_id.as_deref()
                    || Some(p.id()) == check
            })
        else {
            return Ok(());
        };
        // The turn is named: the window that sent it may be gone, and its successor is not meant.
        let remote = match self
            .cancel_remote_agent_prompt_if_matches(
                &task.room_id,
                &task.agent_id,
                prompt.source_attachment_id(),
                Some(prompt.id()),
                None,
            )
            .await
        {
            // It ended by itself meanwhile.
            Err(DaemonError::NoActivePrompt { .. }) => return Ok(()),
            remote => remote?,
        };
        if let Some(cancellation) = remote {
            if let Some(dispatch) = cancellation.dispatch {
                self.spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
            }
        } else {
            let local = match self.owned.cancel_local_prompt_if_matches(
                &task.room_id,
                &task.agent_id,
                prompt.source_attachment_id(),
                Some(prompt.id()),
            ) {
                // It ended by itself meanwhile.
                Err(
                    DaemonError::NoActivePrompt { .. } | DaemonError::NoActiveProviderRun { .. },
                ) => return Ok(()),
                local => local?,
            };
            if let Some(cancellation) = local {
                if let Some(dispatch) = cancellation.dispatch {
                    self.spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
                }
            }
        }
        Ok(())
    }

    /// The owner's Vault unlock is all this agent's pending completion checks
    /// wait for: stop their service bound and say so in the task.
    pub fn begin_vault_wait(&self, session_id: &str, agent_id: &str) -> Vec<(String, String)> {
        let tasks = self
            .owned
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))
            .unwrap_or_default();
        let mut waiting = Vec::new();
        for task in tasks {
            let Some(check) = ledger::completion::evaluation(&task).filter(|e| e.result.is_none())
            else {
                continue;
            };
            let prompt = check.prompt_id.clone();
            match self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::BeginOwnerWait {
                    task: task.task_id.clone(),
                    prompt: prompt.clone(),
                    now: crate::session::unix_epoch_ms(),
                }) {
                Ok(Outcome::Task(_)) => waiting.push((task.task_id, prompt)),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "MP-08/MP-10/MP-11: completion check keeps its service bound")
                }
            }
        }
        self.publish_task_change(session_id);
        waiting
    }

    /// An unlock gives the checks back the time they waited; a refusal ends
    /// them Blocked with the reason, like any other definitive outcome.
    pub async fn end_vault_wait(
        &self,
        session_id: &str,
        waiting: Vec<(String, String)>,
        refusal: Option<String>,
    ) {
        for (task, prompt) in waiting {
            let result = self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::EndOwnerWait {
                    task,
                    prompt,
                    refusal: refusal.clone(),
                    now: crate::session::unix_epoch_ms(),
                });
            match result {
                Ok(Outcome::Task(task)) if task.state == ExecutionState::Blocked => {
                    let _ = self.stop_goal_turn(&task).await;
                    let _ = self.ensure_task_owner_interaction_boxed(task).await;
                }
                Ok(Outcome::Task(task)) => self.arm_goal_check_deadline(&task),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "MP-08/MP-10/MP-11: completion check bound resumes at its next sweep")
                }
            }
        }
        self.publish_task_change(session_id);
    }

    // The owner's Resume answer can need the Vault again; the explicit boxed type is where the
    // recursion between that answer and this wait stops needing itself to prove it is Send.
    fn ensure_task_owner_interaction_boxed(
        &self,
        task: AgentTaskExecution,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), DaemonError>> + Send + '_>>
    {
        Box::pin(self.ensure_task_owner_interaction(task))
    }

    pub fn publish_task_change(&self, session_id: &str) {
        let _ = self.owned.session_snapshot(session_id);
        self.owned
            .terminal_stream
            .notify_terminal_projection_change(session_id);
        // Refresh distinct parent rooms after this room's projection is updated so cross-room
        // parents pick up the child's new task state without stale projection reads.
        let mut parent_rooms = BTreeSet::new();
        for agent in self.owned.agent_store.get_session_agents(session_id) {
            if let Some(parent_id) = agent.parent_agent_id() {
                if let Ok(parent) = self.owned.agent_store.get_agent(parent_id) {
                    if parent.session_id() != session_id {
                        parent_rooms.insert(parent.session_id().to_owned());
                    }
                }
            }
        }
        for parent_room in parent_rooms {
            let _ = self.owned.session_snapshot(&parent_room);
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(&parent_room);
        }
    }

    pub fn arm_goal_check_deadline(&self, task: &AgentTaskExecution) {
        let Some(check) = ledger::completion::evaluation(task).filter(|e| {
            e.result.is_none() && task.pending_prompt_id.as_deref() == Some(e.prompt_id.as_str())
        }) else {
            return;
        };
        let wait = check
            .deadline_ms
            .saturating_sub(crate::session::unix_epoch_ms());
        let state = self.clone();
        let (task_id, room, agent) = (
            task.task_id.clone(),
            task.room_id.clone(),
            task.agent_id.clone(),
        );
        let prompt = check.prompt_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            // The task may have moved on (answered, retried, resumed) since the timer was armed.
            let Some(task) = state
                .owned
                .durable_state_store
                .agent_tasks(Some(&room), Some(&agent))
                .ok()
                .and_then(|tasks| tasks.into_iter().find(|t| t.task_id == task_id))
            else {
                return;
            };
            let expiry = state
                .expire_goal_check(&task, &prompt, crate::session::unix_epoch_ms())
                .await;
            if let Err(error) = &expiry {
                tracing::warn!(%error, "MP-08/MP-10/MP-11: completion check expiry retained for the next sweep");
            }
            if let Ok(CheckExpiry::Blocked(task)) = expiry {
                let task = *task;
                let _ = state.ensure_task_owner_interaction(task.clone()).await;
                let _ = state.owned.session_snapshot(&task.room_id);
                state
                    .owned
                    .terminal_stream
                    .notify_terminal_projection_change(&task.room_id);
            }
        });
    }

    /// The worker lease the agent's next turn runs under; `None` for a local agent.
    pub fn check_lease(&self, agent_id: &str) -> Option<ledger::goals::CheckLease> {
        let agent = self.owned.agent_store.get_agent(agent_id).ok()?;
        let remote = agent.remote_execution()?;
        Some(ledger::goals::CheckLease {
            worker_kernel_id: remote.worker_kernel_id.clone(),
            worker_machine_id: remote.worker_machine_id.clone(),
            execution_lease_id: remote.execution_lease_id.clone(),
            leased_agent_id: remote.leased_agent_id.clone(),
        })
    }

    /// The restarted worker no longer holds the check's turn, so nothing will ever
    /// settle or acknowledge its cancellation: drop it at home so the retry can run.
    fn abandon_check_turn(&self, task: &AgentTaskExecution) -> Result<(), DaemonError> {
        let Some(check) = ledger::completion::evaluation(task).map(|e| e.prompt_id.as_str()) else {
            return Ok(());
        };
        let session = self.owned.session_store.get_session(&task.room_id)?;
        if let Some(queue) = session.queued_prompts_for_agent(&task.agent_id) {
            for prompt in queue.iter().filter(|p| p.id() == check) {
                self.owned.cancel_queued_prompt_of_any_window(
                    &task.room_id,
                    &task.agent_id,
                    prompt.source_attachment_id(),
                    check,
                )?;
            }
        }
        let Some(active) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .filter(|p| p.id() == check)
        else {
            return Ok(());
        };
        self.owned.continue_remote_prompt_cancellation_if_matches(
            &task.room_id,
            &task.agent_id,
            active.source_attachment_id(),
            Some(check),
        )?;
        self.owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &task.room_id,
                &task.agent_id,
                check,
                None,
            )?;
        Ok(())
    }

    /// The check's service bound ran out. A leased worker that restarted inside
    /// the check is back on a new lease and is asked once more; every other
    /// expiry ends the task Blocked with the reason and Resume.
    pub async fn expire_goal_check(
        &self,
        task: &AgentTaskExecution,
        prompt: &str,
        now: u64,
    ) -> Result<CheckExpiry, DaemonError> {
        let store = &self.owned.durable_state_store;
        if let Some(lease) = self.check_lease(&task.agent_id) {
            if let Outcome::Task(retry) = store.agent_lifecycle(Operation::RetryGoalCheck {
                task: task.task_id.clone(),
                prompt: prompt.into(),
                lease,
                now,
            })? {
                self.abandon_check_turn(task)?;
                let agent = self.owned.agent_store.get_agent(&retry.agent_id)?;
                let attachment = self.ensure_agent_message_attachment(&retry.room_id, &agent)?;
                let context = self
                    .owned
                    .goal_continuation_context(&retry)?
                    .unwrap_or_default();
                Box::pin(self.dispatch_task_continuation(&retry, &attachment, context)).await?;
                return Ok(CheckExpiry::Retried);
            }
        }
        match store.agent_lifecycle(Operation::TimeoutGoal {
            task: task.task_id.clone(),
            prompt: prompt.into(),
            now,
        })? {
            Outcome::Task(blocked) => {
                let _ = self.stop_goal_turn(&blocked).await;
                Ok(CheckExpiry::Blocked(Box::new(blocked)))
            }
            _ => Ok(CheckExpiry::Unchanged),
        }
    }

    /// Resolve terminal shorthand before collecting authority, then fence the
    /// same goal and revision when an owner answers the sudo popup.
    pub fn prepare_goal_control(
        &self,
        request: &crate::local::SubmitPromptRequest,
        owner: &str,
    ) -> Result<Option<crate::local::SubmitPromptRequest>, DaemonError> {
        let owner = &self.room_member_user_id(&request.session_id, owner);
        let Some(rest) = request.prompt.trim().strip_prefix("/goal ") else {
            return Ok(None);
        };
        let mut words = rest.splitn(4, ' ');
        let action = words.next().unwrap_or_default();
        if !matches!(action, "pause" | "resume" | "cancel" | "interval" | "edit") {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let attachment = self
            .owned
            .ensure_attachment_in_session(session.id(), &request.attachment_id)?;
        if session.owner_user_id() != owner || !may_control_goals(&attachment, owner) {
            return Err(ledger::error("only the room owner controls a goal"));
        }
        let rest = rest.strip_prefix(action).unwrap_or_default().trim();
        if rest.starts_with("goal:") {
            return Ok(Some(request.clone()));
        }
        let agent = request
            .target_agent_id
            .as_deref()
            .or(session.focused_agent_id())
            .ok_or_else(|| ledger::error("goal control needs a focused agent"))?;
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent))?
            .into_iter()
            .find(|task| {
                task.goal.is_some()
                    && !matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
            })
            .ok_or_else(|| ledger::error("no active goal on the focused agent"))?;
        let mut request = request.clone();
        request.target_agent_id = Some(agent.into());
        request.prompt = format!(
            "/goal {action} {} {}{}",
            task.goal.as_ref().unwrap().id,
            task.revision,
            if rest.is_empty() {
                String::new()
            } else {
                format!(" {rest}")
            }
        );
        Ok(Some(request))
    }

    pub fn validate_sudo_goal_resume(
        &self,
        request: &crate::local::SubmitPromptRequest,
    ) -> Result<(), DaemonError> {
        let id = request
            .prompt
            .strip_prefix("/goal resume ")
            .and_then(|rest| rest.split_whitespace().next())
            .ok_or_else(|| ledger::error("goal resume needs a goal id"))?;
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), request.target_agent_id.as_deref())?
            .into_iter()
            .find(|task| task.goal.as_ref().is_some_and(|goal| goal.id == id))
            .ok_or_else(|| ledger::error("goal unavailable in this room"))?;
        self.ensure_goal_resume_ready(&session, &task)
    }

    fn ensure_goal_resume_ready(
        &self,
        session: &crate::session::RuntimeSession,
        task: &AgentTaskExecution,
    ) -> Result<(), DaemonError> {
        if self.owned.goal_has_native_approval(task) {
            return Err(ledger::error(
                "answer the pending native approval before resuming this goal",
            ));
        }
        self.owned.ensure_goal_first_message_arrived(task)?;
        if goal_resume_has_unsettled_turn(
            task,
            self.owned
                .prompt_state_owner
                .active_prompt_for_agent(session, &task.agent_id)
                .as_ref()
                .map(|p| p.id()),
        ) {
            return Err(ledger::error(
                "wait for the stopped goal turn to settle before resuming",
            ));
        }
        Ok(())
    }

    /// Owner controls travel as a terminal command on the existing prompt route.
    /// The client includes the displayed task revision, fencing stale views.
    pub async fn control_goal_prompt(
        &self,
        request: &crate::local::SubmitPromptRequest,
        owner: &str,
    ) -> Result<Option<LocalDaemonResponse>, DaemonError> {
        // Goals, tasks and attachments keep the identity the room keeps for its owner: `local` in
        // a room made before enrollment.
        let owner = &self.room_member_user_id(&request.session_id, owner);
        if let Some(response) = self.adopt_legacy_goal(request, owner)? {
            return Ok(Some(response));
        }
        self.control_goal_prompt_with_sudo(request, owner, None)
            .await
    }

    pub async fn control_goal_prompt_with_sudo(
        &self,
        request: &crate::local::SubmitPromptRequest,
        owner: &str,
        sudo: Option<&crate::local::KernelSudoTurn>,
    ) -> Result<Option<LocalDaemonResponse>, DaemonError> {
        let owner = &self.room_member_user_id(&request.session_id, owner);
        let Some(request) = self.prepare_goal_control(request, owner)? else {
            return Ok(None);
        };
        let Some(rest) = request.prompt.trim().strip_prefix("/goal ") else {
            return Ok(None);
        };
        let mut words = rest.splitn(4, ' ');
        let action = words.next().unwrap_or_default();
        if !matches!(action, "pause" | "resume" | "cancel" | "interval" | "edit") {
            return Ok(None);
        }
        let id = words
            .next()
            .ok_or_else(|| ledger::error("usage: /goal <control> <goal-id> <revision> [value]"))?;
        let revision = words
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| ledger::error("goal control needs the displayed revision"))?;
        let raw_value = words.next();
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let attachment = self
            .owned
            .ensure_attachment_in_session(session.id(), &request.attachment_id)?;
        if session.owner_user_id() != owner || !may_control_goals(&attachment, owner) {
            return Err(ledger::error("only the room owner controls a goal"));
        }
        let task = self
            .control_goal_for_owner(GoalControlInput {
                session_id: session.id(),
                owner,
                target_agent_id: request.target_agent_id.as_deref(),
                goal_id: id,
                revision,
                action,
                value: raw_value.map(str::to_owned),
                sudo,
            })
            .await?;
        Ok(Some(LocalDaemonResponse::AgentTaskUpdated {
            session_id: session.id().to_owned(),
            task: Box::new(task),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a12_goal_interval_defaults_and_bounds() {
        assert_eq!(
            parse_goal_prompt("/goal do work").unwrap().unwrap().minutes,
            10
        );
        for n in [1, 60] {
            assert_eq!(
                parse_goal_prompt(&format!("/goal --interval {n} work"))
                    .unwrap()
                    .unwrap()
                    .minutes,
                n
            );
        }
        for text in [
            "/goal",
            "/goal --interval 0 work",
            "/goal --interval 61 work",
            "/goal --interval NaN work",
        ] {
            assert!(parse_goal_prompt(text).is_err());
        }
        assert!(parse_goal_prompt("/goalpost work").unwrap().is_none());
    }

    #[test]
    fn is_goal_continuation_turn_rejects_superseded_turn_when_edit_pending() {
        let mut task = AgentTaskExecution {
            unblock: None,
            task_id: "p".into(),
            room_id: "room".into(),
            agent_id: "agent".into(),
            owner_user_id: "owner".into(),
            prompt_id: "p".into(),
            pending_prompt_id: Some("goal-continue-p-1".into()),
            provider_run_id: Some("run".into()),
            state: ExecutionState::Working,
            revision: 3,
            blocked_revision: 0,
            correction_used: false,
            owner_action: None,
            question_reply: None,
            reason: "Owner edited objective; continuing with the updated objective".into(),
            wait: None,
            obligations: vec![],
            goal: Some(ledger::goals::AgentGoal {
                schema_version: 1,
                id: "goal:p".into(),
                owner_user_id: "owner".into(),
                room_id: "room".into(),
                agent_id: "agent".into(),
                objective: "Updated".into(),
                original_prompt_id: "p".into(),
                legacy_run_id: None,
                objective_revision: 2,
                created_at_ms: 1,
                active_elapsed_ms: 0,
                waiting_elapsed_ms: 0,
                state_since_ms: 1,
                check_in_minutes: 10,
                next_check_in_ms: None,
                paused: false,
                continuation_sequence: 1,
                check_count: 0,
                evaluation: None,
                final_answer: None,
                evidence: vec![],
            }),
            for_a_guest: false,
            last_progress_at_ms: 1,
        };
        assert!(
            !is_goal_continuation_turn(&task, "p"),
            "old superseded turn must not schedule a retry over the edited continuation"
        );
        assert!(
            is_goal_continuation_turn(&task, "goal-continue-p-1"),
            "the edited continuation itself remains eligible for transient retry"
        );
        task.pending_prompt_id = None;
        assert!(is_goal_continuation_turn(&task, "p"));
    }
}
