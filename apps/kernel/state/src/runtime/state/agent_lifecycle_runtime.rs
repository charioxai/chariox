// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 A02: provider/interaction wiring for the ledger.
use super::agent_goal_runtime::CheckExpiry;
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, ExecutionState, Operation, Outcome,
};

/// What a parent is told when the kernel's program was replaced (a restart or a hot reload)
/// while a task waited for a background call, and nothing was left to carry the wait over.
const UNHELD_TASK_RESTART_REASON: &str = "The kernel restarted while this agent waited for a background call to end, and the call's end can no longer reach it. Send the request again to continue the conversation.";

impl KernelRuntimeOwnedState {
    /// True when the task is at a revision this kernel has not yet announced.
    /// Retried settlements of an unchanged task are not news.
    pub fn task_settlement_changed(&self, task: &AgentTaskExecution) -> bool {
        let mut announced = self
            .task_settlement_revisions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        announced.insert(task.task_id.clone(), task.revision) != Some(task.revision)
    }

    /// True when `agent_id` has an active or resumable (`Working`, `Waiting`, or `Blocked`)
    /// task in `room_id` that still owes a reply.
    pub(crate) fn agent_has_open_reply_task(&self, room_id: &str, agent_id: &str) -> bool {
        self.durable_state_store
            .agent_tasks(Some(room_id), Some(agent_id))
            .unwrap_or_default()
            .iter()
            .any(|task| {
                matches!(
                    task.state,
                    ExecutionState::Working | ExecutionState::Waiting | ExecutionState::Blocked
                ) && self
                    .durable_state_store
                    .agent_task_owes_reply(task)
                    .unwrap_or(false)
            })
    }

    /// Returns true when this admission created the task.
    pub fn admit_agent_task(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
    ) -> Result<bool, DaemonError> {
        self.ensure_agent_before_deadline(&prepared.session_id, prepared.prompt.target_agent_id())?;
        if !self.config_projection.snapshot().room_agent_tools {
            return Ok(false);
        }
        let prompt = prepared.prompt.id();
        let existed = self
            .durable_state_store
            .agent_turn_or_continuation_task(
                &prepared.session_id,
                prepared.prompt.target_agent_id(),
                prompt,
            )?
            .is_some();
        let continuation_task = prepared
            .prompt
            .durable_operation_fingerprint()
            .and_then(|fingerprint| fingerprint.strip_prefix("task:"))
            .and_then(|value| value.rsplit_once(':'))
            .map(|(task, _)| task.to_string());
        // An answer or wake that arrives while the task's own turn still runs queues behind that turn.
        // Admitting it now would move the task off the running turn, whose end then finds no task to
        // settle; the dispatch that promotes the continuation admits it (`bind_agent_task_run`).
        if let Some(task) = &continuation_task {
            if self.task_turn_is_running(&prepared.session_id, task, prompt)? {
                return Ok(false);
            }
        }
        let operation = if let Some(task) = continuation_task {
            Operation::BeginContinuation {
                task,
                room: prepared.session_id.clone(),
                agent: prepared.prompt.target_agent_id().into(),
                prompt: prepared.prompt.id().into(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            }
        } else {
            Operation::Begin {
                owner: self
                    .session_store
                    .get_session(&prepared.session_id)?
                    .owner_user_id()
                    .into(),
                room: prepared.session_id.clone(),
                agent: prepared.prompt.target_agent_id().into(),
                prompt: prepared.prompt.id().into(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            }
        };
        let Outcome::Task(task) = self.durable_state_store.agent_lifecycle(operation)? else {
            unreachable!()
        };
        self.bind_agent_workflow_task(&task, &prepared.prompt)?;
        Ok(!existed)
    }
    /// A turn that ends before its dispatch recorded a task still gets one, so
    /// its outcome is never lost.
    pub fn ensure_agent_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: Option<&str>,
    ) -> Result<(), DaemonError> {
        let existing = self
            .durable_state_store
            .agent_turn_task(room, agent, prompt.id())?;
        let session = self.session_store.get_session(room)?;
        let task = if let Some(task) = existing {
            task
        } else {
            let Outcome::Task(task) =
                self.durable_state_store.agent_lifecycle(Operation::Begin {
                    owner: session.owner_user_id().into(),
                    room: room.into(),
                    agent: agent.into(),
                    prompt: prompt.id().into(),
                    run: run.map(str::to_owned),
                    now: crate::session::unix_epoch_ms(),
                })?
            else {
                unreachable!()
            };
            task
        };
        self.keep_guest_mark(&task, prompt)?;
        // A workflow node turn dispatched before an upgrade keeps its live node, so
        // the run stays supervised and its continuation stays in the invocation.
        let live_run = prompt.workflow_run_id().is_some_and(|run| {
            session
                .workflow_runs()
                .iter()
                .any(|r| r.id() == run && !r.status().is_terminal())
        });
        if live_run {
            self.bind_agent_workflow_task(&task, prompt)?;
        }
        Ok(())
    }
    /// Whether `task` still has its own turn running while it holds `continuation` as its next prompt.
    fn task_turn_is_running(
        &self,
        room: &str,
        task: &str,
        continuation: &str,
    ) -> Result<bool, DaemonError> {
        let Some(task) = self.durable_state_store.agent_task(task)? else {
            return Ok(false);
        };
        if task.pending_prompt_id.as_deref() != Some(continuation) {
            return Ok(false);
        }
        let session = self.session_store.get_session(room)?;
        Ok(self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .is_some_and(|active| active.id() == task.prompt_id))
    }
    /// Binds the provider run that carries a dispatched prompt to its task. A prompt that waited in
    /// the queue is admitted without a run, so every dispatch path (including queue promotion)
    /// binds it here; the completion check keys its private result on that run.
    pub fn bind_agent_task_run(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
    ) -> Result<(), DaemonError> {
        self.durable_state_store.agent_lifecycle(Operation::Begin {
            owner: self.session_store.get_session(room)?.owner_user_id().into(),
            room: room.into(),
            agent: agent.into(),
            prompt: prompt.into(),
            run: Some(run.into()),
            now: crate::session::unix_epoch_ms(),
        })?;
        self.start_pending_goal(room, agent, prompt);
        Ok(())
    }
    /// Record the newest valid IANA time zone reported by the owner's own terminal.
    /// Rejects empty, overlong (>64 bytes), or invalid IANA names and stores the canonical name.
    pub fn record_owner_time_zone(&self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return false;
        }
        let Ok(zone) = trimmed.parse::<chrono_tz::Tz>() else {
            return false;
        };
        let mut guard = self
            .owner_time_zone
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(zone.name().to_string());
        true
    }

