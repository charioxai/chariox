// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02: durable intent before official provider I/O.
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AttemptOutcome, ExecutionState, Operation, Outcome,
};
use crate::session::PromptWriter;
/// Rows one wake may carry beyond its lead; later rows get the next wake.
const MAX_WAKE_BATCH: usize = 63;
/// How long a steer waits for the running turn's provider lane.
const STEER_LANE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// Maximum time a concurrent caller waits on an in-flight delivery of the same sequence before
/// returning `HandedOff` (bounded well inside `attempt_urgent_agent_message`'s 750 ms budget so
/// callers never hang behind a slow or lost remote steer).
const IN_FLIGHT_DELIVERY_JOIN_WAIT: std::time::Duration = std::time::Duration::from_millis(500);
/// Maximum inline redelivery retries when a steer races with the target turn ending (or starting).
const MAX_INLINE_STEER_RETRIES: usize = 3;

fn names_task(event: &ledger::InboxEvent, task: &str) -> bool {
    event.payload["task_id"].as_str() == Some(task)
        || event.payload["task_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(task)))
}

/// Whether `event` is a non-message wake whose live task already holds an active continuation
/// (`Working` or `Waiting` with a pending or queued prompt). A `Blocked` task's stale
/// `pending_prompt_id` from an interrupted attempt is not an active continuation.
fn task_has_active_continuation(
    event: &ledger::InboxEvent,
    tasks: &[ledger::AgentTaskExecution],
    session: &crate::session::RuntimeSession,
    agent: &str,
) -> bool {
    event.kind != "message"
        && tasks.iter().any(|t| {
            matches!(t.state, ExecutionState::Working | ExecutionState::Waiting)
                && names_task(event, &t.task_id)
                && (t.pending_prompt_id.is_some()
                    || session
                        .queued_prompts_for_agent(agent)
                        .is_some_and(|q| q.iter().any(|p| p.id() == t.prompt_id)))
        })
}

/// Whether an inbox delivery call finished synchronously or handed off a still-pending urgent
/// retry to a background delivery/sweep task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxDeliveryOutcome {
    Settled,
    HandedOff,
}

enum WakeDisposition {
    Retire,
    Hold,
    Deliver,
}
/// What the states of the tasks an event names say about its wake: the
/// source occurrence and a finished or blocked task keep their outcome,
/// so the automatic wake is retired; a proven startup refusal keeps its
/// answer for an explicit Resume.
fn wake_disposition(
    event: &ledger::InboxEvent,
    tasks: &[ledger::AgentTaskExecution],
) -> WakeDisposition {
    // Row 554: a kernel backstop covers the idle interval after a stated wait. A turn that came
    // after the one that armed it ended that interval, and the wait was met or given up.
    // The firing of a one-shot timer reports its label inside `public_answer`.
    if [
        &event.payload["public_answer"]["label"],
        &event.payload["label"],
    ]
    .into_iter()
    .filter_map(|label| label.as_str())
    .any(|label| label.starts_with(super::stranded_agent::BACKSTOP_LABEL))
        && event.payload["task_id"].as_str().is_some_and(|armed_by| {
            tasks
                .iter()
                .position(|task| task.task_id == armed_by)
                .is_some_and(|at| at + 1 < tasks.len())
        })
    {
        return WakeDisposition::Retire;
    }
    // A peer event names the turn that created its persistent follow,
    // not unfinished work whose wake expires when that turn ends. Work the ended turn left
    // running reports its end to the agent, not to the turn.
    if event.kind == "peer_event" || event.payload["after_turn"] == true {
        return WakeDisposition::Deliver;
    }
    // A recurring timer the ended turn left armed wakes the agent (row 619), with the fire that
    // was queued while that turn still ran too: it is the agent's, not the turn's.
    if event.kind == "timer_fired"
        && event.payload["task_id"].as_str().is_some_and(|armed_by| {
            tasks.iter().any(|task| {
                task.task_id == armed_by
                    && task.state == ExecutionState::Done
                    && task.obligations.iter().any(|o| {
                        event.payload["wake_id"].as_str() == Some(o.id.as_str())
                            && o.outlives_turn()
                            && o.dispatch_state != "cancel_requested"
                    })
            })
        })
    {
        return WakeDisposition::Deliver;
    }
    let mut ids = Vec::new();
    if let Some(id) = event.payload["task_id"].as_str() {
        ids.push(id);
    }
    if let Some(more) = event.payload["task_ids"].as_array() {
        ids.extend(more.iter().filter_map(|v| v.as_str()));
    }
    if !ids.is_empty()
        && ids.iter().all(|id| {
            tasks
                .iter()
                .find(|t| t.task_id == *id)
                .is_none_or(|t| matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled))
        })
    {
        return WakeDisposition::Retire;
    }
    let waiting = |id: &&str| {
        tasks
            .iter()
            .any(|t| t.task_id == *id && t.state == ExecutionState::Waiting)
    };
    if ids.iter().any(|id| {
        tasks
            .iter()
            .any(|t| t.task_id == *id && t.state == ExecutionState::Blocked)
    }) && !ids.iter().any(waiting)
    {
        if event.attempted_at_ms.is_some()
            && event.submit_epoch.is_none()
            && tasks.iter().any(|task| {
                task.state == ExecutionState::Blocked
                    && task.wait.is_some()
                    && ids.contains(&task.task_id.as_str())
            })
        {
            return WakeDisposition::Hold;
        }
        return WakeDisposition::Retire;
    }
    WakeDisposition::Deliver
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YieldedTurnSettle {
    NotYielded,
    Deferred,
    Settled,
}