    pub fn owner_time_zone(&self) -> Option<String> {
        self.owner_time_zone
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The provider-visible task identity and retained task context, shared by
    /// local and leased dispatch (A10 placement parity).
    pub fn agent_task_context_hint(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<Option<String>, DaemonError> {
        if !self.config_projection.snapshot().room_agent_tools {
            return Ok(None);
        }
        let Some(task) = self
            .durable_state_store
            .agent_turn_or_continuation_task(room, agent, prompt)?
        else {
            return Ok(None);
        };
        if ledger::goals::is_check(&task, prompt) {
            return self.goal_continuation_context(&task);
        }
        let owner_tz = self
            .owner_time_zone()
            .map(|tz| format!(" The person's time zone: {tz}."))
            .unwrap_or_default();
        let mut context = format!(
            "<chariox-work-context>For chariox.events and chariox.jobs tools use work_id `{}` and origin_prompt_id `{prompt}`. Final answers are completion candidates; finish tracked obligations or yield on live sources. If owner action is required call chariox.events.blocked. Message events request no courtesy reply unless explicitly opted in.{owner_tz}</chariox-work-context>",
            task.task_id
        );
        // Unrelated inbox receipts remain deferred during task-bound sudo work.
        if self.sudo_work_task(room, agent).is_none() {
            let cancellations = self
                .durable_state_store
                .agent_task_cancellation_notices(room, agent)?;
            if !cancellations.is_empty() {
                let notices = serde_json::to_string(&cancellations)
                    .map_err(|_| ledger::error("task cancellation context encoding failed"))?;
                context.push_str(&format!("\n<chariox-owner-cancellations>The work and waits below were cancelled. Keep that work cancelled. After handling each notice, use chariox.events.ack with its sequence and handled:true; do not restart that work or send a courtesy reply.\n{notices}\n</chariox-owner-cancellations>"));
            }
            if let Some(queued) = self.queued_messages_notice(room, agent)? {
                context.push('\n');
                context.push_str(&queued);
            }
        }
        if let Some(goal_context) = self.goal_continuation_context(&task)? {
            context = format!("{context}\n{goal_context}");
        }
        if task.task_id != prompt {
            // A cold provider run cannot recover the task from the untrusted
            // wake label. Read its original turn only from this agent's home
            // history; the task id is immutable across admitted continuations.
            let key = format!("prompt:{}", task.task_id);
            let original = self
                .operational_history_store
                .load_session_events(room, Some(agent))?
                .into_iter()
                .find_map(|event| {
                    let event_id = event.event_id.clone();
                    let entry = event.to_session_history_entry()?;
                    (!entry.is_external_provider_observed_state_signal()
                        && entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt
                        && entry.merge_key.as_deref() == Some(key.as_str())
                        && entry.agent_id.as_deref() == Some(agent))
                    .then_some((event_id, entry))
                });
            let original_event_ref = original.as_ref().map(|(event_id, _)| event_id.as_str());
            let original_notes = original.as_ref().and_then(|(_, entry)| {
                crate::prompt_notes::hidden_notes_context(&entry.attachments)
            });
            let original_turn = original.as_ref().map(|(_, entry)| {
                self.room_secret_observations
                    .protect_transcript_entry(entry.clone())
                    .text
            });
            let claude_native_budget = self
                .agent_store
                .get_agent(agent)
                .ok()
                .filter(|record| {
                    record.provider() == "claude-headless"
                        || self
                            .provider_store
                            .get_run_for_agent(room, agent)
                            .is_some_and(|run| {
                                crate::provider::provider_run_uses_claude_native_bridge(&run)
                            })
                })
                .map(|_| {
                    crate::provider::CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES
                        .saturating_sub(crate::prompt_assembly::CLAUDE_TASK_RECOVERY_RESERVE_BYTES)
                        .saturating_sub(context.len() + 1)
                });
            let recovery = crate::prompt_assembly::render_task_recovery_context(
                &crate::prompt_assembly::TaskRecoveryInput {
                    agent_id: agent,
                    task_id: &task.task_id,
                    original_event_ref,
                    original_turn: original_turn.as_deref(),
                    original_notes: original_notes.as_deref(),
                    previous_yield_reason: &task.reason,
                },
                claude_native_budget,
            );
            context = format!("{context}\n{recovery}");
        }
        Ok(Some(context))
    }
    pub fn withdraw_agent_task(&self, prompt: &str) -> Result<(), DaemonError> {
        self.durable_state_store
            .agent_lifecycle(Operation::Withdraw {
                task: prompt.into(),
            })?;
        Ok(())
    }
    fn entries_answer_prompt(
        entries: &[crate::history::SessionHistoryEntry],
        prompt_id: &str,
        answer_run: &str,
    ) -> bool {
        super::agent_task_projection::task_public_outputs(entries, prompt_id, Some(answer_run))
            .iter()
            .any(|text| !text.trim().is_empty())
    }

    /// True when the provider emitted a real visible answer for `prompt_id` AFTER the
    /// catalog loader armed its continuation (`armed_provider_output_chars`), excluding
    /// pre-loader progress text and brief "continue shortly" reload handoff phrases.
    pub fn entries_have_substantive_answer_for_prompt(
        entries: &[crate::history::SessionHistoryEntry],
        prompt_id: &str,
        answer_run: Option<&str>,
        armed_provider_output_chars: usize,
    ) -> bool {
        let combined =
            super::agent_task_projection::task_public_outputs(entries, prompt_id, answer_run)
                .concat();
        let post_loader: String = combined.chars().skip(armed_provider_output_chars).collect();
        let trimmed = post_loader.trim();
        if trimmed.is_empty() {
            return false;
        }
        !super::provider_mcp_continuation_runtime::is_catalog_reload_handoff_placeholder(trimmed)
    }

    pub fn source_prompt_has_substantive_answer(
        &self,
        room: &str,
        agent: &str,
        prompt_id: &str,
        answer_run: Option<&str>,
        armed_provider_output_chars: usize,
    ) -> bool {
        self.operational_history_store
            .load_session_history_entries(room, Some(agent))
            .ok()
            .is_some_and(|entries| {
                Self::entries_have_substantive_answer_for_prompt(
                    &entries,
                    prompt_id,
                    answer_run,
                    armed_provider_output_chars,
                )
            })
    }

    /// Row 1426: true when a turn that armed a catalog continuation did NOT end as an
    /// explicit waiting-for-reload handoff — either because it emitted a substantive
    /// post-loader visible answer, OR because it executed any non-loader provider tool
    /// after the loader armed (even if the turn emitted empty/no final text).
    pub fn source_prompt_completed_without_reload_handoff(
        &self,
        room: &str,
        agent: &str,
        prompt_id: &str,
        answer_run: Option<&str>,
        armed_provider_tool_keys: &std::collections::BTreeSet<String>,
        armed_provider_output_chars: usize,
    ) -> bool {
        if self.source_prompt_has_substantive_answer(
            room,
            agent,
            prompt_id,
            answer_run,
            armed_provider_output_chars,
        ) {
            return true;
        }
        let Some(run_id) = answer_run else {
            return false;
        };
        self.operational_history_store
            .load_provider_tool_entries_for_prompt(room, run_id, prompt_id)
            .ok()
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    !armed_provider_tool_keys.contains(
                        &super::provider_mcp_continuation_runtime::provider_tool_entry_identity(
                            entry,
                        ),
                    ) && !super::provider_mcp_continuation_runtime::provider_tool_entry_is_catalog_loader(entry)
                })
            })
    }

    /// Row 1426: when a turn that armed a catalog continuation settles cleanly (or is
    /// cancelled), discard the prompt-replay continuation and preserve only an idle
    /// provider reload so the refreshed catalog applies to future turns without
    /// re-running an already-settled prompt.
    pub fn downgrade_mcp_continuation_to_idle_reload(
        &self,
        room: &str,
        agent: &str,
        prompt_id: &str,
    ) -> Option<ProviderReloadReason> {
        let removed = {
            let mut pending = self.pending_mcp_continuations.write();
            let matches = pending.get(agent).is_some_and(|entry| {
                entry.session_id == room && entry.source_prompt_id.as_deref() == Some(prompt_id)
            });
            if matches {
                pending.remove(agent)
            } else {
                None
            }
        }?;
        self.pending_mcp_continuations.note_changed();
        let mut reloads = self.pending_provider_reloads.write();
        let reason = reloads.get(agent).map_or_else(
            || removed.reload_reason.clone(),
            |previous| removed.reload_reason.clone().merge(&previous.reason),
        );
        reloads.insert(
            agent.to_string(),
            PendingProviderReload {
                provisional_meta_activation: false,
                session_id: room.to_string(),
                agent_id: agent.to_string(),
                reason: reason.clone(),
            },
        );
        drop(reloads);
        crate::logging::info_with_fields(
            "daemon.provider",
            "downgraded settled turn catalog continuation to idle-only provider reload",
            serde_json::json!({
                "session_id": room,
                "agent_id": agent,
                "prompt_id": prompt_id,
            }),
        );
        Some(reason)
    }

    /// A Working turn whose end did not reach the ledger. A recorded
    /// successful end also commits an accepted yield when the turn has no answer.
    pub fn settle_answered_unsettled_turn(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        let Some(run) = task.provider_run_id.as_deref() else {
            return Ok(None);
        };
        // A leased task binds a projected run id; its history uses the worker's.
        let answer_run =
            super::agent_task_projection::task_answer_history_run(Some(run)).unwrap_or(run);
        let target = self.background_answer_target(task)?;
        let completed_yield = target.is_none()
            && task.wait.is_some()
            && self
                .operational_history_store
                .load_prompt_settlement_event(&task.room_id, &task.agent_id, &task.prompt_id)?
                .is_some_and(|event| {
                    event.provider_run_id.as_deref() == Some(answer_run)
                        && event
                            .metadata
                            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                            .and_then(serde_json::Value::as_str)
                            == Some(
                                crate::git_observer::CompletedTurnSettlementStatus::Completed
                                    .as_str(),
                            )
                });
        if target.is_none() && !completed_yield {
            let entries = self
                .operational_history_store
                .load_session_history_entries(&task.room_id, Some(&task.agent_id))?;
            if !Self::entries_answer_prompt(&entries, &task.prompt_id, answer_run) {
                return Ok(None);
            }
        }
        let prompt = crate::session::PromptQueueItem::new(
            task.prompt_id.clone(),
            "kernel-supervisor",
            &task.agent_id,
            "",
            crate::session::PromptStatus::Completed,
        );
        // A task that still holds a pending continuation settles to itself;
        // that is no settlement, and the sweep must end it instead.
        let cancelled = target
            .as_ref()
            .is_some_and(|(_, answer)| answer.state == ExecutionState::Cancelled);
        let settlement = self
            .settle_agent_task_answered_by(
                &task.room_id,
                &task.agent_id,
                &prompt,
                run,
                answer_run,
                cancelled,
            )?
            .filter(|(settled, _)| settled.revision != task.revision);
        if settlement.is_some() {
            if let Some((receipt, answer)) = target {
                let outcome = self.background_answer_outcome(receipt, &answer);
                // Both live release and restart supervision publish this same durable outcome.
                self.operational_history_store.record_prompt_settlement(
                    self.config_projection
                        .snapshot()
                        .user_config
                        .history
                        .archive
                        .mode
                        == crate::config::HistoryArchiveMode::External,
                    &task.room_id,
                    &task.agent_id,
                    &task.prompt_id,
                    Some(run),
                    crate::session::unix_epoch_ms(),
                    outcome.settlement_status().as_str(),
                    Some(&outcome),
                );
            }
        }
        Ok(settlement)
    }

    pub fn settle_agent_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: &str,
        cancelled: bool,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        self.settle_agent_task_answered_by(room, agent, prompt, run, run, cancelled)
    }
    /// `answer_run` names the run in the turn's public history; for a leased
    /// turn that is the worker run the projection records (A10).
    /// The owner's Stop ended this prompt without a terminal provider event:
    /// its task ends Cancelled now, not when the supervisor finds it idle.
    pub fn settle_stopped_agent_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: &str,
    ) -> Option<(AgentTaskExecution, bool)> {
        self.settle_agent_task(room, agent, prompt, run, true)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, room_id=%room, agent_id=%agent, prompt_id=%prompt.id(),
                    "MP-08/MP-10/MP-11 A02: stopped turn kept for the ledger sweep");
                None
            })
    }
    /// A turn that ended in a provider failure leaves its task for the owner,
    /// whatever partial output it produced.
    pub fn end_failed_agent_task(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: &str,
        outcome: &crate::provider::TurnOutcome,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        self.end_failed_agent_task_with_reason(room, agent, prompt, run, &outcome.notice())
    }

    /// Applies positive Antigravity steer claim receipts (`prompt_ids`):
    /// - Leased worker steers (`leased-steer:<home_steer_id>`) are recorded durably against
    ///   `(provider_run_id, backing_prompt_id)` so `LeasedRuntimeProjection` carries them home.
    /// - Local/home steers run `Operation::ClaimSteer`, marking them shown, settling rows that
    ///   settle on receipt, and updating any wait rows they resolved.
    pub fn apply_claimed_antigravity_steers_owned(
        &self,
        room: &str,
        agent: &str,
        provider_run_id: Option<&str>,
        backing_prompt_id: Option<&str>,
        prompt_ids: &[String],
    ) -> Vec<ledger::InboxEvent> {
        if prompt_ids.is_empty() {
            return Vec::new();
        }
        let mut leased_claimed = Vec::new();
        let mut local_claimed = Vec::new();
        for prompt_id in prompt_ids {
            if let Some(home_steer_id) = prompt_id.strip_prefix("leased-steer:") {
                if !home_steer_id.is_empty()
                    && !leased_claimed
                        .iter()
                        .any(|existing| existing == home_steer_id)
                {
                    leased_claimed.push(home_steer_id.to_string());
                }
            } else if !prompt_id.is_empty()
                && !local_claimed.iter().any(|existing| existing == prompt_id)
            {
                local_claimed.push(prompt_id.clone());
            }
        }
        let mut committed_prompt_ids = Vec::new();
        if !leased_claimed.is_empty() {
            let resolved_run_id = provider_run_id.map(str::to_string).or_else(|| {
                self.provider_store
                    .get_run_for_agent(room, agent)
                    .map(|run| run.id().to_string())
            });
            let resolved_prompt_id = backing_prompt_id.map(str::to_string).or_else(|| {
                self.session_store
                    .get_session(room)
                    .ok()
                    .and_then(|session| {
                        self.prompt_state_owner
                            .active_prompt_for_agent(&session, agent)
                    })
                    .map(|prompt| prompt.id().to_string())
            });
            if let (Some(run_id), Some(prompt_id)) = (resolved_run_id, resolved_prompt_id) {
                match self.durable_state_store.record_provider_claimed_steers(
                    &run_id,
                    &prompt_id,
                    &leased_claimed,
                ) {
                    Ok(()) => committed_prompt_ids.extend(
                        leased_claimed
                            .into_iter()
                            .map(|home_steer_id| format!("leased-steer:{home_steer_id}")),
                    ),
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.provider.antigravity",
                            "failed to record claimed leased Antigravity steers",
                            serde_json::json!({
                                "room_id": room,
                                "agent_id": agent,
                                "provider_run_id": run_id,
                                "backing_prompt_id": prompt_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            }
        }
        let mut newly_claimed = Vec::new();
        if !local_claimed.is_empty() {
            let waiting = self.waiting_tasks(room, agent);
            let now = crate::session::unix_epoch_ms();
            for prompt_id in local_claimed {
                match self
                    .durable_state_store
                    .agent_lifecycle(ledger::Operation::ClaimSteer {
                        room: room.to_string(),
                        agent: agent.to_string(),
                        prompt_id: prompt_id.clone(),
                        now,
                    }) {
                    Ok(ledger::Outcome::ClaimedSteers(events)) => {
                        committed_prompt_ids.push(prompt_id);
                        for event in events {
                            self.record_woken_waits(&waiting, &event);
                            newly_claimed.push(event);
                        }
                    }
                    Ok(_) => {
                        committed_prompt_ids.push(prompt_id);
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.provider.antigravity",
                            "failed to record claimed Antigravity steer",
                            serde_json::json!({
                                "room_id": room,
                                "agent_id": agent,
                                "prompt_id": prompt_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            }
        }
        if !committed_prompt_ids.is_empty() {
            let hook_dir = provider_run_id
                .and_then(crate::provider::antigravity_runtime::steer_hook_dir_for_run)
                .or_else(|| {
                    provider_run_id
                        .and_then(|run_id| self.provider_store.get_run(run_id).ok())
                        .or_else(|| self.provider_store.get_run_for_agent(room, agent))
                        .and_then(|run| {
                            run.process_environment()
                                .get(
                                    crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV,
                                )
                                .map(std::path::PathBuf::from)
                        })
                });
            if let Some(hook_dir) = hook_dir {
                crate::provider::antigravity_runtime::remove_claimed_steer_receipts(
                    &hook_dir,
                    &committed_prompt_ids,
                );
            }
        }
        newly_claimed
    }

    pub fn apply_claimed_antigravity_steers_for_run_owned(
        &self,
        room: &str,
        agent: &str,
        provider_run_id: Option<&str>,
        backing_prompt_id: Option<&str>,
    ) -> Vec<ledger::InboxEvent> {
        let resolved_run_id = provider_run_id.map(str::to_string).or_else(|| {
            self.provider_store
                .get_run_for_agent(room, agent)
                .map(|run| run.id().to_string())
        });
        let Some(run_id) = resolved_run_id else {
            return Vec::new();
        };
        let mut claimed = self.provider_store.take_antigravity_claimed_steers(&run_id);
        let hook_dir = crate::provider::antigravity_runtime::steer_hook_dir_for_run(&run_id)
            .or_else(|| {
                self.provider_store
                    .get_run(&run_id)
                    .ok()
                    .or_else(|| self.provider_store.get_run_for_agent(room, agent))
                    .and_then(|run| {
                        run.process_environment()
                            .get(
                                crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV,
                            )
                            .map(std::path::PathBuf::from)
                    })
            });
        if let Some(hook_dir) = hook_dir.as_deref() {
            for prompt_id in
                crate::provider::antigravity_runtime::read_claimed_steer_prompt_ids(hook_dir)
            {
                if !claimed.iter().any(|existing| existing == &prompt_id) {
                    claimed.push(prompt_id);
                }
            }
        }
        self.apply_claimed_antigravity_steers_owned(
            room,
            agent,
            Some(&run_id),
            backing_prompt_id,
            &claimed,
        )
    }

    pub fn end_failed_agent_task_with_reason(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: &str,
        reason: &str,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        self.apply_claimed_antigravity_steers_for_run_owned(
            room,
            agent,
            Some(run),
            Some(prompt.id()),
        );
        if !self.config_projection.snapshot().room_agent_tools {
            return Ok(None);
        }
        self.ensure_agent_task(room, agent, prompt, Some(run))?;
        let Some(task) = self
            .durable_state_store
            .agent_turn_task(room, agent, prompt.id())?
        else {
            return Ok(None);
        };
        let reason = crate::secret_redaction::redact_secrets(reason);
        Ok(
            ledger::end_failed_turn(&self.durable_state_store, &task, reason.into_owned())?
                .map(|ended| (ended, false)),
        )
    }
    /// Binds the loader turn's task to the continuation it was promised. An
    /// already prepared, blocked, waiting or finished task comes back unchanged.
    pub fn prepare_catalog_continuation(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
    ) -> Result<AgentTaskExecution, DaemonError> {
        match self
            .durable_state_store
            .agent_lifecycle(Operation::PrepareCatalogContinuation {
                room: room.into(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: run.into(),
                next_prompt: format!("task-catalog:{prompt}"),
                now: crate::session::unix_epoch_ms(),
            })? {
            Outcome::Task(task) => Ok(task),
            _ => Err(crate::durable_state::agent_lifecycle::error(
                "catalog continuation returned no task",
            )),
        }
    }
    /// The agent ended this loader turn because the kernel promised to refresh its tools and
    /// continue the request: the turn's task names that continuation from here on. `None` when
    /// the turn was promised none, or when the turn already produced a substantive visible answer.
    pub fn bind_owed_catalog_continuation(
        &self,
        room: &str,
        agent: &str,
        prompt: &str,
        run: &str,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        let armed = self
            .pending_mcp_continuations
            .write()
            .get(agent)
            .filter(|pending| {
                pending.session_id == room && pending.source_prompt_id.as_deref() == Some(prompt)
            })
            .map(|pending| {
                (
                    pending.armed_provider_tool_keys.clone(),
                    pending.armed_provider_output_chars,
                )
            });
        let Some((armed_provider_tool_keys, armed_provider_output_chars)) = armed else {
            return Ok(None);
        };
        // Row 1426: ONLY an explicit waiting-for-reload handoff may bind a replay
        // continuation. Any turn that produced a substantive post-loader answer OR ran
        // post-loader non-loader tools (even with empty/no final text) must settle
        // cleanly and downgrade to an idle-only provider reload for future turns.
        if self.source_prompt_completed_without_reload_handoff(
            room,
            agent,
            prompt,
            Some(run),
            &armed_provider_tool_keys,
            armed_provider_output_chars,
        ) {
            self.downgrade_mcp_continuation_to_idle_reload(room, agent, prompt);
            return Ok(None);
        }
        self.prepare_catalog_continuation(room, agent, prompt, run)
            .map(Some)
    }
    pub fn settle_agent_task_answered_by(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: &str,
        answer_run: &str,
        cancelled: bool,
    ) -> Result<Option<(AgentTaskExecution, bool)>, DaemonError> {
        self.apply_claimed_antigravity_steers_for_run_owned(
            room,
            agent,
            Some(run),
            Some(prompt.id()),
        );
        if !self.config_projection.snapshot().room_agent_tools
            || self.provider_run_projection.is_leased_provider_run(run)
        {
            return Ok(None);
        }
        self.ensure_agent_task(room, agent, prompt, Some(run))?;
        self.reconcile_workflow_delegation(room, agent, prompt)?;
        if prompt.prompt_origin() != crate::session::PromptOrigin::CompletionCheck {
            if cancelled {
                self.private_work_results
                    .discard(room, agent, prompt.id(), answer_run);
            } else {
                self.private_work_results
                    .seal_work(room, agent, prompt.id(), answer_run);
            }
        }
        if cancelled {
            self.downgrade_mcp_continuation_to_idle_reload(room, agent, prompt.id());
        } else if let Some(task) =
            self.bind_owed_catalog_continuation(room, agent, prompt.id(), run)?
        {
            let next_prompt = format!("task-catalog:{}", prompt.id());
            if task.state == ExecutionState::Blocked
                || (task.state == ExecutionState::Working
                    && task.pending_prompt_id.as_ref() == Some(&next_prompt))
            {
                return Ok(Some((task, false)));
            }
        }
        // The provider wakes the agent when its background call ends: the task is not finished.
        if !cancelled && self.holds_task_for_background_calls(room, agent, prompt.id(), run)? {
            return Ok(None);
        }
        let entries = self
            .operational_history_store
            .load_session_history_entries(room, Some(agent))?;
        // The answer of a native TUI turn is on the provider screen, not in the task projection.
        let referenced_answer = self
            .durable_state_store
            .agent_turn_task(room, agent, prompt.id())?
            .map(|task| self.background_answer_target(&task))
            .transpose()?
            .flatten()
            .is_some();
        let has_answer = referenced_answer
            || self.provider_run_projection.get(run).is_some_and(|run| {
                run.client_interface() == crate::provider::ProviderClientInterface::NativeTui
            })
            || Self::entries_answer_prompt(&entries, prompt.id(), answer_run);
        // Only a goal-check prompt evaluates a task; other turns do not read the agent's history.
        if !cancelled && ledger::goals::is_completion_check_prompt_id(prompt.id()) {
            if let Some(task) = self
                .durable_state_store
                .agent_tasks(Some(room), Some(agent))?
                .into_iter()
                .find(|t| ledger::goals::is_check(t, prompt.id()))
            {
                let mut result = self.take_private_assessment(room, agent, prompt.id(), answer_run);
                // A leased worker's output reaches the home as projected public history, never
                // through the local private-result capture; unprotected rooms read it from there.
                if result.is_empty()
                    && run.starts_with("leased:")
                    && !self.room_secret_observations.protects_bytes(room)
                {
                    result = super::agent_task_projection::leased_assessment_reply(
                        &entries,
                        prompt.id(),
                        answer_run,
                    );
                    self.trace_assessment_waiting_result(&task, prompt.id(), &result);
                }
                // What the owner already saw of the work turn; the receipt must not repeat it.
                let work_output = ledger::completion::evaluation(&task)
                    .map(|check| {
                        super::agent_task_projection::task_public_outputs(
                            &entries,
                            &check.work_prompt_id,
                            super::agent_task_projection::task_answer_history_run(
                                check.work_provider_run_id.as_deref(),
                            ),
                        )
                        .concat()
                    })
                    .unwrap_or_default();
                return match self
                    .durable_state_store
                    .agent_lifecycle(Operation::EvaluateGoal {
                        task: task.task_id,
                        prompt: prompt.id().into(),
                        result: result.clone(),
                        now: crate::session::unix_epoch_ms(),
                    })? {
                    Outcome::Settled { task, correction } => {
                        // Only a goal's receipt can say more than its last work turn did.
                        if task.state == ExecutionState::Done && task.goal.is_some() {
                            self.publish_check_answer(
                                room,
                                agent,
                                answer_run,
                                &result,
                                &work_output,
                            );
                        }
                        Ok(Some((task, correction)))
                    }
                    _ => unreachable!(),
                };
            }
        }
        if cancelled {
            crate::provider::antigravity_runtime::clear_handed_over_timers(run);
        } else {
            // Row 554: what would strand the agent gets a wake first; the turn end is never refused.
            let answer = super::agent_task_projection::task_public_outputs(
                &entries,
                prompt.id(),
                Some(answer_run),
            )
            .concat();
            self.arm_wakes_at_turn_end(room, agent, prompt.id(), run, &answer);
        }
        match self
            .durable_state_store
            .agent_lifecycle(Operation::Settle {
                room: room.into(),
                agent: agent.into(),
                prompt: prompt.id().into(),
                run: run.into(),
                has_answer,
                cancelled,
                now: crate::session::unix_epoch_ms(),
            })? {
            Outcome::Settled { task, correction } => Ok(Some((task, correction))),
            _ => unreachable!(),
        }
    }
}
static SWEEP_COMMIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl KernelRuntimeState {
    pub fn apply_claimed_antigravity_steers(
        &self,
        room: &str,
        agent: &str,
        provider_run_id: Option<&str>,
        backing_prompt_id: Option<&str>,
        prompt_ids: &[String],
    ) {
        let claimed = self.owned.apply_claimed_antigravity_steers_owned(
            room,
            agent,
            provider_run_id,
            backing_prompt_id,
            prompt_ids,
        );
        if !claimed.is_empty() {
            self.wake_delayed_message_senders(room, claimed.iter());
            self.publish_messages_read(room, agent);
        }
    }

    pub fn apply_claimed_antigravity_steers_for_run(
        &self,
        room: &str,
        agent: &str,
        provider_run_id: Option<&str>,
        backing_prompt_id: Option<&str>,
    ) {
        let claimed = self.owned.apply_claimed_antigravity_steers_for_run_owned(
            room,
            agent,
            provider_run_id,
            backing_prompt_id,
        );
        if !claimed.is_empty() {
            self.wake_delayed_message_senders(room, claimed.iter());
            self.publish_messages_read(room, agent);
        }
    }

    /// The provider run that speaks for `sender` is the current one: a stale credential sends nothing.
    pub fn require_message_authority(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        let (actor, origin_run) = self.room_provider_origin.as_ref().ok_or_else(|| {
            ledger::error("durable messages require authenticated provider origin")
        })?;
        // A10: a leased sender's origin is its current projected worker run.
        let leased_origin = sender.remote_execution().and_then(|remote| {
            remote.active_worker_provider_run_id.as_deref().map(|run| {
                crate::provider::projected_leased_provider_run_id(&remote.leased_agent_id, run)
            })
        });
        if actor != sender.id()
            || leased_origin.as_ref().map_or_else(
                || {
                    self.owned
                        .provider_store
                        .get_run_for_agent(session.id(), sender.id())
                        .is_none_or(|run| run.id() != origin_run)
                },
                |leased| leased != origin_run,
            )
        {
            return Err(ledger::error("stale provider message authority"));
        }
        Ok(())
    }
    pub fn withdraw_agent_reply_request(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        sequence: u64,
    ) -> Result<(), DaemonError> {
        self.require_message_authority(session, sender)?;
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::WithdrawReply {
                room: session.id().into(),
                agent: sender.id().into(),
                sequence,
                now: crate::session::unix_epoch_ms(),
            })?;
        self.publish_task_change(session.id());
        self.schedule_agent_lifecycle_sweep();
        Ok(())
    }
    pub async fn send_durable_agent_message(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        args: crate::transport::runtime_tools::SendAgentMessageArgs,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if args.message.trim().is_empty() && args.attachments.is_empty() {
            return Err(ledger::error("message is empty"));
        }
        let target_mode = parse_send_target_mode(&args)?;
        if let Some(key) = args.idempotency_key.as_deref() {
            if key.trim().is_empty() || key.len() > 128 {
                return Err(ledger::error("invalid message occurrence"));
            }
        }
        self.require_message_authority(session, sender)?;
        let current = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(session, sender.id());
        let current = match current {
            Some(current)
                if current.id() == args.origin_prompt_id
                    && current.status() == crate::session::PromptStatus::Running =>
            {
                current
            }
            other => {
                let refusal = sender_turn_refusal(match &other {
                    Some(current) if current.status() == crate::session::PromptStatus::Running => {
                        Some(current.id())
                    }
                    _ => None,
                });
                let tool_args = serde_json::json!({"origin_prompt_id": args.origin_prompt_id});
                self.log_refused_turn_tool(
                    session,
                    sender.id(),
                    None,
                    "send_agent_message",
                    &tool_args,
                    &refusal,
                );
                return Err(ledger::error(refusal));
            }
        };
        let peer_kernel = match args.kernel.as_deref() {
            Some(kernel) => self.resolve_peer_kernel(kernel).await?,
            None => None,
        };
        match target_mode {
            SendTargetMode::Single(agent_ref) => {
                if let Some(kernel) = peer_kernel.as_deref() {
                    let payload = self
                        .send_agent_message_to_kernel(
                            sender,
                            kernel,
                            args.room.as_deref(),
                            &agent_ref,
                            &args.message,
                            &args.attachments,
                            args.urgent,
                            args.reply_requested,
                            args.idempotency_key.clone(),
                        )
                        .await?;
                    return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                        ok: true,
                        payload,
                    });
                }
                let target =
                    self.resolve_message_target(session, sender, args.room.as_deref(), &agent_ref)?;
                let payload = self
                    .deliver_durable_agent_message_to_target(
                        session,
                        sender,
                        current.id(),
                        &target,
                        &args.message,
                        &args.attachments,
                        args.urgent,
                        args.reply_requested,
                        args.idempotency_key.clone(),
                    )
                    .await?;
                Ok(crate::transport::runtime_tools::RuntimeToolResult { ok: true, payload })
            }
            SendTargetMode::NamedList(refs) => {
                if let Some(kernel) = peer_kernel.as_deref() {
                    return self
                        .send_batch_agent_message_to_kernel(sender, kernel, &refs, &args)
                        .await;
                }
                self.send_batch_durable_named_list(session, sender, current.id(), &refs, &args)
                    .await
            }
            SendTargetMode::Scope(scope) => {
                self.send_batch_durable_scope(session, sender, current.id(), scope, &args)
                    .await
            }
        }
    }

    async fn send_batch_agent_message_to_kernel(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        refs: &[String],
        args: &crate::transport::runtime_tools::SendAgentMessageArgs,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        if args.room.as_deref().is_none() {
            return Err(ledger::error(
                "a message to another kernel names the agent's room there",
            ));
        }
        super::peer_agent_outbound::refuse_peer_attachments(&args.attachments)?;
        if args.reply_requested {
            return Err(crate::runtime::room_tool_admission::denied(
                "a reply to a message on another kernel is not supported yet: ask the agent there to message you back",
            ));
        }
        // Share one request_id across the batch: the receiving kernel scopes occurrence
        // uniqueness per (room_id, agent_id, source_id, occurrence_id), so distinct remote
        // agents each receive one message while alias/ref/ID duplicates of the same remote
        // agent collapse onto the same inbox row without double-delivering or double-steering.
        let batch_request_id = args
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        let mut seen_inputs = std::collections::HashSet::new();
        let mut seen_targets = std::collections::HashSet::new();
        let mut recipients = Vec::new();
        let mut delivered_count = 0usize;
        let mut failed_count = 0usize;
        for raw_ref in refs {
            let trimmed = raw_ref.trim();
            if trimmed.is_empty() {
                failed_count += 1;
                recipients.push(batch_recipient_failure(
                    None,
                    Some(raw_ref),
                    &ledger::error("agent reference must not be empty"),
                ));
                continue;
            }
            let normalized = trimmed.trim_start_matches('@').to_ascii_lowercase();
            if !seen_inputs.insert(normalized) {
                continue;
            }
            match self
                .send_agent_message_to_kernel(
                    sender,
                    kernel,
                    args.room.as_deref(),
                    trimmed,
                    &args.message,
                    &args.attachments,
                    args.urgent,
                    args.reply_requested,
                    Some(batch_request_id.clone()),
                )
                .await
            {
                Ok(mut payload) => {
                    if let Some((resolved_room, resolved_agent)) = payload
                        .get("room")
                        .and_then(serde_json::Value::as_str)
                        .zip(payload.get("agent").and_then(serde_json::Value::as_str))
                        .map(|(room, agent)| (room.to_owned(), agent.to_owned()))
                    {
                        seen_inputs.insert(resolved_agent.to_ascii_lowercase());
                        if !seen_targets.insert((resolved_room, resolved_agent)) {
                            continue;
                        }
                    }
                    delivered_count += 1;
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("target".into(), raw_ref.clone().into());
                        obj.insert("ok".into(), true.into());
                    }
                    recipients.push(payload);
                }
                Err(error) => {
                    failed_count += 1;
                    recipients.push(batch_recipient_failure(None, Some(raw_ref), &error));
                }
            }
        }
        Ok(batch_message_tool_result(
            None,
            args.urgent,
            args.reply_requested,
            recipients,
            delivered_count,
            failed_count,
        ))
    }

    async fn send_batch_durable_named_list(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        current_prompt_id: &str,
        refs: &[String],
        args: &crate::transport::runtime_tools::SendAgentMessageArgs,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let mut seen_agents = std::collections::HashSet::new();
        let mut seen_unresolved = std::collections::HashSet::new();
        let mut recipients = Vec::new();
        let mut delivered_count = 0usize;
        let mut failed_count = 0usize;
        for raw_ref in refs {
            let trimmed = raw_ref.trim();
            if trimmed.is_empty() {
                failed_count += 1;
                recipients.push(batch_recipient_failure(
                    None,
                    Some(raw_ref),
                    &ledger::error("agent reference must not be empty"),
                ));
                continue;
            }
            let target =
                match self.resolve_message_target(session, sender, args.room.as_deref(), trimmed) {
                    Ok(target) => target,
                    Err(error) => {
                        let normalized = trimmed.trim_start_matches('@').to_ascii_lowercase();
                        if !seen_unresolved.insert(normalized) {
                            continue;
                        }
                        failed_count += 1;
                        recipients.push(batch_recipient_failure(None, Some(raw_ref), &error));
                        continue;
                    }
                };
            if !seen_agents.insert((target.session_id().to_owned(), target.id().to_owned())) {
                continue;
            }
            let per_target_key =
                batch_recipient_idempotency_key(args.idempotency_key.as_deref(), target.id());
            match self
                .deliver_durable_agent_message_to_target(
                    session,
                    sender,
                    current_prompt_id,
                    &target,
                    &args.message,
                    &args.attachments,
                    args.urgent,
                    args.reply_requested,
                    per_target_key,
                )
                .await
            {
                Ok(receipt) => {
                    delivered_count += 1;
                    recipients.push(batch_recipient_success(&target, Some(raw_ref), receipt));
                }
                Err(error) => {
                    failed_count += 1;
                    recipients.push(batch_recipient_failure(
                        Some(&target),
                        Some(raw_ref),
                        &error,
                    ));
                }
            }
        }
        Ok(batch_message_tool_result(
            None,
            args.urgent,
            args.reply_requested,
            recipients,
            delivered_count,
            failed_count,
        ))
    }

    async fn send_batch_durable_scope(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        current_prompt_id: &str,
        scope: crate::transport::runtime_tools::SendAgentMessageScope,
        args: &crate::transport::runtime_tools::SendAgentMessageArgs,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let targets =
            self.resolve_scoped_message_targets(session, sender, scope, args.room.as_deref())?;
        let mut recipients = Vec::with_capacity(targets.len());
        let mut delivered_count = 0usize;
        let mut failed_count = 0usize;
        for target in &targets {
            let per_target_key =
                batch_recipient_idempotency_key(args.idempotency_key.as_deref(), target.id());
            match self
                .deliver_durable_agent_message_to_target(
                    session,
                    sender,
                    current_prompt_id,
                    target,
                    &args.message,
                    &args.attachments,
                    args.urgent,
                    args.reply_requested,
                    per_target_key,
                )
                .await
            {
                Ok(receipt) => {
                    delivered_count += 1;
                    recipients.push(batch_recipient_success(target, None, receipt));
                }
                Err(error) => {
                    failed_count += 1;
                    recipients.push(batch_recipient_failure(Some(target), None, &error));
                }
            }
        }
        Ok(batch_message_tool_result(
            Some(scope),
            args.urgent,
            args.reply_requested,
            recipients,
            delivered_count,
            failed_count,
        ))
    }

    pub fn resolve_scoped_message_targets(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        scope: crate::transport::runtime_tools::SendAgentMessageScope,
        room: Option<&str>,
    ) -> Result<Vec<crate::agent::AgentInstance>, DaemonError> {
        use crate::transport::runtime_tools::{
            SendAgentMessageScope, SEND_AGENT_MESSAGE_MAX_RECIPIENTS,
        };
        let targets = match scope {
            SendAgentMessageScope::Descendants => {
                let room_filter = match room.map(str::trim).filter(|room| !room.is_empty()) {
                    Some(room) => {
                        Some(self.resolve_message_scope_room(session, sender, Some(room))?)
                    }
                    None => None,
                };
                let is_guest = self.drives_as_room_guest(session, sender);
                self.descendants_depth_first(sender.id())
                    .into_iter()
                    .filter(|agent| {
                        agent.id() != sender.id()
                            && !agent.archived()
                            && (!is_guest || agent.session_id() == session.id())
                            && room_filter
                                .as_deref()
                                .is_none_or(|room_id| agent.session_id() == room_id)
                    })
                    .collect::<Vec<_>>()
            }
            SendAgentMessageScope::Room => {
                let target_room = self.resolve_message_scope_room(session, sender, room)?;
                let mut agents = self
                    .session_agents(&target_room)
                    .into_iter()
                    .filter(|agent| agent.id() != sender.id() && !agent.archived())
                    .collect::<Vec<_>>();
                agents.sort_by(|left, right| {
                    (left.created_at_ms(), left.id()).cmp(&(right.created_at_ms(), right.id()))
                });
                agents
            }
        };
        if targets.len() > SEND_AGENT_MESSAGE_MAX_RECIPIENTS {
            return Err(ledger::error(format!(
                "scope `{}` matches {} recipients, exceeding the limit of {SEND_AGENT_MESSAGE_MAX_RECIPIENTS}",
                scope.as_str(),
                targets.len()
            )));
        }
        Ok(targets)
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_durable_agent_message_to_target(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        current_prompt_id: &str,
        target: &crate::agent::AgentInstance,
        message: &str,
        attachments: &[crate::session::PromptAttachment],
        urgent: bool,
        reply_requested: bool,
        idempotency_key: Option<String>,
    ) -> Result<serde_json::Value, DaemonError> {
        let target_room = target.session_id();
        if target.archived() {
            return Err(crate::runtime::room_tool_admission::denied(
                "agent is unavailable in this room",
            ));
        }
        if sender.id() == target.id() {
            return Err(ledger::error("self-trigger message denied"));
        }
        if urgent {
            self.authorize_peer_control(sender, target, super::peer_rooms::PeerControl::Steer)?;
        }
        // Admission precedes resource lookup; another room reveals only its ordinary agents.
        // A key the sender chose names the message across turns, so it can promote the message by
        // sending it again; a key the kernel chose belongs to this turn.
        let named = idempotency_key.is_some();
        let id = idempotency_key.unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        if id.trim().is_empty() || id.len() > 128 {
            return Err(ledger::error("invalid message occurrence"));
        }
        let occurrence = if named {
            id.clone()
        } else {
            format!("{current_prompt_id}:{id}")
        };
        if let Some(first) = self
            .owned
            .durable_state_store
            .agent_inbox_occurrence(target_room, target.id(), &occurrence)?
            .into_iter()
            .find(|first| first.source_id == sender.id())
        {
            return Ok(self
                .answer_resent_agent_message(
                    &first,
                    urgent,
                    target.alias().unwrap_or(target.agent_ref()),
                )
                .await?
                .payload);
        }
        if let Err(error) = self
            .owned
            .ensure_agent_before_deadline(target_room, target.id())
        {
            if crate::error::is_agent_deadline_refusal(&error) {
                self.tell_parent_limit_ended(target_room, target.id()).await;
                self.show_deadline_status(target_room, target.id()).await;
            }
            return Err(error);
        }
        // Refuse here, while the sender can still react: a message the peer's account or model
        // cannot start would otherwise stay durable and pending behind the sender's goal.
        let waiting_for_usage = target.usage_limit_wait().is_some();
        if let Err(error) = if waiting_for_usage {
            Ok(())
        } else {
            match self
                .owned
                .admit_agent_account(target, None, "send agent message")
            {
                Ok(true) => Ok(()),
                Ok(false) => self.validate_unstarted_agent_model(target).await,
                Err(error) => Err(error),
            }
        } {
            // The refusal is definite: a delegate that cannot start never completes, so nothing
            // may keep the sender's turn waiting on it.
            self.owned.settle_failed_delegate_start(
                session.id(),
                target.id(),
                &error.to_string(),
            )?;
            self.record_sub_agent_prompt_admission_failure(
                target_room,
                target.id(),
                &format!("message-{occurrence}"),
                &error,
            );
            return Err(error);
        }
        let mut event = ledger::occurrence(
            target_room,
            target.id(),
            sender.id(),
            &occurrence,
            "message",
            serde_json::json!({"message":message,"sender_agent_id":sender.id(),"sender_room_id":session.id(),"sender_prompt_id":current_prompt_id,
                "cross_room_child": session.id() != target_room && target.parent_agent_id() == Some(sender.id()),
                "no_reply":!reply_requested,"attachments":attachments}),
        );
        if self.sends_for_a_guest(session, sender) {
            event.payload["for_a_guest"] = true.into();
        }
        event.urgent = urgent;
        event.reply_requested = reply_requested;
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: sender.owner_user_id().into(),
                room: session.id().into(),
                agent: sender.id().into(),
                prompt: current_prompt_id.into(),
                run: self
                    .owned
                    .provider_store
                    .get_run_for_agent(session.id(), sender.id())
                    .map(|r| r.id().into()),
                now: crate::session::unix_epoch_ms(),
            })?;
        let task = self
            .owned
            .durable_state_store
            .agent_turn_task(session.id(), sender.id(), current_prompt_id)?
            .ok_or_else(|| ledger::error("sender task unavailable"))?;
        let Outcome::Event(event) = self.owned.prompt_state_owner.while_agent_not_fenced(
            target.id(),
            "send agent message",
            || {
                self.owned
                    .durable_state_store
                    .agent_lifecycle(Operation::Send {
                        task: task.task_id,
                        prompt: current_prompt_id.into(),
                        event,
                    })
            },
        )?
        else {
            unreachable!()
        };
        if let Err(error) = self
            .owned
            .record_session_activity(session.id(), crate::session::unix_epoch_ms())
        {
            crate::logging::error_with_fields(
                "daemon.activity",
                "Could not persist session message activity",
                serde_json::json!({"session_id": session.id(), "error": error.to_string()}),
            );
        }
        self.owned.record_internal_notice_for_agent(
            target_room,
            None,
            Some(target.id()),
            self.owned
                .attachment_store
                .list_session_attachment_ids(target_room),
            format!(
                "Agent inbox: event {} from {} ({})",
                event.sequence,
                sender.agent_ref(),
                if urgent { "urgent" } else { "next turn" }
            ),
        );
        if waiting_for_usage && !(event.urgent && self.resume_for_urgent_message(target).await?) {
            if event.urgent {
                self.mark_delayed_urgent_delivery_notice(&event)?;
            }
            self.publish_task_change(target_room);
            let name = target.alias().unwrap_or(target.agent_ref());
            let (status, note) = if event.urgent {
                (
                    "undelivered",
                    format!(
                        "Message was not delivered: {name} is waiting for usage; this message stays pending for its next turn."
                    ),
                )
            } else {
                (
                    "queued",
                    "Waiting for usage; this message is queued for the agent's next turn.".into(),
                )
            };
            return Ok(
                serde_json::json!({"status":status,"message_id":event.sequence.to_string(),"sequence":event.sequence,"urgent":event.urgent,"reply_requested":event.reply_requested,"held":true,"note":note}),
            );
        }
        // Only an urgent message acts on its recipient's turn; any other waits for the next one.
        if !event.urgent {
            // Row 554: an idle recipient with nothing armed has no next turn coming: this message starts it.
            if self
                .held_for_stopped_agent_note(target_room, target.id(), event.sequence)?
                .is_none()
                && self
                    .owned
                    .release_queued_for_stranded(target_room, target.id())?
            {
                self.spawn_agent_inbox_delivery(
                    target_room.to_owned(),
                    target.id().to_owned(),
                    event.sequence,
                );
                self.publish_task_change(target_room);
                let name = target.alias().unwrap_or(target.agent_ref());
                return Ok(
                    serde_json::json!({"status":"starting","message_id":event.sequence.to_string(),"sequence":event.sequence,"urgent":false,"reply_requested":event.reply_requested,"note":super::agent_queued_messages::started_note(name)}),
                );
            }
            self.publish_task_change(target_room);
            let mut payload = serde_json::json!({"status":"queued","message_id":event.sequence.to_string(),"sequence":event.sequence,"urgent":false,"reply_requested":event.reply_requested,"note":super::agent_queued_messages::queued_note(target.alias().unwrap_or(target.agent_ref()))});
            if let Some(note) =
                self.held_for_stopped_agent_note(target_room, target.id(), event.sequence)?
            {
                payload["held"] = true.into();
                payload["note"] = note.into();
            }
            return Ok(payload);
        }
        let attempt = self.attempt_urgent_agent_message(&event).await;
        let mut payload = self.urgent_agent_message_receipt(&event, &attempt)?;
        if let Some(note) =
            self.held_for_stopped_agent_note(target_room, target.id(), event.sequence)?
        {
            payload["held"] = true.into();
            if payload["status"] != "undelivered" {
                payload["note"] = note.into();
            }
        }
        Ok(payload)
    }
    pub async fn attempt_urgent_agent_message(
        &self,
        event: &ledger::InboxEvent,
    ) -> super::agent_queued_messages::UrgentDeliveryAttempt {
        // A held receiver lane already tells us delivery cannot be confirmed yet.
        let lane_held = self
            .owned
            .provider_store
            .get_run_for_agent(&event.room_id, &event.agent_id)
            .is_some_and(|run| self.provider_runtime_lanes.try_acquire(run.id()).is_none());
        // Keep delivery independent of both the sender and its receipt deadline.
        let delivery = self.spawn_agent_inbox_delivery(
            event.room_id.clone(),
            event.agent_id.clone(),
            event.sequence,
        );
        if lane_held {
            return super::agent_queued_messages::UrgentDeliveryAttempt::InFlight;
        }
        match tokio::time::timeout(std::time::Duration::from_millis(750), delivery).await {
            Ok(Ok(Ok(outcome))) => {
                super::agent_queued_messages::UrgentDeliveryAttempt::from_inbox_outcome(outcome)
            }
            Ok(Ok(Err(error))) => {
                super::agent_queued_messages::UrgentDeliveryAttempt::Failed(error)
            }
            Ok(Err(_)) => super::agent_queued_messages::UrgentDeliveryAttempt::Failed(
                "delivery task ended before reporting a result".into(),
            ),
            Err(_) => super::agent_queued_messages::UrgentDeliveryAttempt::InFlight,
        }
    }

    /// The stored message belongs to the receiver now: its delivery runs on the kernel's own account,
    /// so a change to the sender (a new provider run, an archive) cannot fail a healthy receiver.
    pub fn spawn_agent_inbox_delivery(
        &self,
        room: String,
        agent: String,
        sequence: u64,
    ) -> tokio::task::JoinHandle<Result<super::agent_inbox_delivery::InboxDeliveryOutcome, String>>
    {
        let state = self.as_kernel();
        #[cfg(any(test, feature = "test-support"))]
        let delivery_guard = self.in_flight_inbox_deliveries.track();
        tokio::spawn(async move {
            #[cfg(any(test, feature = "test-support"))]
            let _delivery_guard = delivery_guard;
            match Box::pin(state.deliver_agent_inbox_with_outcome(&room, &agent)).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    let redacted =
                        crate::secret_redaction::redact_secrets(&error.to_string()).into_owned();
                    state.owned.record_internal_notice_for_agent(
                        &room,
                        None,
                        Some(&agent),
                        state
                            .owned
                            .attachment_store
                            .list_session_attachment_ids(&room),
                        format!("Event {sequence} is durable and pending: {redacted}"),
                    );
                    Err(redacted)
                }
            }
        })
    }
    /// A message or steer to an agent on another kernel lands there as a stamped inbox message.
    /// Nothing waits here for its answer: a reply comes back the same way, as a message.
    #[allow(clippy::too_many_arguments)]
    async fn send_agent_message_to_kernel(
        &self,
        sender: &crate::agent::AgentInstance,
        kernel: &str,
        room: Option<&str>,
        target_agent: &str,
        message: &str,
        attachments: &[crate::session::PromptAttachment],
        urgent: bool,
        reply_requested: bool,
        idempotency_key: Option<String>,
    ) -> Result<serde_json::Value, DaemonError> {
        let Some(room) = room else {
            return Err(ledger::error(
                "a message to another kernel names the agent's room there",
            ));
        };
        super::peer_agent_outbound::refuse_peer_attachments(attachments)?;
        let request_id =
            idempotency_key.unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        if request_id.trim().is_empty() || request_id.len() > 128 {
            return Err(ledger::error("invalid message occurrence"));
        }
        let (target, duplicate, delivery) = self
            .relay_peer_agent(
                sender,
                kernel,
                room,
                target_agent,
                super::peer_agent_outbound::PeerAgentCall::Message {
                    message: message.to_owned(),
                    urgent,
                    reply_requested,
                },
                request_id.clone(),
            )
            .await?;
        Ok(if urgent {
            let delivery = delivery.ok_or_else(|| {
                ledger::error("The receiving kernel did not report a message disposition.")
            })?;
            let mut payload = serde_json::json!({"status":delivery,"duplicate":duplicate,"message_id":format!("peer:{}:{}:{}:{request_id}", target.kernel_id, target.room_id, target.agent_id),"kernel":target.kernel_id,"room":target.room_id,"agent":target.agent_id,"urgent":true,"reply_requested":reply_requested});
            if delivery == crate::transport::relay_peer_agents::AgentMessageDelivery::Undelivered {
                payload["note"] = "Message was not delivered to the remote agent.".into();
            }
            payload
        } else {
            serde_json::json!({"status":if duplicate {"duplicate"} else {"queued"},"message_id":format!("peer:{}:{}:{}:{request_id}", target.kernel_id, target.room_id, target.agent_id),"kernel":target.kernel_id,"room":target.room_id,"agent":target.agent_id,"urgent":false,"reply_requested":reply_requested,"note":super::agent_queued_messages::queued_note(target_agent)})
        })
    }
    /// Claude native-bridge turns (native TUI and headless) end at the provider Stop event, which
    /// completes the prompt without the managed-provider settlement. Each output pass remembers
    /// the turn the run is on; once it is no longer the active prompt, settle its task at once, so
    /// the supervision sweep never finds a finished turn Working and ends it as interrupted.
    pub async fn settle_finished_native_bridge_turn(
        &self,
        session_id: &str,
        run: &crate::provider::RuntimeProviderRun,
    ) {
        let Some(agent_id) = run.agent_instance_id() else {
            return;
        };
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return;
        };
        let active = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent_id);
        let finished = {
            let mut turns = self
                .owned
                .native_bridge_turns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let previous = turns
                .get(run.id())
                .filter(|turn| active.as_ref().is_none_or(|a| a.id() != turn.id()))
                .cloned();
            match &active {
                Some(active) => {
                    turns.insert(run.id().to_string(), active.clone());
                }
                None => {
                    turns.remove(run.id());
                }
            }
            previous
        };
        let Some(turn) = finished else {
            return;
        };
        let settled =
            match self
                .owned
                .settle_agent_task(session_id, agent_id, &turn, run.id(), false)
            {
                Ok(settlement) => {
                    self.finish_agent_task_settlement_outside_lanes(settlement, &turn)
                        .await
                }
                Err(error) => Err(error),
            };
        if let Err(error) = settled {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "native bridge task settlement retained for sweep",
                serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
            );
        }
    }
    /// Notices name the agent the way the owner does, never by task id.
    pub fn agent_notice_name(&self, agent_id: &str) -> String {
        self.owned
            .agent_store
            .get_agent(agent_id)
            .map(|agent| agent.alias().unwrap_or(agent.agent_ref()).to_string())
            .unwrap_or_else(|_| "Agent".into())
    }
    /// Cancels the owned work of a task an acknowledged Stop settled.
    pub async fn finish_stopped_agent_task(
        &self,
        settlement: (AgentTaskExecution, bool),
        prompt: &crate::session::PromptQueueItem,
    ) {
        if let Err(error) =
            Box::pin(self.finish_agent_task_settlement(Some(settlement), prompt)).await
        {
            tracing::warn!(%error, prompt_id=%prompt.id(),
                "MP-08/MP-10/MP-11 A02: stopped task resources kept for the ledger sweep");
        }
    }
    pub fn spawn_stopped_task_settlement(
        &self,
        settlement: (AgentTaskExecution, bool),
        prompt: crate::session::PromptQueueItem,
        guard: Option<super::agent_task_completion::TaskSettlementGuard>,
    ) {
        let guard = guard.or_else(|| self.hold_task_settlement(&settlement.0.task_id));
        let state = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            state.finish_stopped_agent_task(settlement, &prompt).await;
        });
    }
    /// Settles a turn's task for a caller that holds run lanes (an output pump, a
    /// workflow cancel). The owned work of a cancelled task takes every run lane in
    /// the Room, so a cancelled task finishes on the stopped-task path instead.
    pub async fn finish_agent_task_settlement_outside_lanes(
        &self,
        settlement: Option<(AgentTaskExecution, bool)>,
        source: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        self.finish_agent_task_settlement_outside_lanes_with_guard(settlement, source, None)
            .await
    }
    pub async fn finish_agent_task_settlement_outside_lanes_with_guard(
        &self,
        settlement: Option<(AgentTaskExecution, bool)>,
        source: &crate::session::PromptQueueItem,
        guard: Option<super::agent_task_completion::TaskSettlementGuard>,
    ) -> Result<(), DaemonError> {
        match settlement {
            Some(settlement) if settlement.0.state == ExecutionState::Cancelled => {
                self.spawn_stopped_task_settlement(settlement, source.clone(), guard);
                Ok(())
            }
            settlement => {
                let result = self.finish_agent_task_settlement(settlement, source).await;
                drop(guard);
                result
            }
        }
    }
    /// Settles a task held for background calls, now that they ended, the notification turn
    /// passed or the hold ran out. One that never answered finishes as a silent turn, or fails if
    /// the provider's program ended first.
    pub async fn release_held_task(&self, task: &AgentTaskExecution) -> Result<(), DaemonError> {
        self.release_held_task_after(task, None).await
    }
    /// `failure` is how the follow-up turn failed that releases the task. The run can still look
    /// alive then: its end is handled after the batch that reported it.
    pub async fn release_held_task_after(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<(), DaemonError> {
        let source = crate::session::PromptQueueItem::new(
            task.prompt_id.clone(),
            "kernel-supervisor",
            &task.agent_id,
            "",
            crate::session::PromptStatus::Completed,
        );
        let mut settlement = self.owned.settle_answered_unsettled_turn(task)?;
        if settlement.is_none() && self.owned.held_turn_answered_elsewhere(task)? {
            // The turn that took in the call's end still runs: its own end finishes this task.
            return Ok(());
        }
        if settlement.is_none() {
            let failed = failure
                .filter(|outcome| outcome.is_error())
                .and_then(|outcome| {
                    let held = self.owned.background_holds.get(&task.task_id)?;
                    Some((held, outcome.clone()))
                })
                .or_else(|| self.owned.held_task_of_ended_run(task));
            if let Some((held, outcome)) = failed {
                return self.fail_held_task(&task.task_id, held, &outcome).await;
            }
            // Row 1899: a task is held only after its turn ended in order. One that said nothing
            // finishes like any silent turn; without its hold the sweep takes it for interrupted.
            settlement = self.owned.settle_silent_held_turn(task, &source)?;
            self.owned.background_holds.release(&task.task_id);
        }
        self.finish_agent_task_settlement(settlement, &source).await
    }
    /// The provider's turn about an ended background call is the last part of the work of a child
    /// held for it: the parent hears of the finish now. A leased child's worker reports the turn's
    /// end to its home, which holds the task.
    pub async fn release_tasks_held_for_notification(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        // A worker holds no task: its home does, and hears of this turn's end as a completion.
        if self
            .owned
            .provider_run_projection
            .is_leased_provider_run(provider_run_id)
        {
            let now = crate::session::unix_epoch_ms();
            crate::logging::debug_with_fields(
                "daemon.agent_lifecycle",
                "a worker reports the end of the provider's own turn to its home",
                serde_json::json!({"session_id": session_id, "provider_run_id": provider_run_id}),
            );
            self.owned.record_assistant_message_completion(
                session_id,
                provider_run_id,
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(session_id),
                &format!(
                    "{}{provider_run_id}:{now}",
                    crate::transport::relay_peer::LEASED_NOTIFICATION_COMPLETION_PREFIX
                ),
                now,
            );
            return Ok(());
        }
        for task in
            self.owned
                .held_tasks_after_notification(session_id, agent_id, provider_run_id)?
        {
            Box::pin(self.release_held_task(&task)).await?;
        }
        Ok(())
    }
    /// Reports a worker's failed provider-started notification turn to its home so held tasks
    /// settle as failed instead of being released as done.
    pub fn report_leased_notification_failure(&self, session_id: &str, provider_run_id: &str) {
        let now = crate::session::unix_epoch_ms();
        crate::logging::debug_with_fields(
            "daemon.agent_lifecycle",
            "a worker reports failure of the provider's own turn to its home",
            serde_json::json!({"session_id": session_id, "provider_run_id": provider_run_id}),
        );
        self.owned.record_assistant_message_completion(
            session_id,
            provider_run_id,
            self.owned
                .attachment_store
                .list_session_attachment_ids(session_id),
            &format!(
                "{}{provider_run_id}:{now}",
                crate::transport::relay_peer::LEASED_NOTIFICATION_FAILED_COMPLETION_PREFIX
            ),
            now,
        );
    }
    pub async fn finish_agent_task_settlement(
        &self,
        settlement: Option<(AgentTaskExecution, bool)>,
        source: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        self.finish_failed_agent_task_settlement(settlement, source, None)
            .await
    }
    /// `failure` is why the turn behind a task that ends cancelled failed.
    /// A prompt steered into a running turn has no turn of its own: its task settles with the
    /// task of the turn it was steered into, and its answer is that turn's reply after the steer.
    /// Left Working, the sweep would find it without an executor and block it as interrupted.
    pub async fn settle_prompts_steered_into(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<(), DaemonError> {
        let Some(run) = task.provider_run_id.as_deref() else {
            return Ok(());
        };
        let store = &self.owned.durable_state_store;
        for prompt in store.prompts_steered_into(&task.room_id, &task.task_id)? {
            let Some(steered) = store.agent_turn_task(&task.room_id, &task.agent_id, &prompt)?
            else {
                continue;
            };
            if steered.task_id == task.task_id || steered.state != ExecutionState::Working {
                continue;
            }
            let source = crate::session::PromptQueueItem::new(
                prompt,
                "kernel-supervisor",
                &task.agent_id,
                "",
                crate::session::PromptStatus::Completed,
            );
            let target_failed_block = task.state == ExecutionState::Blocked
                && (failure.is_some_and(crate::provider::TurnOutcome::is_error)
                    || (failure.is_none()
                        && task.owner_action.is_none()
                        && !task.reason.is_empty()));
            let target_failed = (task.state == ExecutionState::Cancelled
                && !task.cancelled_on_purpose())
                || target_failed_block;
            let agent_cancelled = task.state == ExecutionState::Cancelled
                && task.recorded_cancel_initiator() == ledger::CancelInitiator::Agent;
            let settlement = if (task.state == ExecutionState::Cancelled
                && !task.stopped_by_owner()
                && !agent_cancelled)
                || target_failed_block
            {
                let reason = if task.reason.is_empty() {
                    failure
                        .map(crate::provider::TurnOutcome::notice)
                        .unwrap_or_default()
                } else {
                    task.reason.clone()
                };
                ledger::end_failed_turn(store, &steered, reason)?.map(|ended| (ended, false))
            } else {
                if agent_cancelled {
                    let _ = store.agent_lifecycle(Operation::NoteTurnCancel {
                        task: steered.task_id.clone(),
                        initiator: ledger::CancelInitiator::Agent,
                    });
                }
                self.owned.settle_agent_task(
                    &task.room_id,
                    &task.agent_id,
                    &source,
                    run,
                    task.state == ExecutionState::Cancelled,
                )?
            };
            crate::logging::info_with_fields(
                "runtime.agent_lifecycle",
                "a prompt steered into a turn settled with that turn",
                serde_json::json!({
                    "room_id": task.room_id, "agent_id": task.agent_id,
                    "task_id": steered.task_id, "steered_into_task_id": task.task_id,
                    "state": settlement.as_ref().map(|(settled, _)| &settled.state),
                }),
            );
            Box::pin(self.finish_failed_agent_task_settlement(
                settlement,
                &source,
                target_failed.then_some(failure).flatten(),
            ))
            .await?;
        }
        Ok(())
    }
    pub async fn finish_failed_agent_task_settlement(
        &self,
        settlement: Option<(AgentTaskExecution, bool)>,
        source: &crate::session::PromptQueueItem,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<(), DaemonError> {
        let Some((task, correction)) = settlement else {
            return Ok(());
        };
        let _settlement_guard = self.hold_task_settlement(&task.task_id);
        if task.state != ExecutionState::Working {
            self.owned.agent_wakes.task_settled(&task.task_id);
            Box::pin(self.settle_prompts_steered_into(&task, failure)).await?;
        }
        match task.state {
            // Row 2760: a normal Done turn leaves pending or late-steered decisions on the
            // assistant so they wake its next turn instead of jumping over it to the person.
            ExecutionState::Done => {
                self.owned.record_wait_started(&task);
                self.settle_done_turn_decisions(
                    &task.room_id,
                    &task.agent_id,
                    &task.task_id,
                    &task.prompt_id,
                )
                .await?;
            }
            // A cancelled or blocked agent cannot act on a decision: what it held moves up at once.
            ExecutionState::Cancelled | ExecutionState::Blocked => {
                self.move_decisions_up(&task.room_id, &task.agent_id, Some(&task.task_id))
                    .await?;
            }
            ExecutionState::Waiting => {
                self.owned.record_wait_started(&task);
                self.move_seen_decisions_up(&task.room_id, &task.agent_id, Some(&task.task_id))
                    .await?;
            }
            ExecutionState::Working => {}
        }
        self.retract_stale_task_owner_interactions(&task.room_id)
            .await;
        if matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled) {
            self.owned.withdraw_stale_agent_interactions();
        }
        self.reconcile_closed_interaction_wakes(&task.room_id, &task.agent_id);
        let changed = self.owned.task_settlement_changed(&task);
        if changed
            && task.state == ExecutionState::Blocked
            && self.owned.task_usage_wait(&task).is_none()
        {
            // Every card a task raises says, in the log, which task and why.
            crate::logging::warn_with_fields(
                "runtime.agent_lifecycle",
                "a task is blocked for its owner",
                serde_json::json!({
                    "room_id": task.room_id, "agent_id": task.agent_id, "task_id": task.task_id,
                    "prompt_id": task.prompt_id, "provider_run_id": task.provider_run_id,
                    "blocked_revision": task.blocked_revision,
                    "cause": crate::secret_redaction::redact_secrets(&task.reason),
                    "turn_failure": failure.map(crate::provider::TurnOutcome::notice),
                }),
            );
        }
        // A turn the kernel ended in failure, never a person's Stop, is told with its reason.
        let failed = failure
            .filter(|failure| failure.is_error() && task.state != ExecutionState::Working)
            .map(|failure| {
                (
                    failure,
                    self.failed_turn_reason(&task.agent_id, source, failure),
                )
            });
        if changed {
            let name = self.agent_notice_name(&task.agent_id);
            let message = self
                .owned
                .task_usage_wait(&task)
                .map(|wait| format!("{name}: {wait}."))
                .or_else(|| {
                    failed
                        .as_ref()
                        .map(|(_, reason)| format!("{name} stopped: {reason}"))
                })
                .unwrap_or_else(|| super::agent_task_projection::task_status_notice(&task, &name));
            self.owned.record_internal_notice_for_agent(
                &task.room_id,
                None,
                Some(&task.agent_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&task.room_id),
                message,
            );
        }
        let public_answer = self.owned.public_agent_task_answer_after(&task, failure)?;
        if task.state == ExecutionState::Cancelled {
            Box::pin(self.cancel_agent_task_resources_answering(
                &task,
                public_answer.clone(),
                failure,
            ))
            .await?;
        }
        let resources_unsettled = self.owned.agent_task_resources_unsettled(&task)?;
        // Row 777: a done turn that only left work running is over for its parent.
        let left_work = resources_unsettled && self.owned.finished_task_left_work(&task)?;
        let publishes_own = !correction
            && matches!(task.state, ExecutionState::Done | ExecutionState::Cancelled)
            && (!resources_unsettled || left_work);
        let mut turn_ended = !correction && task.state != ExecutionState::Working;
        if correction {
            // The turn continues in its correction or next goal prompt. Any unrelated wait that
            // finished here publishes before the continuation starts.
            self.publish_other_finished_tasks(&task).await?;
        }
        if correction {
            let mut text = self.owned.task_correction_text(&task)?;
            if let Some(goal) = self.owned.goal_continuation_context(&task)? {
                text.push('\n');
                text.push_str(&goal);
            }
            if let Err(e) = Box::pin(self.dispatch_task_continuation(
                &task,
                source.source_attachment_id(),
                text,
            ))
            .await
            {
                // Admission may already have advanced the durable turn to the continuation.
                let latest = self
                    .owned
                    .durable_state_store
                    .agent_task(&task.task_id)?
                    .unwrap_or_else(|| task.clone());
                let prompt = latest.prompt_id.clone();
                let safe_error =
                    crate::secret_redaction::redact_secrets(&e.to_string()).into_owned();
                let retry_prompt = task.pending_prompt_id.as_deref().filter(|pending| {
                    !ledger::goals::is_check(&latest, pending)
                        && !ledger::goals::is_completion_check_prompt_id(pending)
                });
                let retry = match retry_prompt {
                    Some(retry_prompt) => self
                        .owned
                        .try_schedule_goal_continuation_retry(&latest, retry_prompt, &safe_error)
                        .ok()
                        .flatten(),
                    None => None,
                };
                if let Some((retrying, delay_ms)) = retry {
                    self.publish_task_change(&latest.room_id);
                    self.spawn_goal_continuation_retry(
                        retrying,
                        source.source_attachment_id().to_string(),
                        delay_ms,
                    );
                } else {
                    self.owned.clear_goal_continuation_retries(&task.task_id);
                    self.owned.durable_state_store.agent_lifecycle(Operation::Block{task:task.task_id.clone(),prompt,reason:format!("Correction delivery failed or uncertain: {safe_error}; reconcile before owner resume")})?;
                    // No continuation follows: the agent's turn ended here.
                    turn_ended = true;
                }
            } else {
                self.owned.clear_goal_continuation_retries(&task.task_id);
            }
        }
        if turn_ended {
            // The turn ended: every other finished task of its agent that waits on nothing
            // publishes now, not on a later sweep (row 816). A receipt turn can finish an older
            // wait: that exact task publishes with this turn's answer when this turn handled the
            // wait's newest outcome, and all of them before this turn's child_finished lets its
            // parent delete the agent.
            // A Room deleted while this turn ended leaves nothing of its agents to publish to.
            let session = self.owned.session_store.get_session(&task.room_id).ok();
            for retained in self
                .owned
                .durable_state_store
                .agent_unpublished_done_tasks(&task.room_id, &task.agent_id)?
                .into_iter()
                .filter(|retained| retained.task_id != task.task_id)
            {
                let answered_here = publishes_own
                    && super::agent_task_completion::resolved_by_receipts(&retained)
                    && !self.owned.agent_task_resources_unsettled(&retained)?
                    && self
                        .owned
                        .durable_state_store
                        .agent_task_outcome_turn(&retained)?
                        .is_some_and(|prompt| prompt == task.prompt_id);
                if !answered_here {
                    if let Some(session) = &session {
                        self.publish_finished_task(&retained, session).await?;
                    }
                    continue;
                }
                let answer = if task.state == ExecutionState::Done {
                    public_answer.clone()
                } else {
                    self.owned.public_agent_task_answer(&retained)?
                };
                self.publish_agent_task_completion(&retained, None, answer)
                    .await?;
            }
        }
        if publishes_own {
            if left_work {
                self.tell_parent_of_finish(&task, failure, public_answer)
                    .await?;
            } else {
                self.publish_agent_task_completion(&task, failure, public_answer)
                    .await?;
            }
            if let Some(run) = task.provider_run_id.as_deref() {
                for (held_id, _) in
                    self.owned
                        .background_holds
                        .of_run(&task.room_id, &task.agent_id, run)
                {
                    let Some(held) = self.owned.durable_state_store.agent_task(&held_id)? else {
                        continue;
                    };
                    if self
                        .owned
                        .background_answer_target(&held)?
                        .is_some_and(|(_, answer)| answer.task_id == task.task_id)
                    {
                        Box::pin(self.release_held_task(&held)).await?;
                    }
                }
            }
        } else if turn_ended {
            // A correction only ends the turn when its dispatch failed.
            let success = !correction
                && task.state != ExecutionState::Cancelled
                && failure.is_none_or(|outcome| !outcome.is_error());
            self.report_peer_turn_end(&task, success, public_answer)?;
        }
        // A turn that leaves armed work is waiting. Ending that wait later must not resurrect
        // its output as a completion; a subsequent turn will record its own unread output.
        if self
            .owned
            .session_snapshot_without_projection_update(&task.room_id)?
            .agent_is_waiting(&task.agent_id)
        {
            self.owned
                .session_store
                .clear_agent_unread_output(&task.room_id, &task.agent_id)?;
        }
        // A followed agent's end is owed to its followers on other kernels now.
        self.spawn_peer_agent_outcome_delivery();
        // A task the usage limit leaves blocked is not finished, and the stop has its own status:
        // without this the agent above would hear nothing until something else ends the task.
        if changed && self.owned.fresh_usage_stop(&task).is_some() {
            // A parent that cannot start now must not cut short this agent's own settlement: the
            // stored notice is delivered by the sweep.
            if let Err(error) = Box::pin(self.announce_blocked_task(&task)).await {
                tracing::warn!(%error, agent_id=%task.agent_id,
                    "child_blocked not delivered yet; the sweep delivers it");
            }
        }
        if let Some((failure, reason)) = &failed {
            Box::pin(self.tell_failed_turn(&task, source, failure, reason, changed)).await?;
        } else if !correction
            && matches!(task.state, ExecutionState::Done | ExecutionState::Waiting)
            && failure.is_none_or(|outcome| !outcome.is_error())
        {
            self.retract_failed_turn_notices(
                &task.room_id,
                &task.agent_id,
                &task.prompt_id,
                source,
            )?;
        }
        // A retried settlement changed nothing: the sweep that found it would
        // find it again, so waking it here would spin.
        if changed {
            self.schedule_agent_lifecycle_sweep();
        }
        Ok(())
    }
    /// A task that needs its owner or stopped is said in a notice; any other change only refreshes the projection,
    /// so a client redraws the task's state without a status line about it.
    pub fn record_task_transition_notices(
        &self,
        tasks: impl IntoIterator<Item = AgentTaskExecution>,
    ) {
        // A task that changed state may have ended a wait: only a snapshot takes that out of the
        // published Room. Refresh task rooms before distinct parent rooms so a parent reading a
        // cross-room child's cached projection never observes stale child tasks.
        let mut task_rooms = BTreeSet::new();
        let mut parent_rooms = BTreeSet::new();
        for task in tasks {
            task_rooms.insert(task.room_id.clone());
            if let Ok(agent) = self.owned.agent_store.get_agent(&task.agent_id) {
                if let Some(parent_id) = agent.parent_agent_id() {
                    if let Ok(parent) = self.owned.agent_store.get_agent(parent_id) {
                        if parent.session_id() != task.room_id {
                            parent_rooms.insert(parent.session_id().to_owned());
                        }
                    }
                }
            }
            let notice = match task.state {
                ExecutionState::Blocked => self
                    .owned
                    .task_usage_wait(&task)
                    .map(|wait| format!("{}: {wait}.", self.agent_notice_name(&task.agent_id)))
                    .unwrap_or_else(|| {
                        format!(
                            "{}: Needs your help. {}",
                            self.agent_notice_name(&task.agent_id),
                            task.reason
                        )
                    }),
                ExecutionState::Cancelled => format!(
                    "{}: Stopped. Its provider turn ended without an answer.",
                    self.agent_notice_name(&task.agent_id)
                ),
                ExecutionState::Done => {
                    if matches!(
                        task.reason.as_str(),
                        ledger::EXPIRED_WAIT_DEADLINE_REASON
                            | ledger::EXPIRED_WAIT_DEADLINE_AND_WATCH_GONE_REASON
                    ) {
                        self.owned.record_wait_ended(&task, "deadline_reached");
                    } else if task.reason == ledger::EXPIRED_WAIT_WATCH_GONE_REASON {
                        self.owned.record_wait_ended(&task, "source_lost");
                    }
                    continue;
                }
                _ => continue,
            };
            self.owned.record_internal_notice_for_agent(
                &task.room_id,
                None,
                Some(&task.agent_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&task.room_id),
                notice,
            );
        }
        for room in &task_rooms {
            let _ = self.owned.session_snapshot(room);
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(room);
        }
        for room in &parent_rooms {
            let _ = self.owned.session_snapshot(room);
            self.owned
                .terminal_stream
                .notify_terminal_projection_change(room);
        }
    }
    pub fn schedule_agent_lifecycle_sweep(&self) {
        // Output settlement may hold one or every provider lane. Dispatch
        // completion wakes after it returns so a recipient cannot reacquire
        // a lane held by this same call stack.
        let Some(mut run) = self.lifecycle_sweeps.ask() else {
            return;
        };
        let state = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(error) = state.sweep_agent_lifecycle().await {
                    tracing::warn!(error=%crate::secret_redaction::redact_secrets(&error.to_string()),
                        "MP-08/MP-09/MP-10/MP-11 A02: completion sweep retained for periodic reconciliation");
                }
                if !run.asked_again() {
                    break;
                }
            }
        });
    }
    pub async fn dispatch_task_continuation(
        &self,
        task: &AgentTaskExecution,
        attachment: &str,
        text: String,
    ) -> Result<(), DaemonError> {
        self.dispatch_task_continuation_with_context(task, attachment, text, None)
            .await
    }
    /// The continuation is the kernel's work for the task's owner, never the command that settled it.
    pub async fn dispatch_task_continuation_with_context(
        &self,
        task: &AgentTaskExecution,
        attachment: &str,
        text: String,
        hidden_system_context: Option<String>,
    ) -> Result<(), DaemonError> {
        self.as_kernel()
            .dispatch_kernel_task_continuation(task, attachment, text, hidden_system_context)
            .await
    }
    /// Submits again a continuation the task was admitted to (its `prompt_id`) whose prompt the
    /// Room never recorded: the kernel stopped between the two writes.
    pub async fn dispatch_admitted_task_continuation(
        &self,
        task: &AgentTaskExecution,
        attachment: &str,
        text: String,
        hidden_system_context: Option<String>,
    ) -> Result<(), DaemonError> {
        self.as_kernel()
            .submit_kernel_task_prompt(
                task,
                task.prompt_id.clone(),
                attachment,
                text,
                hidden_system_context,
            )
            .await
    }
    /// A continuation that never starts leaves no other trace: this records what
    /// it queues behind (the agent's prompt queue, a turn still running, a
    /// deferred provider reload or MCP continuation) for diagnosing a stall.
    fn log_task_continuation_decision(&self, task: &AgentTaskExecution) {
        let (queued_prompts, turn_active) = self
            .owned
            .session_store
            .get_session(&task.room_id)
            .map_or((0, false), |session| {
                (
                    self.owned
                        .prompt_state_owner
                        .queued_prompt_count_for_agent(&session, &task.agent_id),
                    self.owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, &task.agent_id)
                        .is_some(),
                )
            });
        let reload_pending = self
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(&task.agent_id);
        let mcp_continuation_pending = self
            .owned
            .pending_mcp_continuations
            .write()
            .contains_key(&task.agent_id);
        crate::logging::info_with_fields(
            "daemon.agent_lifecycle",
            "task continuation queued",
            serde_json::json!({"task_id": task.task_id, "agent_id": task.agent_id,
                "queued_prompts": queued_prompts, "turn_active": turn_active,
                "reload_pending": reload_pending, "mcp_continuation_pending": mcp_continuation_pending}),
        );
    }
    async fn dispatch_kernel_task_continuation(
        &self,
        task: &AgentTaskExecution,
        attachment: &str,
        text: String,
        hidden_system_context: Option<String>,
    ) -> Result<(), DaemonError> {
        let id = task
            .pending_prompt_id
            .clone()
            .ok_or_else(|| ledger::error("missing durable continuation intent"))?;
        self.submit_kernel_task_prompt(task, id, attachment, text, hidden_system_context)
            .await
    }
    async fn submit_kernel_task_prompt(
        &self,
        task: &AgentTaskExecution,
        id: String,
        attachment: &str,
        text: String,
        hidden_system_context: Option<String>,
    ) -> Result<(), DaemonError> {
        if self.owned.agent_store.get_agent(&task.agent_id)?.archived() {
            return Ok(());
        }
        self.phone_hand_on(&[&task.task_id], &[&id])?;
        self.owned.device.spoken_turns().hand_on(&task.task_id, &id);
        let workflow = self.owned.agent_workflow_task_context(task)?;
        let workflow_attachment = workflow
            .as_ref()
            .map(|(run, _)| crate::scheduler::runtime::workflow_prompt_source_attachment_id(run));
        // The turn's client can be gone after a restart or detach; the kernel's
        // own agent attachment carries this kernel-originated turn instead.
        let attachment = if self
            .owned
            .ensure_attachment_in_session(&task.room_id, attachment)
            .is_ok()
        {
            attachment.to_string()
        } else {
            let agent = self.owned.agent_store.get_agent(&task.agent_id)?;
            self.ensure_agent_message_attachment(&task.room_id, &agent)?
        };
        let is_check = ledger::completion::evaluation(task)
            .is_some_and(|e| e.prompt_id == id && e.result.is_none());
        if let Some(lease) = is_check.then(|| self.check_lease(&task.agent_id)).flatten() {
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::BindGoalCheckLease {
                    task: task.task_id.clone(),
                    prompt: id.clone(),
                    lease,
                })?;
        }
        // The shared task hint supplies private assessment instructions and objective.
        let text = if is_check {
            "Check whether the original request is complete.".to_string()
        } else {
            text
        };
        let (text, hidden_system_context) = match workflow.as_ref() {
            Some((run, node)) => {
                let session = self.owned.session_store.get_session(&task.room_id)?;
                let refresh = |text: &str| {
                    crate::scheduler::prompt_injection::refresh_recovered_workflow_prompt(
                        &session, run, node, text,
                    )
                };
                (
                    refresh(&text),
                    hidden_system_context.map(|context| refresh(&context)),
                )
            }
            None => (text, hidden_system_context),
        };
        let prompt = crate::session::PromptQueueItem::new(
            id.clone(),
            workflow_attachment.as_deref().unwrap_or(&attachment),
            &task.agent_id,
            text,
            crate::session::PromptStatus::Queued,
        )
        .with_durable_operation(&id, format!("task:{}:{}", task.task_id, task.revision));
        let prompt = match hidden_system_context {
            Some(context) => prompt.with_hidden_system_context(context),
            None => prompt,
        };
        let prompt = match workflow {
            Some((run, node)) => prompt.with_workflow_context(run, node),
            None => prompt,
        };
        let mut prompt = if is_check {
            prompt.with_prompt_origin(crate::session::PromptOrigin::CompletionCheck)
        } else {
            prompt
        };
        if task.for_a_guest {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
        self.log_task_continuation_decision(task);
        let mut submission = self
            .submit_prepared_prompt_with_queue_policy(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: task.room_id.clone(),
                    prompt,
                    // Start an idle provider immediately; the shared owner
                    // still queues behind an actually running turn.
                    force_queue: false,
                    refresh_projection: true,
                },
                true,
            )
            .await?;
        self.arm_goal_check_deadline(task);
        if let Some(dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(())
    }
    pub async fn sweep_agent_lifecycle(&self) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        self.lifecycle_sweeps.record_run();
        let swept = self
            .sweep_agent_lifecycle_at(crate::session::unix_epoch_ms())
            .await;
        self.owned.agent_wakes.sweep_step.leave();
        swept
    }
    async fn sweep_agent_lifecycle_at(&self, now: u64) -> Result<(), DaemonError> {
        let step = &self.owned.agent_wakes.sweep_step;
        step.enter("provider stall notices");
        if let Err(error) = self.reconcile_provider_stalls(now).await {
            tracing::warn!(%error, "provider stall notices will be reconciled in the next pass");
        }
        step.enter("the agents of deleted addresses");
        if let Err(error) = Box::pin(self.end_agents_of_gone_triggers()).await {
            tracing::warn!(%error, "agents of deleted triggers' visitors are put away in the next pass");
        }
        step.enter("the lost-workspace check");
        Box::pin(self.end_turns_on_lost_workspace()).await;
        if !self.owned.config_projection.snapshot().room_agent_tools {
            return Ok(());
        }
        // Before any task is judged: a delivery the kernel can settle is not unresolved work.
        self.settle_interrupted_deliveries(now)?;
        if let Err(error) = self.offer_legacy_goal_adoption() {
            tracing::warn!(%error, "MP-08/MP-09/MP-10/MP-11 A12: legacy adoption offer unavailable; other goals continue");
        }
        step.enter("the wake dead-man check");
        // The check runs apart from the pass: a source or a store that does not answer degrades
        // wake delivery checks, reported once, and never holds this pass.
        self.spawn_wake_deadman_check(now);
        step.enter("peer follow settlement");
        if let Err(error) = self.settle_lost_peer_follows(now) {
            tracing::warn!(%error, "peer follows of gone agents retained for the next sweep");
        }
        // Cloud's kernel directory and the lost follows' inboxes are read in their own pass: a
        // Cloud that does not answer never holds this sweep.
        self.spawn_unpaired_peer_follow_settlement(now);
        if let Err(error) = self.drop_unknown_peer_follows(now) {
            tracing::warn!(%error, "peer follows of unanswered spawns retained for the next sweep");
        }
        // Outcomes another kernel did not take yet go out in their own pass: a kernel that does
        // not answer never holds this sweep.
        self.spawn_peer_agent_outcome_delivery();
        // Recover replies orphaned before this version, even when delivery already ended.
        for (room, agent) in self
            .owned
            .durable_state_store
            .agent_unsettled_reply_recipients()?
        {
            match self.owned.agent_store.get_agent(&agent) {
                Err(DaemonError::AgentNotFound { .. }) => {
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::RetireWakes {
                            room,
                            agent: Some(agent),
                            now,
                            deadline: false,
                        })?;
                }
                Ok(recipient) if recipient.archived() => {
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::RetireWakes {
                            room,
                            agent: Some(agent),
                            now,
                            deadline: false,
                        })?;
                }
                Ok(recipient)
                    if recipient.state() == crate::agent::AgentState::Error
                        && !self.owned.agent_has_open_reply_task(&room, &agent) =>
                {
                    self.owned
                        .durable_state_store
                        .agent_lifecycle(Operation::DelegateUnavailable {
                        room,
                        agent,
                        reason:
                            crate::durable_state::agent_lifecycle::DelegateGoneReason::SourceLost,
                        now,
                    })?;
                }
                Err(error) => return Err(error),
                _ => {}
            }
        }
        let tasks = self.owned.durable_state_store.agent_tasks_to_sweep()?;
        step.enter("leased worker probes");
        Box::pin(self.check_leased_task_connections(&tasks, now)).await?;
        step.enter("worker stop obligations");
        self.discharge_worker_stop_obligations(now).await?;
        let now = crate::session::unix_epoch_ms();
        let mut blocked = Vec::new();
        let mut patience = super::task_work_flight::SWEEP_PATIENCE;
        let mut tasks = self.owned.durable_state_store.agent_tasks_to_sweep()?;
        // Live work first: the task with the freshest progress is the newest turn's, and a
        // restored backlog (20A7 11-27: 2466 old tasks of 612 agents) never asks before it.
        tasks.sort_by_key(|task| std::cmp::Reverse(task.last_progress_at_ms));
        // A pass that always restarts at the newest task starves the oldest under sustained
        // arrivals (review, 11-28), so the last wait of the budget is reserved for a walk
        // from the oldest end: a finished task that still owes its outcome is reconciled
        // even while newer work keeps arriving.
        let mut asked = std::collections::BTreeSet::new();
        for task in &tasks {
            // Do not mark a task as offered until this walk can actually ask it:
            // the oldest walk must still reach the task at the cutoff.
            if patience <= super::task_work_flight::SWEEP_OLDEST_RESERVE {
                break;
            }
            let monitor = &self.owned.agent_wakes;
            if monitor.task_ask_held(&task.task_id, now) || !asked.insert(task.task_id.clone()) {
                continue;
            }
            step.enter(format!("task {} of agent {}", task.task_id, task.agent_id));
            let key = format!("sweep-task:{}", task.task_id);
            let (task_id, agent_id) = (task.task_id.clone(), task.agent_id.clone());
            // The settlement runs apart from the pass: it takes its own copy of the task,
            // not a borrow of this pass's list.
            let owned = task.clone();
            // Completion and timeout publish the backoff under the same lock:
            // a detached success cannot be followed by a stale timeout write.
            let completed = Arc::new(std::sync::Mutex::new(false));
            let finished = Arc::clone(&completed);
            let completed_task = task_id.clone();
            match self
                .sweep_task_within(key, &mut patience, move |state| async move {
                    let result = state.sweep_task(owned, now).await;
                    if result.is_ok() {
                        let mut completed = finished
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        state.owned.agent_wakes.task_settled(&completed_task);
                        *completed = true;
                    }
                    result
                })
                .await
            {
                super::task_work_flight::TaskStep::Done(Err(error)) => return Err(error),
                super::task_work_flight::TaskStep::Done(Ok(ended)) => {
                    monitor.task_settled(&task_id);
                    blocked.extend(ended);
                }
                super::task_work_flight::TaskStep::Busy => {}
                super::task_work_flight::TaskStep::TimedOut => {
                    let completed = completed
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if *completed {
                        continue;
                    }
                    let backoff = monitor.task_did_not_settle(&task_id, now);
                    crate::logging::warn_with_fields(
                        "runtime.agent_lifecycle",
                        "supervision sweep moved on from a task that did not settle in time; it is not asked again until its backoff expires",
                        serde_json::json!({"task_id": task_id, "agent_id": agent_id,
                            "step": step.current().map(|(name, _)| name),
                            "ask_backoff_s": backoff / 1000}),
                    );
                }
            }
        }
        // The oldest walk: the reserved budget reaches the tasks the newest walk never
        // offered a place to, oldest first, until the pass's patience is spent.
        for task in tasks.iter().rev() {
            if patience.is_zero() {
                break;
            }
            let monitor = &self.owned.agent_wakes;
            if monitor.task_ask_held(&task.task_id, now) || !asked.insert(task.task_id.clone()) {
                continue;
            }
            step.enter(format!("task {} of agent {}", task.task_id, task.agent_id));
            let key = format!("sweep-task:{}", task.task_id);
            let (task_id, agent_id) = (task.task_id.clone(), task.agent_id.clone());
            // The settlement runs apart from the pass: it takes its own copy of the task,
            // not a borrow of this pass's list.
            let owned = task.clone();
            // Completion and timeout publish the backoff under the same lock:
            // a detached success cannot be followed by a stale timeout write.
            let completed = Arc::new(std::sync::Mutex::new(false));
            let finished = Arc::clone(&completed);
            let completed_task = task_id.clone();
            match self
                .sweep_task_within(key, &mut patience, move |state| async move {
                    let result = state.sweep_task(owned, now).await;
                    if result.is_ok() {
                        let mut completed = finished
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        state.owned.agent_wakes.task_settled(&completed_task);
                        *completed = true;
                    }
                    result
                })
                .await
            {
                super::task_work_flight::TaskStep::Done(Err(error)) => return Err(error),
                super::task_work_flight::TaskStep::Done(Ok(ended)) => {
                    monitor.task_settled(&task_id);
                    blocked.extend(ended);
                }
                super::task_work_flight::TaskStep::Busy => {}
                super::task_work_flight::TaskStep::TimedOut => {
                    let completed = completed
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if *completed {
                        continue;
                    }
                    let backoff = monitor.task_did_not_settle(&task_id, now);
                    crate::logging::warn_with_fields(
                        "runtime.agent_lifecycle",
                        "supervision sweep moved on from a task that did not settle in time; it is not asked again until its backoff expires",
                        serde_json::json!({"task_id": task_id, "agent_id": agent_id,
                            "step": step.current().map(|(name, _)| name),
                            "ask_backoff_s": backoff / 1000}),
                    );
                }
            }
        }
        // Include taskless recipients: their active user/provider turn must
        // not consume the idle-refusal budget or suppress later urgent steering.
        let mut busy_recipients = Vec::new();
        let mut vault_wait_recipients = Vec::new();
        let mut held_work = Vec::new();
        step.enter("the ledger commit");
        for (room, agent) in self
            .owned
            .durable_state_store
            .agent_pending_inbox_recipients()?
        {
            if let Some(work) = self.owned.sudo_work_task(&room, &agent) {
                held_work.push((room.clone(), agent.clone(), work));
            }
            if let Ok(session) = self.owned.session_store.get_session(&room) {
                if self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent)
                    .is_some()
                {
                    busy_recipients.push((room.clone(), agent.clone()));
                }
                if self.agent_inbox_waits_for_vault(&room, &agent) {
                    vault_wait_recipients.push((room, agent));
                }
            }
        }
        // amsudo r1: this sweep awaited wake sources and relay round trips since
        // `now` was read; a newer sweep may have committed meanwhile. Commit with
        // the current clock, one sweep at a time, so an old `now` never reads as
        // a clock rollback that wakes every waiting task early.
        let swept = {
            let _commit = SWEEP_COMMIT.lock().unwrap_or_else(|e| e.into_inner());
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::Sweep {
                    now: crate::session::unix_epoch_ms(),
                    busy_recipients,
                    vault_wait_recipients,
                    held_work,
                })?
        };
        let Outcome::Swept(changed) = swept else {
            unreachable!()
        };
        self.record_task_transition_notices(blocked.into_iter().chain(changed));
        self.move_unanswerable_decisions_up().await;
        let tasks = self.owned.durable_state_store.agent_tasks_to_sweep()?;
        self.owned
            .human_control_task_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, revision| {
                tasks.iter().any(|task| {
                    task.task_id == *id
                        && task.state == ExecutionState::Blocked
                        && task.blocked_revision == *revision
                        && !task.goal.as_ref().is_some_and(|goal| goal.paused)
                })
            });
        for task in tasks {
            if task.state != ExecutionState::Blocked {
                continue;
            }
            // Recovery retains unavailable Rooms; their tasks must not halt live supervision.
            let Ok(session) = self.owned.session_store.get_session(&task.room_id) else {
                continue;
            };
            let session_live = session.status() != crate::session::SessionStatus::Ended;
            let agent = self.owned.agent_store.get_agent(&task.agent_id).ok();
            let usage_limit_stopped = agent.as_ref().is_some_and(|agent| {
                agent
                    .usage_limit_stop()
                    .is_some_and(|stop| stop.prompt_id == task.prompt_id)
            });
            let agent_ended = !session_live
                || self
                    .owned
                    .durable_state_store
                    .agent_deletion_recorded(&task.agent_id)
                    .unwrap_or(false)
                || (agent.as_ref().is_some_and(|agent| agent.archived()) && !usage_limit_stopped);
            if agent_ended {
                // An ended Room or deleted/archived agent cannot answer its blocked questions;
                // retire its stale wakes/tasks so existing rows clear on their own.
                self.owned
                    .cancel_owned_agent_wakes(&task.room_id, Some(&task.agent_id));
                if session_live {
                    self.retract_stale_task_owner_interactions(&task.room_id)
                        .await;
                }
                continue;
            }
            step.enter(format!("the owner decision of task {}", task.task_id));
            if self
                .ensure_task_owner_interaction(task.clone())
                .await
                .is_err()
            {
                tracing::warn!(room_id=%task.room_id, agent_id=%task.agent_id, "MP-08/MP-09/MP-10/MP-11 A02: owner projection unavailable; other recipients continue");
            }
        }
        // A decision whose task finished is withdrawn here; finished tasks are not in the sweep's set.
        if let Err(error) = self.owned.sweep_stale_task_owner_interactions() {
            tracing::warn!(%error, "task owner decision withdrawal failed; interaction admission will retry");
        }
        self.owned.withdraw_stale_agent_interactions();
        // A rejected cold submission withdraws its fresh task. The inbox still
        // owns the work and must retry even when this recipient has no tasks.
        // A delivery submits or steers a turn and projects the whole Room, which
        // grows with the Room: each recipient's runs in its own work, so a Room of
        // many agents never holds this sweep past its cadence.
        for (room, agent) in self
            .owned
            .durable_state_store
            .agent_pending_inbox_recipients()?
        {
            if self.owned.session_store.get_session(&room).is_err() {
                continue;
            }
            self.spawn_task_work(format!("inbox:{room}:{agent}"), move |state| async move {
                let delivered = Box::pin(state.deliver_agent_inbox(&room, &agent)).await;
                let _ = state.owned.session_snapshot(&room);
                delivered
            });
        }
        Ok(())
    }
    /// One task of the sweep: settles its turn, its obligations and its queue. Returns the task it ended as interrupted.
    async fn sweep_task(
        &self,
        task: AgentTaskExecution,
        now: u64,
    ) -> Result<Option<AgentTaskExecution>, DaemonError> {
        self.owned
            .agent_wakes
            .hold_while_task_stall_fault_names(&task.agent_id)
            .await;
        let Ok(session) = self.owned.session_store.get_session(&task.room_id) else {
            return Ok(None);
        };
        self.reconcile_failed_workflow_tasks(&task)?;
        self.publish_finished_task(&task, &session).await?;
        if let Some(check) = ledger::completion::evaluation(&task).filter(|e| {
            task.state == ExecutionState::Working
                && e.result.is_none()
                && e.prompt_id == task.pending_prompt_id.as_deref().unwrap_or(&task.prompt_id)
                && now >= e.deadline_ms
        }) {
            // Stopping the turn asks the worker, which may not answer: the check ends in its
            // own work, and the sweep goes on with the other tasks.
            let (task, prompt) = (task.clone(), check.prompt_id.clone());
            self.spawn_child_task_work(
                format!("goal-check:{}", task.task_id),
                move |state| async move {
                    if let CheckExpiry::Blocked(stopped) =
                        state.expire_goal_check(&task, &prompt, now).await?
                    {
                        state.record_task_transition_notices([*stopped]);
                    }
                    Ok(())
                },
            );
            return Ok(None);
        }
        if task.state == ExecutionState::Cancelled
            && !self
                .owned
                .durable_state_store
                .agent_task_terminal_recorded(&task)?
        {
            // The worker that holds the run may be gone: a cancellation that is not confirmed
            // stays unsettled and is started again by the next sweep, apart from this one.
            let cancelled = task.clone();
            self.spawn_child_task_work(
                format!("cancel:{}", task.task_id),
                move |state| async move {
                    Box::pin(state.cancel_agent_task_resources(&cancelled)).await
                },
            );
        }
        if task.state != ExecutionState::Working {
            // Stop's own cleanup may not have read the held run yet: the stop the worker
            // is owed is stored before the record that names the run goes.
            if task.state == ExecutionState::Cancelled {
                self.owe_held_run_a_stop(&task)?;
            }
            self.owned.background_holds.release(&task.task_id);
        } else if self.owned.is_held_for_background_calls(&task.task_id) {
            if self.owned.held_task_due(&task, now)? {
                Box::pin(self.release_held_task(&task)).await?;
            }
            return Ok(None);
        }
        for obligation in task.obligations.iter().filter(|o| o.status == "open") {
            let Some(source) = obligation.resource_id.as_ref() else {
                continue;
            };
            // Deleting an agent that was never given work loses nothing.
            if obligation.kind == "delegate"
                && obligation.completion_task_id.is_none()
                && self.owned.agent_store.get_agent(source).is_err()
            {
                self.owned
                    .durable_state_store
                    .agent_lifecycle(Operation::ReleaseSpawn {
                        room: task.room_id.clone(),
                        source: source.clone(),
                    })?;
                continue;
            }
            // The bound task is found by its id: a child placed in another Room keeps its task
            // there.
            let child_task = match obligation.completion_task_id.as_deref() {
                Some(id) if obligation.kind == "delegate" => self
                    .owned
                    .durable_state_store
                    .agent_task(id)?
                    .filter(|t| &t.agent_id == source),
                _ => None,
            };
            let terminal_task = child_task
                .as_ref()
                .filter(|t| matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled));
            if let Some(child) = terminal_task {
                if !self.child_end_published(child).await? {
                    continue;
                }
            }
            // The child's recorded terminal is its result: a receipt turn that finished an older
            // wait recorded its own answer there, which the older prompt's history does not hold.
            let recorded = terminal_task
                .map(|t| {
                    self.owned
                        .durable_state_store
                        .agent_task_terminal_outcome(t)
                })
                .transpose()?
                .flatten();
            let outcome = match obligation.kind.as_str() {
                "delegate" => {
                    // Neither a provider failure nor a finished turn settles resources
                    // still owned by the exact child task: Stop must still reach them.
                    match (&child_task, terminal_task) {
                        (_, Some(child)) if self.owned.agent_task_resources_unsettled(child)? => {
                            None
                        }
                        // The exact recorded result wins over the child's liveness: its Room
                        // may end after the child finished and before this sweep.
                        (_, Some(child)) => Some(
                            recorded
                                .as_ref()
                                .map_or(child.state == ExecutionState::Done, |(success, _)| {
                                    *success
                                }),
                        ),
                        _ if !self
                            .owned
                            .agent_store
                            .get_agent(source)
                            .is_ok_and(|agent| !agent.archived()) =>
                        {
                            Some(false)
                        }
                        (Some(_), None) => None,
                        // Row 3053: a live child stopped on a provider error with an open or
                        // resumable reply task is not gone; only an agent in Error with no such
                        // task reports source loss on an unbound delegate obligation.
                        _ if self.owned.agent_store.get_agent(source).is_ok_and(|agent| {
                            agent.state() == crate::agent::AgentState::Error
                                && !self
                                    .owned
                                    .agent_has_open_reply_task(agent.session_id(), source)
                        }) =>
                        {
                            Some(false)
                        }
                        // The child's bound task is gone, so nothing will ever end it: the
                        // delegated work is lost.
                        (None, _) if obligation.completion_task_id.is_some() => Some(false),
                        (None, _) => None,
                    }
                }
                _ if obligation.tracks_workflow_run()
                    && self
                        .owned
                        .workflow_agent_tasks_unsettled(&task.room_id, source)? =>
                {
                    None
                }
                _ if obligation.tracks_workflow_run() => self
                    .owned
                    .agent_workflow_obligation_outcome(&session, source)?,
                super::HANDOFF_OBLIGATION_KIND => self.reconcile_handoff(&session, source).await,
                _ => None,
            };
            if let Some(success) = outcome {
                let public_answer = match recorded {
                    Some((_, Some(answer))) => Some(answer),
                    _ => terminal_task
                        .map(|t| self.owned.public_agent_task_answer(t))
                        .transpose()?
                        .flatten(),
                };
                let workflow_source = if obligation.tracks_workflow_run() {
                    self.owned.agent_workflow_run_of(&session, source)?
                } else {
                    None
                };
                // Row 599: an agent that also follows this run is told its end once, by the
                // run's notification. This receipt waits while a trigger that is on can still
                // admit it, then arrives handled; with none, the receipt itself is the wake.
                // Which of the two wakes the agent is one durable claim, taken by the first.
                if let Some(run) = workflow_source.as_ref() {
                    let in_transit = self
                        .owned
                        .durable_state_store
                        .agent_run_end_notifications_in_transit(
                            &task.room_id,
                            &task.agent_id,
                            run.id(),
                        )?;
                    if session.agent_triggers().iter().any(|trigger| {
                        trigger.enabled()
                            && trigger.agent_id() == task.agent_id
                            && super::agent_trigger_notification::notification_subscription_id(
                                trigger,
                            )
                            .is_some_and(|id| in_transit.iter().any(|s| s == id))
                    }) || !self
                        .owned
                        .durable_state_store
                        .claim_run_end_wake_for_receipt(&task.room_id, &task.agent_id, run.id())?
                    {
                        continue;
                    }
                }
                let public_answer = public_answer.or_else(|| {
                    workflow_source
                        .as_ref()
                        .filter(|run| {
                            matches!(
                                run.status(),
                                crate::session::WorkflowRunStatus::Failed
                                    | crate::session::WorkflowRunStatus::Stopped
                            )
                        })
                        .map(super::agent_workflow_tasks::workflow_failure_answer)
                });
                let gate_answer = if source.starts_with("gate_") {
                    self.owned.durable_state_store.gate_task_entry(session.id(),source)?.map(|(entry,_)|serde_json::json!({"kind":"workflow_entry","entry_id":entry.entry_id,"disposition":entry.disposition,"reason":entry.failure,"workflow_run_id":workflow_source.as_ref().map(|run|run.id()),"workflow_run_status":workflow_source.as_ref().map(|run|run.status())}))
                } else {
                    None
                };
                let public_answer = public_answer.or(gate_answer);
                let occurrence = terminal_task
                    .map(|t| format!("task-terminal-{}", t.task_id))
                    .unwrap_or_else(|| {
                        if let Some(run) = workflow_source.as_ref() {
                            format!(
                                "{}{}-{}",
                                ledger::RUN_END_OCCURRENCE,
                                run.id(),
                                run.completed_at_ms().unwrap_or(0)
                            )
                        } else {
                            if source.starts_with("gate_") {
                                format!("entry-terminal-{source}")
                            } else {
                                format!("source-lost-{source}")
                            }
                        }
                    });
                self.owned
                    .durable_state_store
                    .agent_lifecycle(Operation::SourceOutcome {
                        now: crate::session::unix_epoch_ms(),
                        public_answer,
                        room: task.room_id.clone(),
                        source: obligation.completion_source().unwrap_or(source).into(),
                        occurrence,
                        success,
                    })?;
            }
        }
        // A queue item is not a live executor. Recover the exact eligible
        // head through normal provider/project admission; do not advance
        // a different (possibly blocked) task on this task's authority.
        // A leased agent's provider runs on its worker, where only the
        // leased dispatch starts its queued prompts.
        if task.state == ExecutionState::Working
            && self
                .owned
                .agent_store
                .get_agent(&task.agent_id)
                .is_ok_and(|agent| agent.remote_execution().is_none())
            && self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &task.agent_id)
                .is_none()
            && self
                .owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &task.agent_id)
                .is_some_and(|p| p.id() == task.prompt_id)
            && Box::pin(
                self.advance_project_queued_prompt_after_settlement(&task.room_id, &task.agent_id),
            )
            .await
            .is_some()
        {
            return Ok(None);
        }
        let active = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &task.agent_id)
            .is_some()
            // Local completion clears the queue's active prompt before
            // writing its outcome. The exact active turn spans that gap.
            || (task.wait.is_some()
                && task
                    .provider_run_id
                    .as_deref()
                    .and_then(|run| self.owned.active_turns.get(run))
                    .is_some_and(|turn| {
                        turn.session_id == task.room_id
                            && turn.agent_id == task.agent_id
                            && turn.prompt_id == task.prompt_id
                    }))
            || self.prompt_start_is_prepared(&task.room_id, &task.agent_id)
            // The prompt waits for a provider that is still starting. OpenCode may install what
            // the person's own tools need first, which takes minutes (row 2144). The prompt goes out
            // a moment after the provider is ready, so its time to get there counts from then.
            || self
                .owned
                .provider_store
                .get_run_for_agent(&task.room_id, &task.agent_id)
                .is_some_and(|run| {
                    run.state() == crate::provider::ProviderRunState::Starting
                        || (task.provider_run_id.is_none()
                            && now.saturating_sub(run.ready_at_ms()) < ledger::DELIVERY_TIMEOUT_MS)
                });
        let queued = session
            .queued_prompts_for_agent(&task.agent_id)
            .is_some_and(|q| {
                q.iter().any(|p| {
                    p.id() == task.prompt_id || task.pending_prompt_id.as_deref() == Some(p.id())
                })
            });
        if ledger::lacks_live_executor(&task, now, active, queued)
            && !self
                .owned
                .durable_state_store
                .agent_has_live_wake_admission(&task, crate::session::unix_epoch_ms)?
        {
            // An assessment that already persisted its continuation only
            // lacks the delivery: queue that exact intent, not a re-assessment.
            if task.pending_prompt_id.is_some()
                && ledger::completion::evaluation(&task).is_some_and(|e| e.result.is_some())
            {
                let source = crate::session::PromptQueueItem::new(
                    task.prompt_id.clone(),
                    "kernel-supervisor",
                    &task.agent_id,
                    "",
                    crate::session::PromptStatus::Completed,
                );
                Box::pin(self.finish_agent_task_settlement(Some((task.clone(), true)), &source))
                    .await?;
                return Ok(None);
            }
            // Recover an answer or a completed yield before interrupting the task.
            match self.owned.settle_answered_unsettled_turn(&task) {
                Ok(Some(settlement)) => {
                    crate::logging::warn_with_fields(
                        "runtime.agent_lifecycle",
                        "supervision sweep recovered an unsettled turn with completion evidence",
                        serde_json::json!({"room_id": task.room_id, "agent_id": task.agent_id, "task_id": task.task_id,
                            "prompt_id": task.prompt_id, "provider_run_id": task.provider_run_id}),
                    );
                    let source = crate::session::PromptQueueItem::new(
                        task.prompt_id.clone(),
                        "kernel-supervisor",
                        &task.agent_id,
                        "",
                        crate::session::PromptStatus::Completed,
                    );
                    Box::pin(self.finish_agent_task_settlement(Some(settlement), &source)).await?;
                    return Ok(None);
                }
                Ok(None) => {}
                Err(error) => crate::logging::warn_with_fields(
                    "runtime.agent_lifecycle",
                    "unsettled turn assessment failed; ending the turn as interrupted",
                    serde_json::json!({"task_id": task.task_id, "prompt_id": task.prompt_id,
                        "error": crate::secret_redaction::redact_secrets(&error.to_string())}),
                ),
            }
            let failed_prompt = task.pending_prompt_id.as_deref().unwrap_or(&task.prompt_id);
            if let Some(ended) = ledger::end_failed_prompt_turn(
                &self.owned.durable_state_store,
                &task,
                failed_prompt,
                "Interrupted before it finished. Resume it to continue where it stopped, or cancel it.".into(),
            )? {
                // The sweep found no live executor for a Working turn and no answer to settle it with.
                crate::logging::warn_with_fields(
                    "runtime.agent_lifecycle",
                    "supervision sweep ended a turn with no live executor as interrupted",
                    serde_json::json!({"room_id": ended.room_id, "agent_id": ended.agent_id, "task_id": ended.task_id,
                        "prompt_id": ended.prompt_id, "provider_run_id": ended.provider_run_id,
                        "state": ended.state, "last_progress_at_ms": task.last_progress_at_ms}),
                );
                // A task whose last progress predates this program's start lost its executor to a
                // restart or a hot reload (the in-memory hold for its background calls went with
                // it, and no active prompt was left for recovery to end). Its parent hears that,
                // typed and retryable, not a cancellation nobody asked for.
                // The turn is already ended above; telling its parent is best effort, as in restart
                // recovery. An agent that no longer exists must not abort the whole sweep.
                if task.last_progress_at_ms < self.owned.agent_wakes.started_at_ms {
                    if let Err(error) = self
                        .announce_child_interrupted(
                            &ended.room_id,
                            &ended.agent_id,
                            &ended.prompt_id,
                            UNHELD_TASK_RESTART_REASON,
                        )
                        .await
                    {
                        crate::logging::warn_with_fields(
                            "runtime.agent_lifecycle",
                            "could not tell the parent about a turn the sweep ended as interrupted",
                            serde_json::json!({"room_id": ended.room_id, "agent_id": ended.agent_id,
                                "task_id": ended.task_id, "prompt_id": ended.prompt_id,
                                "error": crate::secret_redaction::redact_secrets(&error.to_string())}),
                        );
                    }
                }
                return Ok(Some(ended));
            }
        }
        Ok(None)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl KernelRuntimeState {
    pub async fn sweep_agent_lifecycle_for_test(&self) -> Result<(), DaemonError> {
        let run = self.lifecycle_sweeps.acquire().await;
        let swept = self.sweep_agent_lifecycle().await;
        if run.finish() {
            self.schedule_agent_lifecycle_sweep();
        }
        swept
    }

    pub async fn wait_for_lifecycle_sweeps_idle(&self) {
        self.lifecycle_sweeps.wait_idle().await;
    }

    pub async fn sweep_agent_lifecycle_at_for_test(&self, now: u64) -> Result<(), DaemonError> {
        let run = self.lifecycle_sweeps.acquire().await;
        let swept = self.sweep_agent_lifecycle_at(now).await;
        self.owned.agent_wakes.sweep_step.leave();
        if run.finish() {
            self.schedule_agent_lifecycle_sweep();
        }
        swept
    }
}