impl KernelRuntimeState {
    /// Schedules at most ONE single-shot follow-up check per `(room, agent)` when the provider
    /// lane was transiently contended. Never chains or spawns a second timer while one is pending.
    fn schedule_single_yielded_turn_settle_check(
        &self,
        room: &str,
        agent: &str,
        delay: std::time::Duration,
    ) {
        let key = (room.to_owned(), agent.to_owned());
        {
            let mut active = self
                .owned
                .yielded_turn_settle_timers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !active.insert(key.clone()) {
                return;
            }
        }
        let state = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            {
                let mut active = state
                    .owned
                    .yielded_turn_settle_timers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                active.remove(&key);
            }
            if state.is_shutting_down() {
                return;
            }
            if matches!(
                state
                    .settle_open_yielded_turn_if_ready(&key.0, &key.1)
                    .await,
                Ok(YieldedTurnSettle::Settled)
            ) {
                let _ = Box::pin(state.deliver_agent_inbox(&key.0, &key.1)).await;
                let _ = state.owned.session_snapshot(&key.0);
            }
        });
    }

    /// Whether `agent` currently has a pending wake or urgent message waiting to be delivered.
    /// Returns `false` whenever an urgent row is `submitting` or `uncertain` so an in-flight or
    /// unconfirmed steer never triggers run retirement.
    pub fn agent_has_deliverable_inbox_work(
        &self,
        room: &str,
        agent: &str,
        tasks: &[ledger::AgentTaskExecution],
    ) -> Result<bool, DaemonError> {
        if let Some(urgent_front) = self
            .owned
            .durable_state_store
            .agent_urgent_delivery_front(room, agent)?
        {
            return Ok(urgent_front.state == "pending");
        }
        Ok(self
            .owned
            .durable_state_store
            .agent_work_delivery_front(room, agent, None)?
            .is_some_and(|front| {
                front.state == "pending"
                    && ((front.kind == "message" && front.urgent)
                        || (front.kind != "message"
                            && matches!(wake_disposition(&front, tasks), WakeDisposition::Deliver)))
            }))
    }

    /// Row 2987 (second half), Antigravity ONLY: when an Antigravity agent already committed
    /// `chariox.events.yield` (`Working` + `task.wait.is_some()`), settle the lingering turn ONLY
    /// on a positive provider sign (final idle `Stop` wrote readable `stop-allowed`,
    /// `model-in-flight` is absent, zero foreground tools, zero `active_background_tools`, zero
    /// in-flight Chariox runtime tool calls, and no `submitting`/`uncertain` urgent steer —
    /// rechecked after taking the lane and pumping output).
    /// Never uses a silence timeout; if the sign is missing/unreadable or any work is active,
    /// returns `NotYielded` so behaviour matches `main` (and non-Antigravity providers are untouched).
    pub async fn settle_open_yielded_turn_if_ready(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<YieldedTurnSettle, DaemonError> {
        let target = self.owned.agent_store.get_agent(agent)?;
        if target.archived() || target.remote_execution().is_some() {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        let session = self.owned.session_store.get_session(room)?;
        let Some(active) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .filter(|prompt| {
                prompt.status() == crate::session::PromptStatus::Running
                    && !prompt.is_external()
                    && prompt.prompt_origin() != crate::session::PromptOrigin::CompletionCheck
                    && !prompt.delivery_pending()
            })
        else {
            return Ok(YieldedTurnSettle::NotYielded);
        };
        let tasks = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))?;
        let active_yielded = tasks.iter().any(|task| {
            task.state == ExecutionState::Working
                && task.prompt_id == active.id()
                && task.wait.is_some()
        });
        if !active_yielded {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        let Some(run) = self.owned.provider_store.get_run_for_agent(room, agent) else {
            return Ok(YieldedTurnSettle::NotYielded);
        };
        // Only Antigravity; Claude, Codex, and OpenCode behave identically to main.
        if crate::provider::canonical_provider_family(run.provider()) != Some("antigravity") {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        let Some(hook_dir) = run
            .process_environment()
            .get(crate::provider::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
            .filter(|value| !value.trim().is_empty())
            .cloned()
        else {
            return Ok(YieldedTurnSettle::NotYielded);
        };
        let has_in_flight_activity = |run_id: &str| {
            self.owned
                .prompt_activity
                .read()
                .get(run_id)
                .is_some_and(|state| {
                    !state.active_tools.is_empty() || !state.active_background_tools.is_empty()
                })
                || self.owned.runtime_tool_call_activity.active_count(run_id) > 0
        };
        let has_in_flight_urgent_steer = || -> Result<bool, DaemonError> {
            Ok(self
                .owned
                .durable_state_store
                .agent_urgent_delivery_front(room, agent)?
                .is_some_and(|front| front.state != "pending"))
        };
        if has_in_flight_activity(run.id())
            || has_in_flight_urgent_steer()?
            || !crate::provider::antigravity_positive_yield_stop_ready(std::path::Path::new(
                &hook_dir,
            ))
        {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        let initial_last_output_ms = run.last_output_at_ms();
        let Ok(_lane) = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            self.provider_runtime_lanes.acquire(run.id()),
        )
        .await
        else {
            self.schedule_single_yielded_turn_settle_check(
                room,
                agent,
                std::time::Duration::from_secs(1),
            );
            return Ok(YieldedTurnSettle::Deferred);
        };
        let has_managed_process = self
            .owned
            .provider_process_tracking
            .read()
            .run_processes
            .contains_key(run.id());
        if has_managed_process && run.state() != crate::provider::ProviderRunState::Ended {
            let recipients = self
                .owned
                .attachment_store
                .list_session_attachment_ids(room);
            let _ = self
                .pump_owned_provider_output(room, run.id(), recipients, false)
                .await;
        }
        let session = self.owned.session_store.get_session(room)?;
        let Some(current) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
        else {
            return Ok(YieldedTurnSettle::Settled);
        };
        if current.id() != active.id() || current.status() != crate::session::PromptStatus::Running
        {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        let Some(refreshed_run) = self
            .owned
            .provider_store
            .get_run_for_agent(room, agent)
            .filter(|current_run| current_run.id() == run.id())
        else {
            return Ok(YieldedTurnSettle::NotYielded);
        };
        let still_yielded = self
            .owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))?
            .iter()
            .any(|task| {
                task.state == ExecutionState::Working
                    && task.prompt_id == active.id()
                    && task.wait.is_some()
            });
        if !still_yielded {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        // Recheck all positive stop conditions and fresh output after acquiring the lane and
        // draining output.
        if has_in_flight_activity(refreshed_run.id())
            || has_in_flight_urgent_steer()?
            || refreshed_run.last_output_at_ms() > initial_last_output_ms
            || !crate::provider::antigravity_positive_yield_stop_ready(std::path::Path::new(
                &hook_dir,
            ))
        {
            return Ok(YieldedTurnSettle::NotYielded);
        }
        // Reconcile any positive `taken/` or `continuation/` steers before retiring the run.
        self.reconcile_taken_antigravity_steers_for_agent(room, agent);
        crate::logging::warn_with_fields(
            "runtime.agent_inbox",
            "settling open yielded Antigravity turn on positive Stop sign so wakes and urgent messages can proceed",
            serde_json::json!({
                "session_id": room,
                "agent_id": agent,
                "provider_run_id": refreshed_run.id(),
                "prompt_id": active.id(),
            }),
        );
        self.settle_owned_provider_prompt_retiring_run(room, refreshed_run.id())
            .await?;
        Ok(YieldedTurnSettle::Settled)
    }

    /// A delivery waits for the person only while the agent's start waits on the Vault unlock
    /// card. Any open card of the agent held every delivery of it, also one whose attempt was
    /// lost, which then sat `submitting` until a restart (row 746).
    pub fn agent_inbox_waits_for_vault(&self, room: &str, agent: &str) -> bool {
        self.owned
            .agent_store
            .get_agent(agent)
            .is_ok_and(|agent| agent.remote_execution().is_none())
            && super::vault_unlock_requests::agent_waits_on_vault(room, agent)
    }

    /// The prompt carries these events' text, so they count as read: a turn
    /// that never opens its inbox must not hand the rows back to pending.
    pub fn mark_prompt_events_shown(
        &self,
        room: &str,
        agent: &str,
        sequences: &[u64],
    ) -> Result<(), DaemonError> {
        if sequences.is_empty() {
            return Ok(());
        }
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::MarkShown {
                room: room.into(),
                agent: agent.into(),
                sequences: sequences.to_vec(),
                reader: None,
            })?;
        let accepted: Vec<ledger::InboxEvent> = sequences
            .iter()
            .filter_map(|sequence| {
                self.owned
                    .durable_state_store
                    .agent_inbox_event(*sequence)
                    .ok()
                    .flatten()
                    .map(|(event, _)| event)
            })
            .filter(|event| {
                event.room_id == room
                    && event.agent_id == agent
                    && matches!(
                        event.state.as_str(),
                        "accepted" | "acknowledged" | "handled"
                    )
            })
            .collect();
        self.wake_delayed_message_senders(room, accepted.iter());
        Ok(())
    }

    /// Marks Antigravity steers that the hook positively claimed (or continuation executed) as
    /// shown in durable state so they are never reverted/replayed on turn end or restart.
    /// Deletes the matching on-disk `taken/` / `continuation/` receipt files only AFTER
    /// `MarkShown` commits durably.
    pub fn mark_claimed_steer_prompt_ids_shown(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_ids: &[String],
    ) {
        let mut committed = Vec::new();
        for steer_prompt_id in prompt_ids {
            match self.owned.durable_state_store.agent_events_for_prompt(
                session_id,
                agent_id,
                steer_prompt_id,
            ) {
                Ok(events) => {
                    let sequences: Vec<u64> =
                        events.into_iter().map(|event| event.sequence).collect();
                    if sequences.is_empty() {
                        committed.push(steer_prompt_id.clone());
                    } else if let Err(error) =
                        self.mark_prompt_events_shown(session_id, agent_id, &sequences)
                    {
                        tracing::warn!(
                            session_id,
                            agent_id,
                            steer_prompt_id,
                            %error,
                            "could not mark claimed steer events shown"
                        );
                    } else {
                        committed.push(steer_prompt_id.clone());
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        session_id,
                        agent_id,
                        steer_prompt_id,
                        %error,
                        "could not look up claimed steer events"
                    );
                }
            }
        }
        if !committed.is_empty() {
            let has_live_run = self
                .owned
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .is_some();
            for dir in self.antigravity_steer_hook_dirs_for_agent(session_id, agent_id) {
                let path = std::path::Path::new(&dir);
                crate::provider::remove_taken_steer_receipts(path, &committed);
                if !has_live_run && crate::provider::read_taken_steer_prompt_ids(path).is_empty() {
                    crate::provider::cleanup_antigravity_steer_hook_dir(path);
                    let _ = self
                        .owned
                        .durable_state_store
                        .clear_agent_steer_hook_dir(session_id, agent_id);
                }
            }
        }
    }

    fn antigravity_steer_hook_dirs_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Vec<String> {
        let mut dirs = Vec::new();
        if let Some(run) = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        {
            if let Some(dir) = run
                .process_environment()
                .get(crate::provider::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
                .filter(|value| !value.trim().is_empty())
            {
                dirs.push(dir.clone());
            }
        }
        if let Ok(Some(durable_dir)) = self
            .owned
            .durable_state_store
            .agent_steer_hook_dir(session_id, agent_id)
        {
            if !durable_dir.trim().is_empty() && !dirs.iter().any(|d| d == &durable_dir) {
                dirs.push(durable_dir);
            }
        }
        dirs
    }

    /// Before settling or cancelling an Antigravity turn (including after a hard cold restart when
    /// `provider_store` is empty), reconcile any steer `promptId`s positively written to `taken/`
    /// or `continuation/` on disk before interrupted deliveries revert to `pending`.
    pub fn reconcile_taken_antigravity_steers_for_agent(&self, session_id: &str, agent_id: &str) {
        let dirs = self.antigravity_steer_hook_dirs_for_agent(session_id, agent_id);
        let mut taken = Vec::new();
        for dir in &dirs {
            let path = std::path::Path::new(dir);
            if !path.is_dir() {
                if self
                    .owned
                    .durable_state_store
                    .agent_steer_hook_dir(session_id, agent_id)
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some(dir.as_str())
                {
                    let _ = self
                        .owned
                        .durable_state_store
                        .clear_agent_steer_hook_dir(session_id, agent_id);
                }
                continue;
            }
            for prompt_id in crate::provider::read_taken_steer_prompt_ids(path) {
                if !taken.contains(&prompt_id) {
                    taken.push(prompt_id);
                }
            }
        }
        if !taken.is_empty() {
            self.mark_claimed_steer_prompt_ids_shown(session_id, agent_id, &taken);
        }
    }

    /// A message from the parent to its sub-agent, alone in its wake, as the
    /// prompt text: the sub-agent starts on its task without reading its inbox.
    pub fn parent_brief(
        &self,
        agent: &str,
        event: &ledger::InboxEvent,
        batch: &[ledger::InboxEvent],
    ) -> Option<String> {
        if event.kind != "message" || event.reply_requested || !batch.is_empty() {
            return None;
        }
        let message = event.payload["message"].as_str()?;
        let target = self.owned.agent_store.get_agent(agent).ok()?;
        let parent = self
            .owned
            .agent_store
            .get_agent(
                target
                    .parent_agent_id()
                    .filter(|id| *id == event.source_id)?,
            )
            .ok()?;
        let name = parent.alias().unwrap_or(parent.agent_ref());
        Some(super::agent_inbox_wake_text::brief_text(
            name,
            event.sequence,
            message,
        ))
    }

    pub async fn deliver_agent_inbox(&self, room: &str, agent: &str) -> Result<(), DaemonError> {
        self.deliver_agent_inbox_with_outcome(room, agent)
            .await
            .map(|_| ())
    }

    pub async fn deliver_agent_inbox_with_outcome(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<InboxDeliveryOutcome, DaemonError> {
        self.deliver_agent_inbox_with_retry_limit(room, agent, MAX_INLINE_STEER_RETRIES)
            .await
    }

    pub async fn deliver_agent_inbox_with_retry_limit(
        &self,
        room: &str,
        agent: &str,
        max_inline_steer_retries: usize,
    ) -> Result<InboxDeliveryOutcome, DaemonError> {
        for inline_attempt in 0..=max_inline_steer_retries {
            if self.is_shutting_down() {
                return Ok(InboxDeliveryOutcome::Settled);
            }
            let target = self.owned.agent_store.get_agent(agent)?;
            if target.archived() {
                return Ok(InboxDeliveryOutcome::Settled);
            }
            let leased = target.remote_execution().is_some();
            // Row 554: a queued message waits for a next turn that nothing will start for an idle agent
            // with nothing armed, so it starts that turn.
            if self.owned.release_queued_for_stranded(room, agent)? {
                // Released messages left the queue, whatever this delivery does next.
                self.publish_messages_read(room, agent);
            }
            let tasks = self
                .owned
                .durable_state_store
                .agent_tasks(Some(room), Some(agent))?;
            let session = self.owned.session_store.get_session(room)?;
            let active = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent);
            if active.is_none()
                && self
                    .owned
                    .prompt_state_owner
                    .peek_next_queued_prompt(&session, agent)
                    .is_some()
            {
                return Ok(InboxDeliveryOutcome::Settled);
            }
            // Checks use a separate tool-free conversation. Keep ordinary work in
            // the inbox until its agent can handle it in a work turn.
            if active.as_ref().is_some_and(|prompt| {
                prompt.prompt_origin() == crate::session::PromptOrigin::CompletionCheck
            }) {
                return Ok(InboxDeliveryOutcome::Settled);
            }
            // A04 causal fence: during sudo-bound work only that task's correlated
            // wakes are delivered (never by steering); other events stay pending
            // visibly and run as regular turns once the window ends.
            let work = self.owned.sudo_work_task(room, agent);
            if let Some(work) = work.as_deref() {
                if active.is_some() {
                    return Ok(InboxDeliveryOutcome::Settled);
                }
                self.defer_unrelated_sudo_event(room, agent, work)?;
            }
            // Row 2987 (second half), Antigravity ONLY: if the active turn already committed
            // `chariox.events.yield` and Antigravity's Stop hook positively signalled it is idle
            // with zero tools/background tasks/model-in-flight, settle it cleanly to Waiting so
            // the agent's own wake or an urgent message starts its next turn.
            if let Some(active_prompt) = active.as_ref().filter(|_| !leased && work.is_none()) {
                let active_yielded = tasks.iter().any(|task| {
                    task.state == ExecutionState::Working
                        && task.prompt_id == active_prompt.id()
                        && task.wait.is_some()
                });
                if active_yielded && self.agent_has_deliverable_inbox_work(room, agent, &tasks)? {
                    match self.settle_open_yielded_turn_if_ready(room, agent).await? {
                        YieldedTurnSettle::Settled => continue,
                        YieldedTurnSettle::Deferred => {
                            return Ok(InboxDeliveryOutcome::HandedOff);
                        }
                        YieldedTurnSettle::NotYielded => {}
                    }
                }
            }
            let event = loop {
                let front = if active.is_some() {
                    self.owned
                        .durable_state_store
                        .agent_urgent_delivery_front(room, agent)?
                } else {
                    self.owned.durable_state_store.agent_work_delivery_front(
                        room,
                        agent,
                        work.as_deref(),
                    )?
                };
                let Some(event) = front else {
                    return Ok(InboxDeliveryOutcome::Settled);
                };
                if self
                    .reconcile_or_expire_inbox_candidate(
                        room,
                        agent,
                        &event,
                        &tasks,
                        active.is_none(),
                        leased,
                        &work,
                    )
                    .await?
                {
                    continue;
                }
                if active.is_none() && event.state == "blocked" {
                    match self
                        .urgent_past_held_front(
                            room,
                            agent,
                            &event,
                            &tasks,
                            &session,
                            leased,
                            work.as_deref(),
                            "blocked_delivery",
                        )
                        .await?
                    {
                        Some(urgent) => break urgent,
                        None => return Ok(InboxDeliveryOutcome::Settled),
                    }
                }
                if event.state == "pending" && event.kind != "message" {
                    match wake_disposition(&event, &tasks) {
                        WakeDisposition::Retire => {
                            self.owned
                                .durable_state_store
                                .agent_lifecycle(Operation::Expire {
                                    room: room.into(),
                                    agent: agent.into(),
                                    sequence: event.sequence,
                                })?;
                            continue;
                        }
                        WakeDisposition::Hold => match self
                            .urgent_past_held_front(
                                room,
                                agent,
                                &event,
                                &tasks,
                                &session,
                                leased,
                                work.as_deref(),
                                "held_wake",
                            )
                            .await?
                        {
                            Some(urgent) => break urgent,
                            None => return Ok(InboxDeliveryOutcome::Settled),
                        },
                        WakeDisposition::Deliver => {}
                    }
                }
                if active.is_none() && event.state == "pending" {
                    // A start that failed is tried again at the time its failure named, not at every
                    // sweep; a fresh urgent message behind it still gets a try.
                    if self
                        .owned
                        .durable_state_store
                        .agent_start_failure(event.sequence)?
                        .is_some_and(|failure| {
                            failure.retry_at_ms > crate::session::unix_epoch_ms()
                        })
                    {
                        match self
                            .urgent_past_held_front(
                                room,
                                agent,
                                &event,
                                &tasks,
                                &session,
                                leased,
                                work.as_deref(),
                                "start_failure_backoff",
                            )
                            .await?
                        {
                            Some(urgent) => break urgent,
                            None => return Ok(InboxDeliveryOutcome::Settled),
                        }
                    }
                    if task_has_active_continuation(&event, &tasks, &session, agent) {
                        match self
                            .urgent_past_held_front(
                                room,
                                agent,
                                &event,
                                &tasks,
                                &session,
                                leased,
                                work.as_deref(),
                                "continuing_task",
                            )
                            .await?
                        {
                            Some(urgent) => break urgent,
                            None => return Ok(InboxDeliveryOutcome::Settled),
                        }
                    }
                    if let child_finish_window::Window::Open { left, first } =
                        self.sibling_window(room, agent, &event)
                    {
                        if first {
                            self.deliver_when_window_ends(room, agent, left);
                        }
                        match self
                            .urgent_past_held_front(
                                room,
                                agent,
                                &event,
                                &tasks,
                                &session,
                                leased,
                                work.as_deref(),
                                "sibling_window",
                            )
                            .await?
                        {
                            Some(urgent) => break urgent,
                            None => return Ok(InboxDeliveryOutcome::Settled),
                        }
                    }
                }
                break event;
            };
            if event.state == "submitting" {
                let outcome = self
                    .finish_contended_delivery(event.sequence, &event.state)
                    .await?;
                if outcome == InboxDeliveryOutcome::Settled
                    && inline_attempt < max_inline_steer_retries
                {
                    continue;
                }
                return Ok(outcome);
            }
            if event.state != "pending" {
                return Ok(InboxDeliveryOutcome::Settled);
            }
            // Usage recovery owns the next turn. Preserve notes until it claims the stop or an
            // accepted prompt clears it, rather than trying the exhausted account for every note.
            if active.is_none() && event.kind == "message" && target.usage_limit_wait().is_some() {
                // With usage back an urgent message does not wait for that turn: it starts it.
                if inline_attempt < max_inline_steer_retries
                    && self.urgent_message_starts(&target)?
                    && self.resume_for_urgent_message(&target).await?
                {
                    continue;
                }
                return Ok(InboxDeliveryOutcome::Settled);
            }
            // An explicitly stopped agent stays stopped: messages, urgent ones too,
            // stay pending and visible until the owner prompts it again or gives it a new parent.
            if active.is_none()
                && event.kind == "message"
                && tasks.last().is_some_and(|t| t.stopped_by_owner())
            {
                self.hold_message_for_stopped_agent(room, agent, &event)?;
                return Ok(InboxDeliveryOutcome::Settled);
            }
            if active.is_some() && (!event.urgent || event.attempted_at_ms.is_some()) {
                return Ok(InboxDeliveryOutcome::Settled);
            }
            // Take the provider lane before choosing the batch. Other arrivals while
            // the turn holds the lane remain pending until the same delivery opportunity.
            let steer_lane = if let Some(active) = active.as_ref().filter(|_| !leased) {
                let Some(run) = self.owned.provider_store.get_run_for_agent(room, agent) else {
                    self.defer_inbox_steer(room, agent, event.sequence)?;
                    return Ok(InboxDeliveryOutcome::Settled);
                };
                let Ok(lane) = tokio::time::timeout(
                    STEER_LANE_WAIT,
                    self.provider_runtime_lanes.acquire(run.id()),
                )
                .await
                else {
                    self.schedule_agent_lifecycle_sweep();
                    return Ok(InboxDeliveryOutcome::HandedOff);
                };
                let session = self.owned.session_store.get_session(room)?;
                let same_turn = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent)
                    .is_some_and(|current| current.id() == active.id());
                let still_first = self
                    .owned
                    .durable_state_store
                    .agent_urgent_delivery_front(room, agent)?
                    .is_some_and(|front| {
                        front.sequence == event.sequence && front.state == "pending"
                    });
                if !same_turn || !still_first {
                    drop(lane);
                    if inline_attempt < max_inline_steer_retries {
                        continue;
                    }
                    self.schedule_agent_lifecycle_sweep();
                    return Ok(InboxDeliveryOutcome::HandedOff);
                }
                // A settings change may have landed while we waited for the lane.
                // Keep the words in the inbox instead of steering a retiring process.
                if self
                    .owned
                    .provider_store
                    .get_run(run.id())?
                    .settings_stale()
                {
                    self.defer_inbox_steer(room, agent, event.sequence)?;
                    return Ok(InboxDeliveryOutcome::Settled);
                }
                Some((run.id().to_owned(), lane))
            } else {
                None
            };
            let mut batch = self.delivery_batch(
                room,
                agent,
                &event,
                &tasks,
                &session,
                active.is_some(),
                work.as_deref(),
            )?;
            let prompt_id = event.transport_prompt_id(leased);
            if !self.bind_phone_inbox(
                &event,
                &mut batch,
                work.as_deref(),
                active.as_ref().map(|p| p.id()),
                &prompt_id,
            )? {
                self.defer_inbox_steer(room, agent, event.sequence)?;
                return Ok(InboxDeliveryOutcome::Settled);
            }
            let through = batch.last().map_or(event.sequence, |last| last.sequence);
            let attachment = self.ensure_agent_message_attachment(room, &target)?;
            let WakeBatch {
                mut text,
                shown,
                workflow,
                for_a_guest,
            } = self.wake_batch(room, agent, &event, &batch, work.as_deref(), &tasks, None)?;
            let workflow_attachment = workflow.as_ref().map(|(run, _)| {
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(run)
            });
            let spoken = self.owned.device.spoken_turns();
            if work.as_deref().is_some_and(|work| spoken.has(work))
                || std::iter::once(&event)
                    .chain(&batch)
                    .any(|row| spoken.sent(&row.payload))
            {
                spoken.add(&prompt_id);
                if let Some(active) = active.as_ref() {
                    // It is told in the middle of its running turn.
                    spoken.add(active.id());
                }
            }
            let attachments = std::iter::once(&event)
                .chain(&batch)
                .map(|row| {
                    row.payload
                        .get("attachments")
                        .cloned()
                        .map(serde_json::from_value::<Vec<_>>)
                        .transpose()
                        .map_err(|_| ledger::error("corrupt message attachments"))
                })
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten()
                .flatten()
                .collect::<Vec<_>>();
            let (attachments, unreadable_attachment_notes) =
                crate::runtime::agent_actor::prompt_attachment_materialization::materialize_inline_prompt_attachments_lossy(
                    room,
                    agent,
                    attachments,
                )?;
            if !unreadable_attachment_notes.is_empty() {
                let notes = unreadable_attachment_notes.join("\n");
                if text.trim().is_empty() {
                    text = notes;
                } else {
                    text.push_str("\n\n");
                    text.push_str(&notes);
                }
            }
            let prompt = crate::session::PromptQueueItem::new(
                &prompt_id,
                workflow_attachment.as_deref().unwrap_or(&attachment),
                agent,
                text,
                crate::session::PromptStatus::Queued,
            )
            .with_durable_operation(&prompt_id, format!("event:{}", event.sequence))
            .with_attachments(attachments);
            let mut prompt = match workflow {
                Some((run, node)) => prompt.with_workflow_context(run, node),
                None => prompt,
            };
            let from_a_guests_agent = std::iter::once(&event)
                .chain(&batch)
                .any(|row| self.is_from_a_guests_agent(row));
            // A running turn is not the guest's because work for a guest wakes in it.
            if from_a_guests_agent || (for_a_guest && active.is_none()) {
                prompt.mark_written_by(PromptWriter::Guest, crate::session::unix_epoch_ms());
            }
            if let Some(active) = active.as_ref().filter(|_| leased) {
                match self
                    .steer_leased_inbox_event(
                        room,
                        agent,
                        event.sequence,
                        through,
                        active,
                        prompt,
                        work,
                        &shown,
                    )
                    .await?
                {
                    super::agent_inbox_leased_steer::LeasedSteerOutcome::Finished(outcome) => {
                        if outcome == InboxDeliveryOutcome::Settled {
                            self.publish_messages_read(room, agent);
                        }
                        return Ok(outcome);
                    }
                    super::agent_inbox_leased_steer::LeasedSteerOutcome::RetryFront => {
                        if inline_attempt < max_inline_steer_retries {
                            continue;
                        }
                        return Ok(InboxDeliveryOutcome::HandedOff);
                    }
                }
            }
            let steer = if let Some((run, _lane)) = &steer_lane {
                match self.prepare_local_active_prompt_steer_dispatch(room, &prompt) {
                    Ok(Some(dispatch)) if &dispatch.provider_run_id == run => Some(dispatch),
                    _ => {
                        self.defer_inbox_steer(room, agent, event.sequence)?;
                        return Ok(InboxDeliveryOutcome::Settled);
                    }
                }
            } else {
                None
            };
            let run = steer.as_ref().map(|d| d.provider_run_id.clone());
            let target_prompt = steer
                .as_ref()
                .and_then(|d| d.target_active_prompt_id.clone());
            let waiting = self.owned.waiting_tasks(room, agent);
            #[cfg(any(test, feature = "test-support"))]
            self.in_flight_inbox_deliveries
                .pause_before_attempt(event.sequence)
                .await;
            let flight = self
                .inbox_delivery_flights
                .enter(std::iter::once(event.sequence).chain(batch.iter().map(|row| row.sequence)));
            let attempted = self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::TryAttempt {
                    room: room.into(),
                    agent: agent.into(),
                    sequence: event.sequence,
                    prompt: prompt_id.clone(),
                    target: target_prompt.clone(),
                    run,
                    now: crate::session::unix_epoch_ms(),
                    work,
                    through,
                });
            let attempted = match attempted {
                Ok(outcome) => outcome,
                Err(error) => {
                    drop(flight);
                    // A message queued before the limit ended is refused here, before any start.
                    if crate::error::is_agent_deadline_refusal(&error) {
                        self.tell_parent_limit_ended(room, agent).await;
                        self.show_deadline_status(room, agent).await;
                    }
                    return Err(error);
                }
            };
            let Outcome::Attempt(attempt_outcome) = attempted else {
                unreachable!()
            };
            let attempt = match attempt_outcome {
                AttemptOutcome::Admitted(attempt) => attempt,
                AttemptOutcome::AlreadyAdmitted(current) => {
                    drop(flight);
                    drop(steer_lane);
                    let was_submitting = current.state == "submitting";
                    let outcome = self
                        .finish_contended_delivery(current.sequence, &current.state)
                        .await?;
                    if was_submitting
                        && outcome == InboxDeliveryOutcome::Settled
                        && inline_attempt < max_inline_steer_retries
                    {
                        continue;
                    }
                    return Ok(outcome);
                }
                AttemptOutcome::EarlierMustSettle { in_flight: true } => {
                    drop(flight);
                    drop(steer_lane);
                    self.schedule_agent_lifecycle_sweep();
                    return Ok(InboxDeliveryOutcome::HandedOff);
                }
                AttemptOutcome::EarlierMustSettle { in_flight: false } => {
                    drop(flight);
                    drop(steer_lane);
                    if inline_attempt < max_inline_steer_retries {
                        continue;
                    }
                    return Ok(InboxDeliveryOutcome::HandedOff);
                }
                AttemptOutcome::ContinuationPending => {
                    drop(flight);
                    drop(steer_lane);
                    return Ok(InboxDeliveryOutcome::Settled);
                }
            };
            self.owned.record_woken_waits(&waiting, &attempt);
            // Row 3369: Antigravity stages mid-turn steers as hook files in `pending/` until
            // PreInvocation/PostInvocation/Stop (or continuation) claims them; defer MarkShown
            // until the hook actually claims the file so the sender is never told "arrived" early.
            let antigravity_steer_dir = steer.as_ref().and_then(|dispatch| {
                self.owned
                    .provider_store
                    .get_run(&dispatch.provider_run_id)
                    .ok()
                    .filter(|run| {
                        crate::provider::canonical_provider_family(run.provider())
                            == Some("antigravity")
                    })
                    .map(|run| {
                        run.process_environment()
                            .get(crate::provider::ANTIGRAVITY_STEER_HOOK_DIR_ENV)
                            .cloned()
                    })
            });
            let defer_shown_until_hook_claim = antigravity_steer_dir.is_some();
            if let Some(Some(dir)) = antigravity_steer_dir {
                let _ = self
                    .owned
                    .durable_state_store
                    .set_agent_steer_hook_dir(room, agent, &dir);
            }
            if !defer_shown_until_hook_claim {
                self.mark_prompt_events_shown(room, agent, &shown)?;
            }
            let payment_binding = self.bind_outlived_payment_approvals_for_delivery(
                room,
                agent,
                &event,
                &batch,
                target_prompt.as_deref(),
                &prompt_id,
            )?;
            if let Some(dispatch) = steer {
                if !self
                    .owned
                    .prompt_dispatch_matches_active_prompt(&dispatch)
                    .unwrap_or(false)
                {
                    if self.is_shutting_down() {
                        return Ok(InboxDeliveryOutcome::Settled);
                    }
                    self.record_agent_delivery_receipt(room, agent, event.sequence, "rejected")?;
                    if let Some(pending) =
                        self.first_pending_in_batch(room, agent, &event, &batch)?
                    {
                        if inline_attempt < max_inline_steer_retries {
                            self.log_skipped_steer_retry(room, agent, pending, &dispatch, None);
                            drop(steer_lane);
                            continue;
                        }
                        self.deliver_skipped_steer_again(room, agent, pending, &dispatch, None);
                        return Ok(InboxDeliveryOutcome::HandedOff);
                    }
                    return Ok(InboxDeliveryOutcome::Settled);
                }

                // The provider reads the wake as a user message of its running
                // turn. Recorded before the write, the way a queued steer is, the
                // transcript observer knows the message as kernel-owned instead of
                // importing it, and the answer after it, as an external turn.
                if let Some(active_prompt_id) = dispatch.target_active_prompt_id.as_deref() {
                    let sequence = self.owned.append_steering_prompt_history(
                        &dispatch.session_id,
                        &dispatch.provider_run_id,
                        active_prompt_id,
                        &dispatch.source_attachment_id,
                        &dispatch.agent_id,
                        &dispatch.prompt_id,
                        &dispatch.prompt,
                        &dispatch.attachments,
                        dispatch.prompt_origin,
                    )?;
                    self.owned.echo_steering_prompt_to_other_attachments(
                        &dispatch.session_id,
                        &dispatch.provider_run_id,
                        &dispatch.agent_id,
                        &dispatch.prompt_id,
                        &dispatch.source_attachment_id,
                        &dispatch.source_attachment_id,
                        &dispatch.prompt,
                        &dispatch.attachments,
                        dispatch.prompt_origin,
                        Some(sequence),
                    );
                }
                // Before the delivery, as for a message of the person or a guest.
                let wrote = from_a_guests_agent
                    .then(|| {
                        let turn = dispatch.target_active_prompt_id.as_deref();
                        self.note_someone_writes(room, agent, Ok((PromptWriter::Guest, turn)))
                    })
                    .flatten();
                let result = self
                    .enqueue_prompt_dispatch_with_acceptance(&dispatch)
                    .await;
                if matches!(
                    result,
                    Ok(false) | Err(DaemonError::ProviderPromptSteerRejected { .. })
                ) {
                    self.note_it_did_not_arrive(room, agent, wrote);
                }
                if self.is_shutting_down() && !matches!(result, Ok(true)) {
                    return Ok(InboxDeliveryOutcome::Settled);
                }
                self.record_agent_event_dispatch_result(&dispatch, &result)?;
                // The shared dispatch checks the target turn again at the native write: a turn that
                // ended in between took nothing, and the row is pending again. If the same turn is
                // still active and explicitly refused steering (e.g. Antigravity paused on a
                // background continuation or settling after Stop), defer the row for idle delivery
                // instead of spinning on immediate steer retries.
                if let Some(pending) = self.first_pending_in_batch(room, agent, &event, &batch)? {
                    if matches!(result, Err(DaemonError::ProviderPromptSteerRejected { .. }))
                        && self
                            .owned
                            .prompt_dispatch_matches_active_prompt(&dispatch)
                            .unwrap_or(false)
                    {
                        self.defer_inbox_steer(room, agent, pending)?;
                        return Ok(InboxDeliveryOutcome::Settled);
                    }
                    let error = result.err().map(|error| error.to_string());
                    if inline_attempt < max_inline_steer_retries {
                        self.log_skipped_steer_retry(
                            room,
                            agent,
                            pending,
                            &dispatch,
                            error.as_deref(),
                        );
                        drop(steer_lane);
                        continue;
                    }
                    self.deliver_skipped_steer_again(
                        room,
                        agent,
                        pending,
                        &dispatch,
                        error.as_deref(),
                    );
                    return Ok(InboxDeliveryOutcome::HandedOff);
                }
                result?;
                payment_binding.commit();
                // A turn that was started publishes its snapshot; a steered one does not.
                self.publish_messages_read(room, agent);
            } else {
                let result = Box::pin(self.submit_prepared_prompt_with_queue_policy(
                    crate::app::KernelPreparedPromptSubmission {
                        session_id: room.into(),
                        prompt,
                        force_queue: false,
                        refresh_projection: true,
                    },
                    false,
                ))
                .await;
                match result {
                    Ok(mut submission) => {
                        payment_binding.commit();
                        // A10: home ordering is already committed; the worker's exact
                        // receipt settles this attempt through the leased dispatch.
                        if let Some(dispatch) = submission.remote_dispatch.take() {
                            self.spawn_remote_prompt_dispatch(dispatch);
                        }
                        if let Some(dispatch) = submission.dispatch.take() {
                            // The caller can hold another run's lane (a child's settling turn wakes
                            // its parent), and a holder of the recipient's lane can wait for that
                            // one: a held recipient lane is waited for outside the caller.
                            match self
                                .provider_runtime_lanes
                                .try_acquire(&dispatch.provider_run_id)
                            {
                                Some(_permit) => self.dispatch_agent_event_prompt(dispatch).await?,
                                None => self.spawn_agent_event_dispatch(dispatch),
                            }
                        }
                    }
                    // The agent took a turn between the check and the start: the event stays pending
                    // and goes into its next turn (or steers immediately if urgent).
                    Err(DaemonError::LocalTransport { message, .. })
                        if message == crate::runtime::prompt_state::TARGET_BUSY_MESSAGE =>
                    {
                        self.record_agent_delivery_receipt(
                            room,
                            agent,
                            event.sequence,
                            "rejected",
                        )?;
                        if event.urgent {
                            if inline_attempt < max_inline_steer_retries {
                                continue;
                            }
                            self.schedule_agent_lifecycle_sweep();
                            return Ok(InboxDeliveryOutcome::HandedOff);
                        }
                    }
                    Err(e) => {
                        self.record_refused_inbox_start(room, agent, event.sequence, &e)?;
                        // The parent is told once that the ended limit refused this work, with the way to
                        // extend it; the refused delivery itself stays retired.
                        if crate::error::is_agent_deadline_refusal(&e) {
                            self.tell_parent_limit_ended(room, agent).await;
                            self.show_deadline_status(room, agent).await;
                        }
                        self.publish_task_change(room);
                        return Err(e);
                    }
                }
            }
            drop(flight);
            return Ok(InboxDeliveryOutcome::Settled);
        }
        Ok(InboxDeliveryOutcome::Settled)
    }

    pub(super) async fn finish_contended_delivery(
        &self,
        sequence: u64,
        state: &str,
    ) -> Result<InboxDeliveryOutcome, DaemonError> {
        if state == "submitting" {
            self.inbox_delivery_flights
                .wait_for(sequence, IN_FLIGHT_DELIVERY_JOIN_WAIT)
                .await;
            let current = self
                .owned
                .durable_state_store
                .agent_inbox_event(sequence)?
                .map(|(event, _)| event);
            return Ok(match current.as_ref().map(|event| event.state.as_str()) {
                Some("submitting" | "uncertain") => InboxDeliveryOutcome::HandedOff,
                _ => InboxDeliveryOutcome::Settled,
            });
        }
        Ok(match state {
            "uncertain" => InboxDeliveryOutcome::HandedOff,
            _ => InboxDeliveryOutcome::Settled,
        })
    }
    fn bind_outlived_payment_approvals_for_delivery(
        &self,
        room: &str,
        agent: &str,
        lead: &ledger::InboxEvent,
        batch: &[ledger::InboxEvent],
        target_prompt: Option<&str>,
        prompt_id: &str,
    ) -> Result<super::vault_use::VaultPaymentDeliveryBinding, DaemonError> {
        let approval_ids: Vec<String> = std::iter::once(lead)
            .chain(batch)
            .filter(|row| {
                row.payload["after_turn"] == true
                    && super::vault_use::is_vault_payment_decision(&row.source_id)
            })
            .map(|row| row.source_id.clone())
            .collect();
        let target_task = if approval_ids.is_empty() {
            None
        } else {
            self.owned
                .resolved_delivery_task_id(room, agent, target_prompt, prompt_id)?
        };
        let Some(target_task) = target_task else {
            return Ok(self
                .owned
                .bind_vault_payment_grants_for_delivery(agent, &[], ""));
        };
        Ok(self
            .owned
            .bind_vault_payment_grants_for_delivery(agent, &approval_ids, &target_task))
    }

    fn first_pending_in_batch(
        &self,
        room: &str,
        agent: &str,
        lead: &ledger::InboxEvent,
        batch: &[ledger::InboxEvent],
    ) -> Result<Option<u64>, DaemonError> {
        for row in std::iter::once(lead).chain(batch) {
            if self.inbox_row_is_pending(room, agent, row.sequence)? {
                return Ok(Some(row.sequence));
            }
        }
        Ok(None)
    }

    /// Every open row sharing `sequence`'s admitted prompt before a receipt clears `prompt_id`.
    fn admitted_batch(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
    ) -> Result<Vec<ledger::InboxEvent>, DaemonError> {
        let Some((lead, _)) = self.owned.durable_state_store.agent_inbox_event(sequence)? else {
            return Ok(Vec::new());
        };
        let Some(prompt_id) = lead.prompt_id.as_deref() else {
            return Ok(vec![lead]);
        };
        let batch: Vec<_> = self
            .owned
            .durable_state_store
            .agent_events_for_prompt(room, agent, prompt_id)?
            .into_iter()
            .filter(|row| {
                row.sequence == sequence
                    || matches!(row.state.as_str(), "submitting" | "uncertain" | "blocked")
            })
            .collect();
        Ok(if batch.is_empty() { vec![lead] } else { batch })
    }

    fn inbox_row_is_pending(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
    ) -> Result<bool, DaemonError> {
        Ok(self
            .owned
            .durable_state_store
            .agent_work_inbox(room, agent, sequence.saturating_sub(1), None)?
            .into_iter()
            .find(|row| row.sequence == sequence)
            .is_some_and(|row| row.state == "pending"))
    }

    fn log_skipped_steer_retry(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        dispatch: &crate::app::KernelPromptDispatch,
        error: Option<&str>,
    ) {
        crate::logging::warn_with_fields(
            "runtime.agent_inbox",
            "inbox steer skipped before native write; event is pending and delivered again",
            serde_json::json!({
                "session_id": room,
                "agent_id": agent,
                "sequence": sequence,
                "dispatch_prompt_id": dispatch.prompt_id,
                "target_active_prompt_id": dispatch.target_active_prompt_id,
                "provider_run_id": dispatch.provider_run_id,
                "error": error.map(crate::secret_redaction::redact_secrets),
            }),
        );
    }

    /// A steer whose target turn ended before the native write took nothing: its row is
    /// pending again and goes to the agent's next turn, started now if the agent is idle.
    fn deliver_skipped_steer_again(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        dispatch: &crate::app::KernelPromptDispatch,
        error: Option<&str>,
    ) {
        self.log_skipped_steer_retry(room, agent, sequence, dispatch, error);
        drop(self.spawn_agent_inbox_delivery(room.to_owned(), agent.to_owned(), sequence));
    }

    fn defer_inbox_steer(&self, room: &str, agent: &str, sequence: u64) -> Result<(), DaemonError> {
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::Defer {
                room: room.into(),
                agent: agent.into(),
                sequence,
                now: crate::session::unix_epoch_ms(),
            })?;
        Ok(())
    }

    /// The caller holds the dispatch's run lane.
    pub async fn dispatch_agent_event_prompt(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
    ) -> Result<(), DaemonError> {
        let result = self
            .enqueue_prompt_dispatch_with_acceptance(&dispatch)
            .await;
        // During kernel shutdown, leave unsettled deliveries in `submitting` with their
        // `prompt_id` intact so restart recovery settles them accurately on the next boot.
        if self.is_shutting_down() && !matches!(result, Ok(true)) {
            return Ok(());
        }
        self.record_agent_event_dispatch_result(&dispatch, &result)?;
        // The receipt above is exact; the shared failure path then
        // frees the active prompt the way a spawned dispatch does.
        if let Err(error) = result {
            self.fail_prompt_dispatch(dispatch, error).await?;
        }
        Ok(())
    }

    async fn reconcile_settled_inbox_event(
        &self,
        room: &str,
        agent: &str,
        event: &ledger::InboxEvent,
        prompt_id: &str,
        receipt: &str,
        work: Option<String>,
    ) -> Result<bool, DaemonError> {
        let now = crate::session::unix_epoch_ms();
        let attempted = self
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::TryAttempt {
                room: room.into(),
                agent: agent.into(),
                sequence: event.sequence,
                prompt: prompt_id.into(),
                target: None,
                run: None,
                now,
                work,
                through: event.sequence,
            });
        let Outcome::Attempt(attempt_outcome) = (match attempted {
            Ok(outcome) => outcome,
            Err(error) => {
                if crate::error::is_agent_deadline_refusal(&error) {
                    self.tell_parent_limit_ended(room, agent).await;
                    self.show_deadline_status(room, agent).await;
                }
                return Err(error);
            }
        }) else {
            unreachable!()
        };
        match attempt_outcome {
            AttemptOutcome::Admitted(_) => {}
            AttemptOutcome::AlreadyAdmitted(_) => return Ok(true),
            AttemptOutcome::EarlierMustSettle { .. } | AttemptOutcome::ContinuationPending => {
                return Ok(false);
            }
        }
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::Receipt {
                room: room.into(),
                agent: agent.into(),
                sequence: event.sequence,
                state: receipt.into(),
                now,
            })?;
        if receipt == "failed" && event.kind == "message" {
            let sender_room = event.payload["sender_room_id"].as_str().unwrap_or(room);
            let local_sender = self
                .owned
                .agent_store
                .get_agent(&event.source_id)
                .is_ok_and(|sender| sender.session_id() == sender_room);
            if local_sender {
                if let Err(error) =
                    Box::pin(self.deliver_agent_inbox(sender_room, &event.source_id)).await
                {
                    tracing::warn!(
                        %error,
                        sender_room,
                        sender_agent = %event.source_id,
                        sequence = event.sequence,
                        "sender wake after settled-prompt inbox reconciliation retained for sweep"
                    );
                }
            }
        }
        self.schedule_agent_lifecycle_sweep();
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn wait_for_inbox_deliveries_for_tests(&self) {
        self.in_flight_inbox_deliveries.wait_until_idle().await;
    }

    fn spawn_agent_event_dispatch(&self, dispatch: crate::app::KernelPromptDispatch) {
        let state = self.clone();
        #[cfg(any(test, feature = "test-support"))]
        let delivery_guard = self.in_flight_inbox_deliveries.track();
        tokio::spawn(async move {
            #[cfg(any(test, feature = "test-support"))]
            let _delivery_guard = delivery_guard;
            let _permit = state
                .provider_runtime_lanes
                .acquire(&dispatch.provider_run_id)
                .await;
            let prompt_id = dispatch.prompt_id.clone();
            if let Err(error) = state.dispatch_agent_event_prompt(dispatch).await {
                tracing::warn!(%error, %prompt_id,
                    "inbox dispatch result retained for the inbox sweep");
            }
        });
    }

    /// The rows one wake carries with its lead row, nothing waiting for more:
    /// a steer wake every pending urgent row, an idle or queued wake every
    /// pending row. Rows whose task finished are retired on the way, and the
    /// batch ends where the lead's own rules would hold a row back.
    #[allow(clippy::too_many_arguments)]
    fn delivery_batch(
        &self,
        room: &str,
        agent: &str,
        lead: &ledger::InboxEvent,
        tasks: &[ledger::AgentTaskExecution],
        session: &crate::session::RuntimeSession,
        steer: bool,
        work: Option<&str>,
    ) -> Result<Vec<ledger::InboxEvent>, DaemonError> {
        let stopped = tasks.last().is_some_and(|t| t.stopped_by_owner());
        // Words of a guest or outside agent never travel in one turn with the owner's.
        let lead_for_a_guest = self.is_from_a_guests_agent(lead)
            || ledger::woken_task(tasks, lead).is_some_and(|task| task.for_a_guest);
        let mut batch = Vec::new();
        for next in self
            .owned
            .durable_state_store
            .agent_delivery_batch(lead, steer, work)?
        {
            if batch.len() >= MAX_WAKE_BATCH {
                break;
            }
            let next_for_a_guest = self.is_from_a_guests_agent(&next)
                || ledger::woken_task(tasks, &next).is_some_and(|task| task.for_a_guest);
            if next_for_a_guest != lead_for_a_guest
                || !self.owned.decision_can_join_batch(room, &next)
            {
                break;
            }
            if next.kind == "message" {
                if stopped && !steer {
                    break;
                }
            } else {
                match wake_disposition(&next, tasks) {
                    WakeDisposition::Retire => {
                        self.owned
                            .durable_state_store
                            .agent_lifecycle(Operation::Expire {
                                room: room.into(),
                                agent: agent.into(),
                                sequence: next.sequence,
                            })?;
                        continue;
                    }
                    WakeDisposition::Hold => break,
                    WakeDisposition::Deliver => {}
                }
                if !steer && task_has_active_continuation(&next, tasks, session, agent) {
                    break;
                }
            }
            batch.push(next);
        }
        Ok(batch)
    }
    /// What the sender is told when message `sequence` waits for the owner's next prompt to
    /// `agent`, which the owner stopped: no turn is coming, so it must not wait for an answer.
    pub fn held_for_stopped_agent_note(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
    ) -> Result<Option<String>, DaemonError> {
        let session = self.owned.session_store.get_session(room)?;
        let store = &self.owned.durable_state_store;
        let waits = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .is_none()
            && store
                .agent_tasks(Some(room), Some(agent))?
                .last()
                .is_some_and(|task| task.stopped_by_owner())
            && store
                .agent_work_inbox(room, agent, 0, None)?
                .iter()
                .any(|event| event.sequence == sequence && event.state == "pending");
        Ok(waits.then(|| {
            let name = self.agent_notice_name(agent);
            format!(
                "{name} was stopped by its owner and runs nothing until the owner's next prompt to it or until it gets a new parent; this message is held until then. Do not wait for an answer."
            )
        }))
    }
    /// Expires a closed child-decision wake or reconciles an already-settled idle transport
    /// prompt. Returns `Ok(true)` when `event` was retired/reconciled and delivery should move on.
    #[allow(clippy::too_many_arguments)]
    async fn reconcile_or_expire_inbox_candidate(
        &self,
        room: &str,
        agent: &str,
        event: &ledger::InboxEvent,
        tasks: &[ledger::AgentTaskExecution],
        active_is_none: bool,
        leased: bool,
        work: &Option<String>,
    ) -> Result<bool, DaemonError> {
        if event.state == "pending" && event.kind == super::decision_holder::CHILD_DECISION_EVENT {
            match self.owned.decision_open_state(room, event) {
                super::tool_dispatch::agent_inbox_read::DecisionOpen::Closed => {
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Expire {
                            room: room.into(),
                            agent: agent.into(),
                            sequence: event.sequence,
                        })?;
                    return Ok(true);
                }
                super::tool_dispatch::agent_inbox_read::DecisionOpen::Unknown => {
                    return Err(DaemonError::LocalTransport {
                        operation: "agent.inbox.deliver",
                        message: "decision holder state is unreadable; delivery deferred".into(),
                    });
                }
                super::tool_dispatch::agent_inbox_read::DecisionOpen::Open => {}
            }
        }
        if event.state == "pending"
            && event.kind == super::failed_turn_told::MESSAGE_TURN_FAILED
            && event.payload["wait_alive"].as_bool() == Some(true)
            && self.stopped_reply_recipient_moved_on(event)
        {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::Expire {
                    room: room.into(),
                    agent: agent.into(),
                    sequence: event.sequence,
                })?;
            return Ok(true);
        }
        // If this inbox event's deterministic transport prompt already settled into a
        // non-working task (e.g. interrupted_by_restart -> Blocked, Cancelled, or Done),
        // reconcile it and continue so a later urgent message still wakes this idle agent.
        if active_is_none && !leased && event.state == "pending" {
            let prompt_id = event.transport_prompt_id(false);
            if let Some(settled) = tasks.iter().find(|task| {
                task.prompt_id == prompt_id
                    && matches!(
                        task.state,
                        ExecutionState::Done | ExecutionState::Blocked | ExecutionState::Cancelled
                    )
            }) {
                if settled.state == ExecutionState::Done {
                    return self
                        .reconcile_settled_inbox_event(
                            room,
                            agent,
                            event,
                            &prompt_id,
                            "accepted",
                            work.clone(),
                        )
                        .await;
                } else if event.kind == "message" {
                    return self
                        .reconcile_settled_inbox_event(
                            room,
                            agent,
                            event,
                            &prompt_id,
                            "failed",
                            work.clone(),
                        )
                        .await;
                } else if matches!(wake_disposition(event, tasks), WakeDisposition::Hold) {
                    // A wake held for its blocked task's Resume (for example after a declined
                    // Vault unlock) must stay pending so Resume retries its answer once.
                    return Ok(false);
                } else {
                    // Non-message wakes must not be marked `"failed"` when their prompt settled as
                    // Blocked/Cancelled: `"expired"` retires the automatic wake while preserving
                    // `task_settle_steps` and `Operation::Ack` obligation settlement on Resume.
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::Expire {
                            room: room.into(),
                            agent: agent.into(),
                            sequence: event.sequence,
                        })?;
                    self.schedule_agent_lifecycle_sweep();
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The urgent row that starts a turn while the front is held back (a quarantined `blocked`
    /// delivery, a wake held for a blocked task's Resume, a live continuation, start-failure
    /// backoff, or an open sibling window). A sudo-bound window keeps its fence.
    #[allow(clippy::too_many_arguments)]
    async fn urgent_past_held_front(
        &self,
        room: &str,
        agent: &str,
        held: &ledger::InboxEvent,
        tasks: &[ledger::AgentTaskExecution],
        session: &crate::session::RuntimeSession,
        leased: bool,
        work: Option<&str>,
        reason: &'static str,
    ) -> Result<Option<ledger::InboxEvent>, DaemonError> {
        if work.is_some() {
            return Ok(None);
        }
        // Never jump an urgent message past an in-flight (`submitting`) or unconfirmed
        // (`uncertain`) delivery, even if a quarantined `blocked` or held row sits ahead of it.
        if self
            .owned
            .durable_state_store
            .agent_work_inbox(room, agent, 0, None)?
            .iter()
            .any(|row| matches!(row.state.as_str(), "submitting" | "uncertain"))
        {
            return Ok(None);
        }
        let now = crate::session::unix_epoch_ms();
        let candidates = self
            .owned
            .durable_state_store
            .agent_idle_urgent_candidates(room, agent)?;
        let mut selected = None;
        for candidate in candidates {
            if candidate.sequence == held.sequence {
                continue;
            }
            if self
                .reconcile_or_expire_inbox_candidate(
                    room, agent, &candidate, tasks, true, leased, &None,
                )
                .await?
            {
                continue;
            }
            if candidate.kind != "message" {
                match wake_disposition(&candidate, tasks) {
                    WakeDisposition::Retire => {
                        self.owned
                            .durable_state_store
                            .agent_lifecycle(Operation::Expire {
                                room: room.into(),
                                agent: agent.into(),
                                sequence: candidate.sequence,
                            })?;
                        continue;
                    }
                    WakeDisposition::Hold => continue,
                    WakeDisposition::Deliver => {}
                }
            }
            if task_has_active_continuation(&candidate, tasks, session, agent) {
                continue;
            }
            if self
                .owned
                .durable_state_store
                .agent_start_failure(candidate.sequence)?
                .is_some_and(|failure| failure.retry_at_ms > now)
            {
                continue;
            }
            if candidate.kind == "child_finished" {
                if let child_finish_window::Window::Open { left, first } =
                    self.sibling_window(room, agent, &candidate)
                {
                    if first {
                        self.deliver_when_window_ends(room, agent, left);
                    }
                    continue;
                }
            }
            selected = Some(candidate);
            break;
        }
        let Some(urgent) = selected else {
            return Ok(None);
        };
        crate::logging::info_with_fields(
            "runtime.agent_inbox",
            "urgent inbox event passes a held or blocked front row",
            serde_json::json!({
                "session_id": room,
                "agent_id": agent,
                "reason": reason,
                "sequence": urgent.sequence,
                "held_sequence": held.sequence,
                "held_state": held.state,
                "held_task_ids": tasks
                    .iter()
                    .filter(|t| t.state == ExecutionState::Blocked && names_task(held, &t.task_id))
                    .map(|t| t.task_id.as_str())
                    .collect::<Vec<_>>(),
            }),
        );
        Ok(Some(urgent))
    }
    /// Marks the oldest unrelated pending event deferred once and says so.
    /// The owner sees once that a message waits for the agent they stopped.
    fn hold_message_for_stopped_agent(
        &self,
        room: &str,
        agent: &str,
        event: &ledger::InboxEvent,
    ) -> Result<(), DaemonError> {
        if event.attempted_at_ms.is_some() {
            return Ok(());
        }
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::Defer {
                room: room.into(),
                agent: agent.into(),
                sequence: event.sequence,
                now: crate::session::unix_epoch_ms(),
            })?;
        let name = self.agent_notice_name(agent);
        self.owned.record_internal_notice_for_agent(
            room,
            None,
            Some(agent),
            self.owned.attachment_store.list_session_attachment_ids(room),
            format!(
                "A message from {} is waiting for {name}, which you stopped. It is delivered after your next prompt to {name}, or once {name} gets a new parent.",
                self.agent_notice_name(&event.source_id)
            ),
        );
        self.notify_undelivered_urgent_messages(
            room,
            Some(agent),
            ledger::UndeliveredMessageReason::AgentStopped,
        );
        Ok(())
    }
    fn defer_unrelated_sudo_event(
        &self,
        room: &str,
        agent: &str,
        work: &str,
    ) -> Result<(), DaemonError> {
        let Some(front) = self
            .owned
            .durable_state_store
            .agent_delivery_front(room, agent)?
        else {
            return Ok(());
        };
        let correlated = ledger::work_correlated(&front, work);
        if correlated || front.state != "pending" || front.attempted_at_ms.is_some() {
            return Ok(());
        }
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::Defer {
                room: room.into(),
                agent: agent.into(),
                sequence: front.sequence,
                now: crate::session::unix_epoch_ms(),
            })?;
        self.owned.record_internal_notice_for_agent(
            room,
            None,
            Some(agent),
            self.owned.attachment_store.list_session_attachment_ids(room),
            format!(
                "Deferred inbox event {} from {}: agent {agent} is running sudo-bound work for its owner. It is delivered as a regular turn once that work ends, its window expires or it is revoked.",
                front.sequence, front.source_id
            ),
        );
        Ok(())
    }
    /// A10: the worker's exact acceptance is the leased turn's provider
    /// dispatch, so it binds the task's run and consumes a retained wait the
    /// way local dispatch does immediately before provider I/O.
    pub fn bind_leased_agent_task(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        worker_run: &str,
    ) {
        if !self.owned.config_projection.snapshot().room_agent_tools {
            return;
        }
        let result = (|| {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::Begin {
                    owner: self
                        .owned
                        .session_store
                        .get_session(&dispatch.session_id)?
                        .owner_user_id()
                        .into(),
                    room: dispatch.session_id.clone(),
                    agent: dispatch.agent_id.clone(),
                    prompt: dispatch.prompt_id.clone(),
                    run: Some(crate::provider::projected_leased_provider_run_id(
                        &dispatch.leased_agent_id,
                        worker_run,
                    )),
                    now: crate::session::unix_epoch_ms(),
                })
        })();
        if let Err(error) = result {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "MP-08/MP-09/MP-10/MP-11 A10: accepted leased turn left its task for sweep",
                serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
            );
        }
    }
    /// A10: the leased dispatch's exact worker outcome is this attempt's
    /// receipt. Acceptance binds the projected worker run; a proven rejection
    /// returns the event to pending; a changed binding stays uncertain.
    pub fn record_leased_event_receipt(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        worker_run: Option<&str>,
        state: &str,
    ) {
        if let Err(error) = self.record_leased_prompt_event_receipt(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
            &dispatch.leased_agent_id,
            worker_run,
            state,
        ) {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "MP-08/MP-09/MP-10/MP-11 A10: leased wake receipt retained for sweep reconciliation",
                serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
            );
        }
    }
    /// The agent could not start for this delivery. Whoever waits on the agent (a reply request,
    /// a delegate obligation) is told it failed only when the start has failed for good.
    pub fn record_refused_inbox_start(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        e: &DaemonError,
    ) -> Result<(), DaemonError> {
        if let DaemonError::VaultUnlock {
            code: "vault_unlock_declined",
            retryable: false,
            ..
        } = e
        {
            self.owned
                .block_vault_refused_inbox_start(room, agent, sequence, e)?;
        }
        // A start that will be tried again has not failed for whoever waits on it:
        // a reply request or a delegate obligation ends only when the attempts are
        // spent (or the refusal is final), not at the first refused start.
        let mut start_will_be_retried = false;
        // Refusals that waiting cannot change are final at once: a deadline that has
        // ended, a declined Vault unlock, a provider account that is not signed in, and
        // a model the account's list does not offer. A usage limit is not final: it resets.
        if crate::error::is_agent_deadline_refusal(e)
            || super::agent_model_resolution::is_model_refusal(e)
            || matches!(
                e,
                DaemonError::VaultUnlock {
                    code: "vault_unlock_declined",
                    ..
                } | DaemonError::ProviderProfileRefused {
                    reason: crate::error::ProviderProfileRefusal::Unauthenticated,
                    ..
                }
            )
        {
            let state = ledger::delivery_receipt_state(None, false);
            self.record_agent_delivery_receipt(room, agent, sequence, state)?;
        } else {
            start_will_be_retried = self.record_agent_start_failure(room, agent, sequence, e)?;
        }
        if !crate::error::is_agent_deadline_refusal(e) && !start_will_be_retried {
            self.owned
                .settle_failed_delegate_start(room, agent, &e.to_string())?;
            self.record_sub_agent_prompt_admission_failure(
                room,
                agent,
                &format!("inbox-{sequence}"),
                e,
            );
        }
        Ok(())
    }
    pub fn record_leased_prompt_event_receipt(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        leased_agent_id: &str,
        worker_run: Option<&str>,
        state: &str,
    ) -> Result<(), DaemonError> {
        let Some(event) = self
            .owned
            .durable_state_store
            .agent_event_for_prompt(room, agent, prompt)?
        else {
            return Ok(());
        };
        if !matches!(event.state.as_str(), "submitting" | "uncertain" | "blocked") {
            return Ok(());
        }
        if let Some(run) = worker_run.filter(|_| event.state == "submitting") {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::BindSubmission {
                    room: room.to_string(),
                    agent: agent.to_string(),
                    sequence: event.sequence,
                    prompt: prompt.to_string(),
                    // Leased delivery never steers an active turn.
                    target: None,
                    run: crate::provider::projected_leased_provider_run_id(leased_agent_id, run),
                    submit_epoch: 0,
                    before_send: false,
                    now: crate::session::unix_epoch_ms(),
                })?;
        }
        self.record_agent_delivery_receipt(room, agent, event.sequence, state)
    }
    /// The agent could not start for this delivery: it stays pending, says when it tries again,
    /// and the sweep ends it only after the attempts are spent.
    /// Returns whether whoever waits on the agent keeps waiting: attempts remain, the start waits
    /// on the owner, or the delivery was a fire its cancelled timer retired (row 619), which
    /// failed no one. Only a spent budget lets the sweep end it.
    pub fn record_agent_start_failure(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        error: &DaemonError,
    ) -> Result<bool, DaemonError> {
        // A locked Vault waits for the person, whose unlock card is open and was announced in the
        // pane when it opened: no attempt is spent and nothing more is said per retry.
        let waits_on_owner = super::runtime_vault_unlock_state::is_vault_unlock_card_open(error)
            || matches!(
                error,
                DaemonError::VaultUnlock {
                    code: "vault_locked",
                    ..
                }
            );
        let Outcome::StartFailed { events, failure } = self
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::StartFailed {
                room: room.into(),
                agent: agent.into(),
                sequence,
                error: crate::error::person_error_message(error),
                waits_on_owner,
                now: crate::session::unix_epoch_ms(),
            })?
        else {
            unreachable!()
        };
        for event in &events {
            self.owned.record_wake_refused(event);
        }
        // Every row in the attempt retired (for example, cancelled process matches or cancelled
        // timer fires): the agent is still there for the next delivery and no one waits on a retry.
        let Some(failure) = failure else {
            return Ok(true);
        };
        let retried = waits_on_owner
            || failure.attempts
                < crate::durable_state::agent_lifecycle::start_failures::START_ATTEMPTS;
        // The open unlock card was announced when it opened: a retry against the same card says
        // nothing more, or an owner who is away fills the pane with notices.
        if !waits_on_owner {
            let notice_kind = if failure.attempts
                >= crate::durable_state::agent_lifecycle::start_failures::START_ATTEMPTS
            {
                crate::history::RuntimeNoticeKind::Error
            } else {
                crate::history::RuntimeNoticeKind::Internal
            };
            self.owned.record_notice_for_agent_with_kind(
                room,
                None,
                Some(agent),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(room),
                notice_kind,
                crate::durable_state::agent_lifecycle::start_failures::retry_notice(&failure),
            );
        }
        Ok(retried)
    }
    pub fn record_agent_delivery_receipt(
        &self,
        room: &str,
        agent: &str,
        sequence: u64,
        state: &str,
    ) -> Result<(), DaemonError> {
        let batch = self.admitted_batch(room, agent, sequence)?;
        let Outcome::Event(event) =
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::Receipt {
                    room: room.into(),
                    agent: agent.into(),
                    sequence,
                    state: state.into(),
                    now: crate::session::unix_epoch_ms(),
                })?
        else {
            unreachable!()
        };
        // A refused pre-I/O attempt remains retryable; only acceptance or an
        // uncertain receipt needs a client notice. Sweep surfaces bounded failures.
        // A refusal that retired a cancelled watch's match also reverted any woken wait,
        // so reopen its wait row without posting a receipt notice.
        if event.state == "pending"
            || (event.state == "expired" && matches!(state, "rejected" | "recovered"))
        {
            self.owned.record_wake_refused(&event);
            for member in &batch {
                if member.sequence != event.sequence {
                    self.owned.record_wake_refused(member);
                }
            }
            return Ok(());
        }
        if state == "accepted" && event.state != "pending" {
            self.wake_delayed_message_senders(room, std::iter::once(&event).chain(&batch));
        }
        let (notice_kind, notice_text) = if state == "failed" {
            (
                crate::history::RuntimeNoticeKind::Internal,
                ledger::opencode_steer_conflict_notice(event.sequence),
            )
        } else {
            (
                crate::history::RuntimeNoticeKind::Internal,
                ledger::receipt_notice(&event),
            )
        };
        self.owned.record_notice_for_agent_with_kind(
            room,
            None,
            Some(agent),
            self.owned
                .attachment_store
                .list_session_attachment_ids(room),
            notice_kind,
            notice_text,
        );
        if matches!(event.state.as_str(), "accepted" | "failed")
            && self
                .owned
                .durable_state_store
                .agent_delivery_front(room, agent)?
                .is_some_and(|next| next.state == "pending")
        {
            self.schedule_agent_lifecycle_sweep();
        }
        Ok(())
    }

    /// Wakes local senders whose delayed urgent message just reached its recipient.
    pub fn wake_delayed_message_senders<'a>(
        &self,
        room: &str,
        events: impl IntoIterator<Item = &'a ledger::InboxEvent>,
    ) {
        let mut woken = std::collections::BTreeSet::<(String, String)>::new();
        for event in events {
            if event.kind != "message"
                || !event.urgent
                || event.payload[ledger::NOTIFY_SENDER_ON_DELIVERY] != true
                || !event.payload["sender_kernel_id"].is_null()
                || event.source_id == event.agent_id
            {
                continue;
            }
            let sender_room = event.payload["sender_room_id"]
                .as_str()
                .unwrap_or(room)
                .to_owned();
            let sender_id = event.source_id.clone();
            if !woken.insert((sender_room.clone(), sender_id.clone())) {
                continue;
            }
            let live = self
                .owned
                .agent_store
                .get_agent(&sender_id)
                .is_ok_and(|sender| !sender.archived() && sender.session_id() == sender_room);
            if live {
                drop(self.spawn_agent_inbox_delivery(sender_room, sender_id, event.sequence));
            }
        }
    }
    // Called by the shared dispatch path, including authorized substitute reruns.
    pub fn record_agent_event_dispatch_result(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        result: &Result<bool, DaemonError>,
    ) -> Result<(), DaemonError> {
        // An unwinding dispatch during kernel shutdown must not reject the inbox row or clear its
        // prompt_id: restart recovery needs the `submitting` binding on the next boot.
        if self.is_shutting_down() && !matches!(result, Ok(true)) {
            return Ok(());
        }
        let Some(event) = self.owned.durable_state_store.agent_event_for_prompt(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        )?
        else {
            return Ok(());
        };
        if event.state != "submitting" {
            return Ok(());
        }
        // The send boundary may have replaced dispatch's initial run. The
        // bound run, rather than that initial profile, defines receipt semantics.
        let structured = event
            .provider_run_id
            .as_deref()
            .map(|id| {
                self.owned.provider_store.get_run(id).map(|run| {
                    self.owned
                        .provider_store
                        .run_uses_structured_prompt_io(&run)
                })
            })
            .transpose()?
            .unwrap_or(false);
        let state = ledger::delivery_attempt_receipt_state(
            event.submit_epoch.is_some(),
            result,
            structured,
        );
        if state != "submitting" {
            self.record_agent_delivery_receipt(
                &dispatch.session_id,
                &dispatch.agent_id,
                event.sequence,
                state,
            )?;
        }
        Ok(())
    }
}