/// Row 1274: a runtime tool called with an earlier turn's origin_prompt_id by an agent whose
/// own turn `current` is running (a provider compaction can drop the turn's ids). The call
/// is still refused; the refusal names the caller's own running turn so it can retry.
pub fn earlier_turn_id_refusal(what: &str, current: &str) -> String {
    format!("{what}. This turn's origin_prompt_id is `{current}`. Retry with origin_prompt_id `{current}`; never reuse ids from an earlier turn.")
}

/// Row 30: why an agent message from a turn that is not its sender's running one was not sent,
/// and how to send it. `current_running_turn` is the sender's running turn, if it has one.
pub fn sender_turn_refusal(current_running_turn: Option<&str>) -> String {
    match current_running_turn {
        Some(current) => format!("stale sender turn. The current turn is `{current}`. Retry send_agent_message with origin_prompt_id set to `{current}`."),
        None => "sender has no running turn. Send the message from a running turn using the origin_prompt_id supplied for that turn.".into(),
    }
}

pub enum SendTargetMode {
    Single(String),
    NamedList(Vec<String>),
    Scope(crate::transport::runtime_tools::SendAgentMessageScope),
}

pub fn parse_send_target_mode(
    args: &crate::transport::runtime_tools::SendAgentMessageArgs,
) -> Result<SendTargetMode, DaemonError> {
    use crate::transport::runtime_tools::SEND_AGENT_MESSAGE_MAX_RECIPIENTS;
    let count = usize::from(args.agent.is_some())
        + usize::from(args.agents.is_some())
        + usize::from(args.scope.is_some());
    if count == 0 {
        return Err(ledger::error(
            "provide one of `agent`, `agents`, or `scope`",
        ));
    }
    if count > 1 {
        return Err(ledger::error(
            "provide only one of `agent`, `agents`, or `scope`",
        ));
    }
    if let Some(agent) = args.agent.as_deref() {
        let trimmed = agent.trim();
        if trimmed.is_empty() {
            return Err(ledger::error(
                "agent must be a unique alias, agent ref, or agent id",
            ));
        }
        return Ok(SendTargetMode::Single(trimmed.to_owned()));
    }
    if let Some(agents) = args.agents.as_ref() {
        if agents.is_empty() {
            return Err(ledger::error("agents must contain at least one recipient"));
        }
        if agents.len() > SEND_AGENT_MESSAGE_MAX_RECIPIENTS {
            return Err(ledger::error(format!(
                "at most {SEND_AGENT_MESSAGE_MAX_RECIPIENTS} recipients per call"
            )));
        }
        return Ok(SendTargetMode::NamedList(agents.clone()));
    }
    let scope = args.scope.expect("target count checked");
    if args.kernel.is_some() {
        return Err(ledger::error("scope is only supported on the local kernel"));
    }
    Ok(SendTargetMode::Scope(scope))
}

pub fn batch_recipient_idempotency_key(base: Option<&str>, discriminator: &str) -> Option<String> {
    let base = base?.trim();
    if base.is_empty() {
        return None;
    }
    let combined = format!("{base}:{discriminator}");
    if combined.len() <= 128 {
        return Some(combined);
    }
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(combined.as_bytes());
    let hex: String = digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(format!("batch:{hex}"))
}

fn classify_batch_recipient_error(error: &DaemonError) -> &'static str {
    if matches!(error, DaemonError::MachineRequest { .. })
        || crate::error::is_agent_deadline_refusal(error)
    {
        return "refused";
    }
    if let DaemonError::LocalTransport { message, .. } = error {
        if message.contains("denied")
            || message.contains("cannot steer")
            || message.contains("unavailable")
            || message.contains("must not be empty")
            || message.contains("different target agent")
            || message.contains("does not exist")
            || message.contains("ambiguous")
        {
            return "refused";
        }
    }
    "failed"
}

pub fn batch_recipient_success(
    target: &crate::agent::AgentInstance,
    raw_target: Option<&str>,
    mut receipt: serde_json::Value,
) -> serde_json::Value {
    if let Some(obj) = receipt.as_object_mut() {
        obj.insert("agent_id".into(), target.id().into());
        obj.insert("agent_ref".into(), target.agent_ref().into());
        obj.insert("alias".into(), serde_json::json!(target.alias()));
        obj.insert("room_id".into(), target.session_id().into());
        if let Some(raw_target) = raw_target {
            obj.insert("target".into(), raw_target.into());
        }
        obj.insert("ok".into(), true.into());
    }
    receipt
}