impl KernelRuntimeOwnedState {
    // Keep a contiguous prefix. A closed or uncertain card must reach the
    // front on its own, where we can expire it or retry the holder lookup.
    fn decision_can_join_batch(&self, room: &str, event: &ledger::InboxEvent) -> bool {
        event.kind != super::decision_holder::CHILD_DECISION_EVENT
            || self.decision_open_state(room, event)
                == super::tool_dispatch::agent_inbox_read::DecisionOpen::Open
    }

    /// The queued notification owns this delivery opportunity. Ordinary rows
    /// still pending beside it join when the prompt is promoted, and the
    /// durable prompt commit reserves their receipts before provider I/O.
    pub fn add_pending_wakes_to_notification(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &str,
        started: crate::session::PromptQueueItem,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let notifications = started.queued_notifications();
        // A person edited this prompt's text while it waited: their words go to the provider as
        // written, and the wakes stay pending for a turn of their own.
        if !notifications
            .first()
            .is_some_and(|notification| notification.batch_instruction.is_some())
            || started.queued_text_edited()
            || self.sudo_work_task(session.id(), agent).is_some()
        {
            return Ok(started);
        }

        let room = session.id();
        let store = &self.durable_state_store;
        let tasks = store.agent_tasks(Some(room), Some(agent))?;
        let can_resume_task = tasks
            .iter()
            .find(|task| task.prompt_id == started.id())
            .is_none_or(ledger::AgentTaskExecution::is_unstarted_prompt_task);
        let mut protected = Vec::new();
        for task in &tasks {
            if task.pending_prompt_id.is_some()
                || (task.state == ExecutionState::Waiting
                    && store.agent_task_workflow(&task.task_id)?.is_some())
            {
                protected.push(task.task_id.as_str());
            }
        }
        let prompt_for_a_guest = started.a_guest_wrote();
        let eligible = |event: &ledger::InboxEvent| {
            let wakes_guest_task =
                ledger::woken_task(&tasks, event).is_some_and(|task| task.for_a_guest);
            event.state == "pending"
                && event.kind != "message"
                && !event.reply_requested
                && self.decision_can_join_batch(room, event)
                && wakes_guest_task == prompt_for_a_guest
                && matches!(wake_disposition(event, &tasks), WakeDisposition::Deliver)
                && !protected.iter().any(|task| names_task(event, task))
                && (can_resume_task
                    || !tasks.iter().any(|task| {
                        task.state == ExecutionState::Waiting && names_task(event, &task.task_id)
                    }))
        };
        let Some(lead) = store.agent_delivery_front(room, agent)?.filter(eligible) else {
            return Ok(started);
        };
        let following = store.agent_delivery_batch(&lead, false, None)?;
        let batch = std::iter::once(lead)
            .chain(
                following
                    .into_iter()
                    .take_while(eligible)
                    .take(MAX_WAKE_BATCH),
            )
            .collect::<Vec<_>>();

        let mut combined = started.clone();
        combined.set_prompt(super::agent_inbox_wake_text::notification_batch(
            notifications,
            &batch,
        ));
        let combined =
            combined.with_inbox_wakes(batch.iter().map(|event| event.sequence).collect());
        if self.prompt_state_owner.replace_active_prompt_if_matches(
            session,
            agent,
            &started,
            combined.clone(),
        ) {
            Ok(combined)
        } else {
            Ok(started)
        }
    }