pub fn batch_recipient_failure(
    target: Option<&crate::agent::AgentInstance>,
    raw_target: Option<&str>,
    error: &DaemonError,
) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "ok": false,
        "status": classify_batch_recipient_error(error),
        "error": error.to_string(),
    });
    if let Some(raw_target) = raw_target {
        entry["target"] = raw_target.into();
    }
    if let Some(target) = target {
        entry["agent_id"] = target.id().into();
        entry["agent_ref"] = target.agent_ref().into();
        entry["alias"] = serde_json::json!(target.alias());
        entry["room_id"] = target.session_id().into();
    }
    if crate::error::is_agent_deadline_refusal(error) {
        entry["code"] = crate::error::AGENT_DEADLINE_REACHED.into();
    }
    entry
}

pub fn batch_message_tool_result(
    scope: Option<crate::transport::runtime_tools::SendAgentMessageScope>,
    urgent: bool,
    reply_requested: bool,
    recipients: Vec<serde_json::Value>,
    delivered_count: usize,
    failed_count: usize,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    let recipient_count = recipients.len();
    let status = if failed_count == 0 {
        "ok"
    } else if delivered_count > 0 {
        "partial"
    } else {
        "failed"
    };
    let mut payload = serde_json::json!({
        "status": status,
        "urgent": urgent,
        "reply_requested": reply_requested,
        "recipient_count": recipient_count,
        "delivered_count": delivered_count,
        "failed_count": failed_count,
        "recipients": recipients,
    });
    if let Some(scope) = scope {
        payload["scope"] = scope.as_str().into();
        if recipient_count == 0 {
            payload["note"] = match scope {
                crate::transport::runtime_tools::SendAgentMessageScope::Descendants => {
                    "no matching descendants to message"
                }
                crate::transport::runtime_tools::SendAgentMessageScope::Room => {
                    "no other active agents in room to message"
                }
            }
            .into();
        }
    }
    let ok = !(delivered_count == 0 && failed_count > 0);
    if !ok {
        payload["error"] = "no recipients accepted the message".into();
    }
    crate::transport::runtime_tools::RuntimeToolResult { ok, payload }
}