    /// The tasks waiting before a promotion's durable commit resumes them: read after the wakes joined
    /// the promoted prompt and before that prompt is mirrored, and empty when no wake joined.
    pub fn waits_before_promotion(
        &self,
        room: &str,
        agent: &str,
        started: &crate::session::PromptQueueItem,
    ) -> Vec<ledger::AgentTaskExecution> {
        if started.inbox_wakes().is_empty() {
            Vec::new()
        } else {
            self.waiting_tasks(room, agent)
        }
    }

    /// Ends the wait rows of the tasks that promotion's commit resumed. Every path that promotes a queued
    /// notification with wakes (local or remote, on a dispatch or on a completion) does this after its commit.
    pub fn close_waits_after_promotion(
        &self,
        room: &str,
        agent: &str,
        started: &crate::session::PromptQueueItem,
        waiting: &[ledger::AgentTaskExecution],
    ) -> Result<(), DaemonError> {
        if waiting.is_empty() && started.inbox_wakes().is_empty() {
            return Ok(());
        }
        if let Some(lead) =
            self.durable_state_store
                .agent_event_for_prompt(room, agent, started.id())?
        {
            self.record_woken_waits(waiting, &lead);
        }
        Ok(())
    }

    /// Bind only after dispatch admission and immediately before provider I/O. Returns whether
    /// the dispatch may send: not when the bind withdrew a prompt that carries only fires their
    /// timers' cancels retired (row 619), then the dispatch ends the prompt
    /// (`end_withdrawn_prompt`); nor when it cut such fires out of a batch with live rows, then
    /// the dispatch sends the prompt again, derived again from those rows (`cut_wake_batch`).
    /// Either way the row of a wait the prompt gave back runs again: every bind of a cut prompt
    /// runs it again from the durable cut, so a stop before that transcript write is repaired at
    /// the prompt's next send.
    pub fn bind_agent_event_submission(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<bool, DaemonError> {
        let Some(event) = self.durable_state_store.agent_event_for_prompt(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        )?
        else {
            return Ok(true);
        };
        let bound = self
            .durable_state_store
            .agent_lifecycle(Operation::BindSubmission {
                room: dispatch.session_id.clone(),
                agent: dispatch.agent_id.clone(),
                sequence: event.sequence,
                prompt: dispatch.prompt_id.clone(),
                target: dispatch.target_active_prompt_id.clone(),
                run: dispatch.provider_run_id.clone(),
                submit_epoch: self.provider_store.structured_submit_epoch(),
                before_send: true,
                now: crate::session::unix_epoch_ms(),
            })?;
        let send = match bound {
            Outcome::Event(bound) => {
                let withdrawn = bound.state == "expired";
                if withdrawn {
                    self.record_wake_refused(&bound);
                }
                !withdrawn
            }
            Outcome::Cut => false,
            _ => unreachable!(),
        };
        self.record_waits_released(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        );
        #[cfg(any(test, feature = "test-support"))]
        if send {
            record_sent_prompt_for_test(dispatch);
        }
        Ok(send)
    }

    /// Whether the send boundary withdrew this prompt: every row it carries is a fire its
    /// timer's cancel retired before anything was sent.
    pub fn prompt_withdrawn_at_send(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<bool, DaemonError> {
        self.prompt_withdrawn(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        )
    }

    fn prompt_withdrawn(&self, room: &str, agent: &str, prompt: &str) -> Result<bool, DaemonError> {
        let batch = self
            .durable_state_store
            .agent_events_for_prompt(room, agent, prompt)?;
        Ok(!batch.is_empty()
            && batch
                .iter()
                .all(|e| e.state == "expired" && e.is_retired_fire()))
    }

    /// The leased send boundary, the relay's last check before the request leaves for the worker
    /// (row 619): a prompt that carries only fires their timers' cancels retired is withdrawn,
    /// and the caller ends it; such fires in a batch with live rows are cut out, and the caller
    /// relays the prompt again, rendered from those rows. Every relay of a cut prompt runs the
    /// rows of the waits its cut gave back again, as the local bind does.
    pub fn relay_send_boundary(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
    ) -> Result<RelaySendBoundary, DaemonError> {
        let (room, agent, prompt) = (
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        );
        let Some(event) = self
            .durable_state_store
            .agent_event_for_prompt(room, agent, prompt)?
        else {
            return Ok(RelaySendBoundary::Send);
        };
        let outcome = self
            .durable_state_store
            .agent_lifecycle(Operation::WithdrawRetiredSend {
                room: room.clone(),
                agent: agent.clone(),
                sequence: event.sequence,
                prompt: prompt.clone(),
            })?;
        let decided = if matches!(outcome, Outcome::Cut) {
            RelaySendBoundary::Cut
        } else if self.prompt_withdrawn(room, agent, prompt)? {
            self.record_wake_refused(&event);
            RelaySendBoundary::Withdrawn
        } else {
            RelaySendBoundary::Send
        };
        self.record_waits_released(room, agent, prompt);
        Ok(decided)
    }
}

/// What the leased send boundary decided for a prompt (`relay_send_boundary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySendBoundary {
    Send,
    Withdrawn,
    Cut,
}

/// What a wake's prompt carries, derived from its rows (row 619): its text, the rows whose text
/// it shows, and the workflow context of the task the rows wake (`ledger::batch_woken_task`).
/// Admission derives it from the rows it admits; every send of a prompt the send boundary cut
/// rows out of derives it again from the rows the prompt still carries.
pub struct WakeBatch {
    pub text: String,
    pub shown: Vec<u64>,
    pub workflow: Option<(String, String)>,
    /// It wakes a task that a guest wrote in.
    pub for_a_guest: bool,
}

impl KernelRuntimeState {
    /// The prompt the send boundary cut retired fires out of, derived again from the rows it
    /// still carries (`wake_batch`): the rows its text shows count as shown, and a workflow
    /// context no remaining row wakes leaves the prompt. `None` for a prompt nothing was cut out
    /// of. Every send of the prompt uses it, so a restart never sends a cut fire either.
    pub fn cut_wake_batch(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<WakeBatch>, DaemonError> {
        let store = &self.owned.durable_state_store;
        if store.agent_prompt_cut(room, agent, prompt)?.is_none() {
            return Ok(None);
        }
        let rows = store.agent_events_for_prompt(room, agent, prompt)?;
        let Some((lead, batch)) = rows.split_first() else {
            return Ok(None);
        };
        let work = self.owned.sudo_work_task(room, agent);
        let tasks = store.agent_tasks(Some(room), Some(agent))?;
        let wake = self.wake_batch(
            room,
            agent,
            lead,
            batch,
            work.as_deref(),
            &tasks,
            Some(prompt),
        )?;
        self.mark_prompt_events_shown(room, agent, &wake.shown)?;
        if wake.workflow.is_none() {
            self.owned.leave_cut_workflow(room, agent, prompt)?;
        }
        Ok(Some(wake))
    }

    /// The facts of a wake for `lead` and its `batch` (`WakeBatch`). `prompt` is the prompt the
    /// rows already carry, `None` at their admission.
    #[allow(clippy::too_many_arguments)]
    fn wake_batch(
        &self,
        room: &str,
        agent: &str,
        lead: &ledger::InboxEvent,
        batch: &[ledger::InboxEvent],
        work: Option<&str>,
        tasks: &[ledger::AgentTaskExecution],
        prompt: Option<&str>,
    ) -> Result<WakeBatch, DaemonError> {
        let (text, shown) = match self.parent_brief(agent, lead, batch) {
            Some(mut brief) => {
                let mut shown = vec![lead.sequence];
                if work.is_none() {
                    self.include_quiet_notices(room, agent, &mut brief, &mut shown)?;
                }
                (brief, shown)
            }
            None => {
                let after = self
                    .owned
                    .durable_state_store
                    .agent_read_cursor(lead, work)?;
                let wake = self.inline_wake(room, agent, lead, batch, after)?;
                (wake.text, wake.shown)
            }
        };
        let rows: Vec<_> = std::iter::once(lead).chain(batch).cloned().collect();
        let woken = ledger::batch_woken_task(tasks, &rows, prompt);
        let workflow = match woken {
            Some(task) => self.owned.agent_workflow_task_context(task)?,
            None => None,
        };
        Ok(WakeBatch {
            text,
            shown,
            workflow,
            for_a_guest: woken.is_some_and(|task| task.for_a_guest),
        })
    }
}

impl KernelRuntimeOwnedState {
    /// A cut prompt whose remaining rows wake no task is no workflow node's turn: it leaves the
    /// workflow context its admission gave it, before it is sent.
    fn leave_cut_workflow(&self, room: &str, agent: &str, prompt: &str) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(room)?;
        let Some(previous) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .filter(|active| active.id() == prompt && active.workflow_run_id().is_some())
        else {
            return Ok(());
        };
        let mut replacement = previous.clone();
        replacement.clear_workflow_context();
        if !self.prompt_state_owner.replace_active_prompt_if_matches(
            &session,
            agent,
            &previous,
            replacement,
        ) {
            return Ok(());
        }
        self.mirror_prompt_owner_agent_state(room, agent)
    }
}

/// The texts the local send boundary let reach the provider, by prompt.
#[cfg(any(test, feature = "test-support"))]
static SENT_PROMPTS_FOR_TEST: std::sync::Mutex<Vec<(String, String)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(any(test, feature = "test-support"))]
fn record_sent_prompt_for_test(dispatch: &crate::app::KernelPromptDispatch) {
    SENT_PROMPTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((dispatch.prompt_id.clone(), dispatch.prompt.clone()));
}

/// Every text the local send boundary let reach the provider for `prompt`, in order.
#[cfg(any(test, feature = "test-support"))]
pub fn sent_prompts_for_test(prompt: &str) -> Vec<String> {
    SENT_PROMPTS_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(id, _)| id == prompt)
        .map(|(_, text)| text.clone())
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    /// The leased turn's public answer as its projection records it at home:
    /// under the worker's own run id (the dev-stub provider emits none).
    pub fn record_leased_answer_for_test(
        &self,
        room: &str,
        agent: &str,
        text: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(room)?;
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .ok_or_else(|| ledger::error("no active leased prompt"))?;
        let remote = self
            .owned
            .agent_store
            .get_agent(agent)?
            .remote_execution()
            .cloned()
            .ok_or_else(|| ledger::error("agent is not leased"))?;
        let run = remote
            .active_worker_provider_run_id
            .clone()
            .ok_or_else(|| ledger::error("leased run not bound"))?;
        self.owned.append_operational_history_entry_with_context(
            &crate::history::SessionHistoryEntry::provider_output(
                room,
                &run,
                Some(agent),
                crate::terminal::TerminalOutputKind::ProviderOutput,
                None,
                text,
            ),
            crate::history::HistoryEventTurnContext {
                session_id: Some(room.into()),
                agent_id: Some(agent.into()),
                provider_run_id: Some(run.clone()),
                prompt_id: Some(prompt.id().into()),
                turn_id: Some(prompt.id().into()),
                ..Default::default()
            },
        );
        Ok(())
    }

    pub async fn deliver_agent_inbox_for_test(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<(), DaemonError> {
        self.deliver_agent_inbox(room, agent).await
    }

    pub fn agent_notices_for_test(&self, room: &str, agent: &str) -> Vec<String> {
        self.notices_for_test(room, Some(agent))
    }

    pub fn session_notices_for_test(&self, room: &str) -> Vec<String> {
        self.notices_for_test(room, None)
    }

    fn notices_for_test(&self, room: &str, agent: Option<&str>) -> Vec<String> {
        self.owned
            .operational_history_store
            .load_session_history_entries(room, agent)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::Notice)
            .map(|entry| entry.text)
            .collect()
    }
}
