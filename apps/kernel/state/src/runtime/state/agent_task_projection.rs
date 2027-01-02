// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A02: bounded public task answer projection.
use super::*;
use crate::durable_state::agent_lifecycle::answer_excerpt::TurnAnswer;
use crate::durable_state::agent_lifecycle::{self as ledger, AgentTaskExecution, ExecutionState};
/// The task whose live turn an artifact change counts as progress for. A completion check
/// cannot mutate work, so the change it happens to observe is not progress for it (the ledger
/// would refuse the receipt and the refusal would fail the whole output pump).
pub fn artifact_progress_task(
    tasks: Vec<AgentTaskExecution>,
    prompt: &str,
    run: &str,
) -> Option<AgentTaskExecution> {
    tasks.into_iter().find(|t| {
        t.prompt_id == prompt
            && t.provider_run_id.as_deref() == Some(run)
            && t.state == ExecutionState::Working
            && t.pending_prompt_id.is_none()
            && !ledger::goals::is_check(t, prompt)
    })
}
/// A short last message ("Done.") is shown with the messages before it, back to this much text.
const ANSWER_CONTEXT_CHARS: usize = 1_024;

/// How an agent that was told of an answer reads the rest of it, also from another room of the
/// owner. History stays on the answering agent's machine, so a reader on another one asks it.
fn answer_rest(task: &AgentTaskExecution) -> String {
    format!(
        "Read the whole answer with chariox.history.turn (agent_ref: {}, turn_ref: {}); if that agent is on another machine, ask it for the rest with chariox.send_agent_message.",
        task.agent_id, task.prompt_id,
    )
}

/// The answer with what an event may carry of it; `missing_chars` is there when it was cut.
fn answer_value(
    mut answer: serde_json::Value,
    excerpt: ledger::answer_excerpt::AnswerExcerpt,
) -> serde_json::Value {
    answer["excerpt"] = excerpt.text.into();
    if excerpt.missing > 0 {
        answer["missing_chars"] = excerpt.missing.into();
    }
    answer
}

impl KernelRuntimeOwnedState {
    pub fn record_agent_artifact_progress(
        &self,
        room: &str,
        agent: &str,
        prompt: &crate::session::PromptQueueItem,
        run: &str,
    ) -> Result<(), DaemonError> {
        let Some(snapshot) = self
            .completed_git_turn_snapshots
            .resolve(room, agent, Some(prompt.id()))
            .filter(|s| s.before.prompt_id == prompt.id() && s.before.provider_run_id == run)
        else {
            return Ok(());
        };
        if snapshot.before.head_sha == snapshot.after.head_sha
            && snapshot.before.status_fingerprint == snapshot.after.status_fingerprint
            && snapshot.files_unchanged
        {
            return Ok(());
        }
        let Some(task) = artifact_progress_task(
            self.durable_state_store
                .agent_tasks(Some(room), Some(agent))?,
            prompt.id(),
            run,
        ) else {
            return Ok(());
        };
        let receipt = snapshot.artifact_receipt.clone();
        self.durable_state_store.agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::Progress {
                task: task.task_id,
                prompt: prompt.id().into(),
                receipt,
                now: crate::session::unix_epoch_ms(),
            },
        )?;
        Ok(())
    }

    pub fn public_agent_task_answer(
        &self,
        task: &AgentTaskExecution,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        self.public_agent_task_answer_after(task, None)
    }

    /// `failure` is the outcome of the turn that just ended the task, when the
    /// caller settled it.
    pub fn public_agent_task_answer_after(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        self.public_agent_task_answer_within(task, failure, None)
    }

    /// The same answer with the caller's own bound on the excerpt; `None` is an event's.
    pub fn public_agent_task_answer_within(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
        excerpt_chars: Option<usize>,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        if task.state == ExecutionState::Cancelled {
            return self.failed_task_answer(task, failure);
        }
        if task.state != ExecutionState::Done {
            return Ok(None);
        }
        if self.background_answer_target(task)?.is_some() {
            return Ok(None);
        }
        let rest = answer_rest(task);
        let bounded = |answer: &TurnAnswer| match excerpt_chars {
            Some(chars) => {
                ledger::answer_excerpt::bounded_turn_answer(answer, chars, usize::MAX, &rest)
            }
            None => ledger::answer_excerpt::event_turn_answer(answer, &rest),
        };
        if let Some(goal) = &task.goal {
            let answer = serde_json::json!({"goal_id":goal.id,"task_id":task.task_id,"excerpt":goal.final_answer,"evidence":goal.evidence});
            return Ok(Some(match &goal.final_answer {
                Some(text) => answer_value(
                    answer,
                    bounded(&TurnAnswer {
                        before: String::new(),
                        last: text.clone(),
                    }),
                ),
                None => answer,
            }));
        }
        let entries = self
            .operational_history_store
            .load_prompt_turn_history_entries(&task.room_id, &task.agent_id, &task.prompt_id)?
            .into_iter()
            .map(|entry| {
                self.room_secret_observations
                    .protect_transcript_entry(entry)
            })
            .collect::<Vec<_>>();
        let output = final_answer(
            &entries,
            &task.prompt_id,
            task_answer_history_run(task.provider_run_id.as_deref()),
        );
        let answer = answer_value(
            serde_json::json!({"agent_id":task.agent_id,"task_id":task.task_id,"prompt_id":task.prompt_id}),
            bounded(&output),
        );
        let mut answer = self.answer_with_running_background_note(task, Some(answer))?;
        if let Some(answer) = answer.as_mut() {
            crate::secret_redaction::redact_json_secrets(answer);
        }
        Ok(answer)
    }

    /// What a waiter reads when a task ends because its turn failed: the typed
    /// outcome the turn's history carries (so every settlement path reads the
    /// same one), what to do next and, for a leased helper, where it ran. A
    /// task the owner cancelled has no failed turn and no answer.
    fn failed_task_answer(
        &self,
        task: &AgentTaskExecution,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        if failure.is_none_or(|outcome| !outcome.is_error())
            && task.cancelled_on_purpose()
            && self.durable_state_store.agent_task_owes_reply(task)?
        {
            let name = self
                .agent_store
                .get_agent(&task.agent_id)
                .ok()
                .map(|agent| {
                    agent
                        .alias()
                        .map(str::to_owned)
                        .unwrap_or_else(|| agent.agent_ref().to_owned())
                })
                .unwrap_or_else(|| task.agent_id.clone());
            return Ok(Some(
                serde_json::to_value(
                    crate::durable_state::agent_lifecycle::ReplyOutcome::NoAnswer {
                        agent_id: task.agent_id.clone(),
                        reason: format!("{name} was stopped, no answer will come."),
                    },
                )
                .expect("reply outcome is serializable"),
            ));
        }
        // The settlement in hand wins; otherwise the turn's history has it. The
        // history append can trail the settlement by a moment.
        let recorded = if failure.is_some() {
            None
        } else {
            self.operational_history_store
                .load_prompt_settlement_event(&task.room_id, &task.agent_id, &task.prompt_id)?
                .and_then(|settlement| {
                    settlement
                        .metadata
                        .get(crate::history::TURN_OUTCOME_METADATA_KEY)
                        .and_then(|outcome| {
                            serde_json::from_value::<crate::provider::TurnOutcome>(outcome.clone())
                                .ok()
                        })
                })
        };
        let Some(outcome) = failure
            .cloned()
            .or(recorded)
            .filter(crate::provider::TurnOutcome::is_error)
        else {
            return Ok(None);
        };
        let mut answer = serde_json::json!({
            "agent_id": task.agent_id,
            "task_id": task.task_id,
            "prompt_id": task.prompt_id,
            "outcome": outcome,
            "recovery": outcome.notice(),
        });
        if let Some(binding) = self
            .agent_store
            .get_agent(&task.agent_id)
            .ok()
            .and_then(|agent| agent.remote_execution().cloned())
        {
            answer["host"] = self.leased_host_name(&binding).into();
        }
        crate::secret_redaction::redact_json_secrets(&mut answer);
        Ok(Some(answer))
    }

    /// The slice or worker kernel that hosts a leased agent, as users read it.
    pub fn leased_host_name(&self, binding: &crate::agent::RemoteAgentBinding) -> String {
        match self
            .slice_store
            .resolve_by_worker_kernel_ref(&binding.worker_kernel_id)
        {
            Some(slice) => format!("slice `{}`", slice.name),
            None => format!("worker kernel `{}`", binding.worker_kernel_id),
        }
    }

    /// The human-readable name a person knows this remote host by (slice name,
    /// machine alias, OS name, or remembered display name), never a raw kernel
    /// or machine ID.
    pub fn remote_machine_display_name(
        &self,
        binding: &crate::agent::RemoteAgentBinding,
    ) -> Option<String> {
        if let Some(slice) = self
            .slice_store
            .resolve_by_worker_kernel_ref(&binding.worker_kernel_id)
        {
            if let Some(name) = usable_machine_display_name(Some(&slice.name), binding) {
                return Some(name);
            }
        }
        let (machines, kernels) = self.notification_inventory_projection.snapshot();
        if let Some(name) = kernels
            .iter()
            .filter(|kernel| kernel.kernel_id == binding.worker_kernel_id)
            .find_map(|kernel| {
                usable_machine_display_name(kernel.machine_alias.as_deref(), binding)
            })
        {
            return Some(name);
        }
        if !binding.worker_machine_id.is_empty() {
            if let Some(name) = kernels
                .iter()
                .filter(|kernel| kernel.machine_id == binding.worker_machine_id)
                .find_map(|kernel| {
                    usable_machine_display_name(kernel.machine_alias.as_deref(), binding)
                })
            {
                return Some(name);
            }
        }
        if let Some(machine) = machines.iter().find(|machine| {
            (!binding.worker_machine_id.is_empty()
                && machine.machine_id == binding.worker_machine_id)
                || machine
                    .kernels
                    .iter()
                    .any(|kernel| kernel.kernel_id == binding.worker_kernel_id)
        }) {
            for candidate in [
                machine.machine_alias.as_deref(),
                machine.os_machine_name.as_deref(),
                Some(machine.display_name.as_str()),
            ] {
                if let Some(name) = usable_machine_display_name(candidate, binding) {
                    return Some(name);
                }
            }
        }
        let inventory = self.notification_inventory_projection.inventory();
        if !binding.worker_machine_id.is_empty() {
            if let Some(name) = inventory
                .offline_machines
                .iter()
                .filter(|machine| machine.machine_id == binding.worker_machine_id)
                .find_map(|machine| {
                    usable_machine_display_name(Some(&machine.display_name), binding)
                })
            {
                return Some(name);
            }
            if let Some(name) = crate::config::DaemonConfig::machine_registry_entries()
                .into_iter()
                .filter(|entry| entry.machine_id == binding.worker_machine_id)
                .find_map(|entry| {
                    usable_machine_display_name(entry.display_name.as_deref(), binding)
                })
            {
                return Some(name);
            }
        }
        None
    }
}

fn usable_machine_display_name(
    candidate: Option<&str>,
    binding: &crate::agent::RemoteAgentBinding,
) -> Option<String> {
    let name = candidate?.trim();
    if name.is_empty()
        || name.chars().any(char::is_control)
        || name == binding.worker_kernel_id
        || (!binding.worker_machine_id.is_empty() && name == binding.worker_machine_id)
    {
        return None;
    }
    Some(name.to_string())
}

/// Finished tasks a snapshot still carries; a long room must not grow every
/// snapshot by one task per turn.
pub const VISIBLE_FINISHED_TASKS: usize = 32;

pub fn task_status_notice(task: &AgentTaskExecution, name: &str) -> String {
    let state = match task.state {
        ExecutionState::Working => "Working",
        ExecutionState::Waiting => "Waiting",
        ExecutionState::Done => "completed",
        ExecutionState::Blocked => "Needs your help",
        ExecutionState::Cancelled => "Stopped",
    };
    format!("{name}: {state}.")
}

// Leased history entries carry either the worker's run ID or the projected
// `leased:<lease>:<worker run>` one. Resolve both to the worker run ID from the
// task's durable execution binding, so reconciliation does not depend on the
// current lease or active run. This is a history lookup only; the task's
// authority stays projected.
pub fn task_answer_history_run(run: Option<&str>) -> Option<&str> {
    run.map(|run| {
        run.strip_prefix("leased:")
            .and_then(|binding| binding.split_once(':'))
            .filter(|(lease, worker)| !lease.is_empty() && !worker.is_empty())
            .map_or(run, |(_, worker)| worker)
    })
}

/// Assessment control is bound by the worker to the exact home check. A later
/// history boundary can contain delayed work bytes or an earlier check's reply.
pub fn leased_assessment_reply(
    entries: &[crate::history::SessionHistoryEntry],
    prompt: &str,
    run: &str,
) -> String {
    let key = format!("completion-assessment:home:{prompt}");
    entries
        .iter()
        .filter(|entry| {
            entry.kind == crate::history::SessionHistoryEntryKind::ProviderOutput
                && entry.merge_key.as_deref() == Some(key.as_str())
                && task_answer_history_run(entry.provider_run_id.as_deref()) == Some(run)
        })
        .map(|entry| entry.text.as_str())
        .collect()
}

pub fn answer_tail(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.into();
    }
    let tail = text.chars().skip(count - limit + 1).collect::<String>();
    format!("…{tail}")
}

// The single correction for a turn that ended without a valid wait or answer.
// Only unresolved obligations are actionable, each with the step that settles
// it: a completion that already arrived is acknowledged, a running source is
// waited on, a failure is handled. With none left, the agent just answers.
pub fn task_correction_text(task: &AgentTaskExecution) -> String {
    let with = |status: &str| {
        task.obligations
            .iter()
            .filter(|o| o.status == status && o.requires_resolution())
            .collect::<Vec<_>>()
    };
    let (settling, running, failed) = (with("settling"), with("open"), with("failed"));
    if settling.is_empty() && running.is_empty() && failed.is_empty() {
        return "Every tracked obligation is already resolved. Reply now with the final answer to the original request. No chariox.events call is needed.".into();
    }
    let mut text = String::from("The prior answer is progress, not completion.");
    if !settling.is_empty() {
        text.push_str(&format!(" Completion has already arrived for these obligations: {}. Read chariox.events.inbox and call chariox.events.ack with handled:true for each completion receipt you have reviewed; that settles them.", serde_json::to_string(&settling).unwrap_or_default()));
    }
    if !running.is_empty() {
        text.push_str(&format!(" These are still running: {}. Finish or cancel them, or call chariox.events.yield with their registration_ids (chariox.events.subscriptions lists them) (an agent with a /goal adds a future deadline_ms). A child reply, provider Idle or assistant-message-completed does not close these obligations: the child may still be confirming its result. While those registrations are live, yield on them instead of answering. Their completion wakes you: it arrives as a child_finished or source_completed event, so do not poll. After the registered source_completed receipt arrives, review its public result in chariox.events.inbox and call chariox.events.ack with handled:true; only then report the final answer.", serde_json::to_string(&running).unwrap_or_default()));
    }
    if !failed.is_empty() {
        text.push_str(&format!(" These failed: {}. Handle the failure, or call chariox.events.blocked with the exact owner action.", serde_json::to_string(&failed).unwrap_or_default()));
    }
    text.push_str(" If everything has resolved by now, reply with the final answer instead. One correction is allowed.");
    text
}

// Steering belongs to the current turn; an independent prompt closes its answer boundary.
pub fn task_public_outputs<'a>(
    entries: &'a [crate::history::SessionHistoryEntry],
    prompt: &str,
    run: Option<&str>,
) -> Vec<&'a str> {
    task_public_output_entries(entries, prompt, run)
        .into_iter()
        .map(|entry| entry.text.as_str())
        .collect()
}

/// The history of `prompt`'s turns, boundaries excluded: from its own boundary (or, for a prompt
/// steered into another turn, from where it was steered in), and from each boundary where a
/// provider's own turn resumed it, up to the next prompt's boundary. Steering stays inside the
/// turn it steered. Empty when the prompt has no boundary.
pub fn prompt_turn_entries<'a>(
    entries: &'a [crate::history::SessionHistoryEntry],
    prompt: &str,
) -> Vec<&'a crate::history::SessionHistoryEntry> {
    use crate::history::SessionHistoryEntryKind as Kind;
    let own = format!("prompt:{prompt}");
    let steered = crate::history::steering_prompt_merge_key(prompt);
    let resumed = crate::history::resumed_prompt_merge_key(prompt);
    let mut started = false;
    let mut start_is_external = false;
    let mut inside = false;
    let mut after_external_prompt = false;
    let mut turn = Vec::new();
    for entry in entries {
        if entry.kind == Kind::UserPrompt {
            if entry.is_external_recovery_envelope() {
                continue;
            }
            let key = entry.merge_key.as_deref();
            if key == Some(own.as_str())
                || key == Some(steered.as_str())
                || (started && key == Some(resumed.as_str()))
            {
                if !started {
                    start_is_external = entry.is_external_provider_observed();
                }
                started = true;
                inside = true;
                after_external_prompt = false;
                continue;
            }
            if !key.is_some_and(|key| {
                key.starts_with(crate::history::STEERING_PROMPT_MERGE_KEY_PREFIX)
            }) {
                if !start_is_external && entry.is_external_provider_observed() {
                    // Row 2855: an externally-observed user prompt echo imported mid-turn cannot
                    // close a managed turn's own managed output, while still blocking any later
                    // externally-observed native-TUI output from leaking into the managed turn.
                    after_external_prompt = true;
                    continue;
                }
                inside = false;
                after_external_prompt = false;
                continue;
            }
        }
        if inside && !(after_external_prompt && entry.is_external_provider_observed()) {
            turn.push(entry);
        }
    }
    turn
}

pub fn task_public_output_entries<'a>(
    entries: &'a [crate::history::SessionHistoryEntry],
    prompt: &str,
    run: Option<&str>,
) -> Vec<&'a crate::history::SessionHistoryEntry> {
    use crate::history::SessionHistoryEntryKind as Kind;
    // MP-08 / MP-09 / MP-10 / MP-11 A12: an official-provider history
    // import can replay a previous item under the current reused run. Prefer
    // its managed stream receipt, wherever its original prompt boundary was.
    // Keep genuine native-TUI imports whose item has no managed counterpart.
    let managed_items = entries
        .iter()
        .filter(|e| e.kind == Kind::ProviderOutput && !e.is_external_provider_observed())
        .filter_map(|e| e.merge_key.as_deref())
        .collect::<std::collections::HashSet<_>>();
    prompt_turn_entries(entries, prompt)
        .into_iter()
        .filter(|e| {
            e.kind == Kind::ProviderOutput
                && run.is_some()
                && task_answer_history_run(e.provider_run_id.as_deref())
                    == task_answer_history_run(run)
        })
        .filter(|e| {
            !e.is_external_provider_observed()
                || e.merge_key
                    .as_deref()
                    .and_then(crate::history::parse_external_provider_observed_id)
                    .is_none_or(|id| !managed_items.contains(id.provider_turn_id.as_str()))
        })
        .collect()
}

/// A single closing answer (possibly streamed) is expected after sending
/// the result. A separate message, reasoning or another tool means the
/// sender kept working. The send's own provider receipt can arrive late.
pub(super) fn worked_after_message(
    entries: &[crate::history::SessionHistoryEntry],
    prompt: &str,
    run: &str,
    arrived: u64,
) -> bool {
    use crate::history::SessionHistoryEntryKind as Kind;
    let run = task_answer_history_run(Some(run));
    let mut answer = None;
    for entry in task_public_output_entries(entries, prompt, run) {
        if entry.timestamp_ms > arrived && !entry.text.trim().is_empty() {
            let key = entry.merge_key.as_deref();
            if answer.replace(key).is_some_and(|previous| previous != key) {
                return true;
            }
        }
    }
    prompt_turn_entries(entries, prompt)
        .into_iter()
        .any(|entry| {
            if entry.timestamp_ms <= arrived
                || task_answer_history_run(entry.provider_run_id.as_deref()) != run
            {
                return false;
            }
            match entry.kind {
                Kind::ProviderReasoning => !entry.text.trim().is_empty(),
                Kind::ProviderTool => {
                    let Ok(tool) = serde_json::from_str::<serde_json::Value>(&entry.text) else {
                        return true;
                    };
                    let name = ["tool", "name", "tool_name", "title"]
                        .into_iter()
                        .find_map(|field| tool[field].as_str());
                    !matches!(
                        name,
                        Some(
                            "chariox.send_agent_message"
                                | "chariox_send_agent_message"
                                | "mcp__chariox__chariox_send_agent_message"
                                | "send_agent_message"
                        )
                    )
                }
                _ => false,
            }
        })
}

/// The answer a turn ended with: its last message, not what the agent said between its tool calls.
/// Behind a short last message the ones before it belong to the answer too.
pub fn final_answer(
    entries: &[crate::history::SessionHistoryEntry],
    prompt: &str,
    run: Option<&str>,
) -> TurnAnswer {
    use crate::history::SessionHistoryEntryKind as Kind;
    let mut outputs = task_public_output_entries(entries, prompt, run)
        .into_iter()
        .peekable();
    let mut messages: Vec<(Option<&str>, String)> = Vec::new();
    // Deltas of one message share its id. Without ids a tool call separates two messages.
    let mut tool_between = false;
    for entry in prompt_turn_entries(entries, prompt) {
        if outputs
            .next_if(|output| std::ptr::eq(*output, entry))
            .is_none()
        {
            tool_between |= entry.kind == Kind::ProviderTool;
            continue;
        }
        let key = entry.merge_key.as_deref();
        match messages.last_mut() {
            Some((last, text)) if *last == key && (key.is_some() || !tool_between) => {
                text.push_str(&entry.text);
            }
            _ => messages.push((key, entry.text.clone())),
        }
        tool_between = false;
    }
    let mut shown = Vec::new();
    let mut chars = 0;
    for (_, text) in messages.iter().rev() {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        shown.push(text);
        chars += text.chars().count();
        if chars >= ANSWER_CONTEXT_CHARS {
            break;
        }
    }
    let last = shown.first().copied().unwrap_or_default().to_owned();
    let before: Vec<&str> = shown.into_iter().skip(1).rev().collect();
    TurnAnswer {
        before: before.join("\n\n"),
        last,
    }
}

/// The same bounded message projection is used for current and prior goal work.
pub struct PublicTaskAnswer {
    pub messages: Vec<String>,
    pub shown_chars: usize,
    pub total_chars: usize,
}

pub fn task_public_answer(
    entries: &[crate::history::SessionHistoryEntry],
    prompt: &str,
    run: Option<&str>,
    limit: usize,
) -> PublicTaskAnswer {
    let output = task_public_output_entries(entries, prompt, task_answer_history_run(run));
    let total_chars = output.iter().map(|e| e.text.chars().count()).sum();
    let mut remaining = limit;
    let mut messages: Vec<(Option<&str>, String)> = Vec::new();
    // IDs distinguish commentary from a later answer. Without an ID, keep
    // adjacent deltas together instead of inventing message boundaries.
    for entry in output.into_iter().rev() {
        if remaining == 0 {
            break;
        }
        let count = entry.text.chars().count();
        let shown = count.min(remaining);
        if shown == 0 {
            continue;
        }
        let tail = entry.text.chars().skip(count - shown).collect::<String>();
        let key = entry.merge_key.as_deref();
        match messages.last_mut() {
            Some((last_key, text)) if *last_key == key => text.insert_str(0, &tail),
            _ => messages.push((key, tail)),
        }
        remaining -= shown;
    }
    PublicTaskAnswer {
        messages: messages.into_iter().rev().map(|(_, text)| text).collect(),
        shown_chars: limit - remaining,
        total_chars,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn correction_task(statuses: &[&str]) -> AgentTaskExecution {
        let obligations = statuses
            .iter()
            .enumerate()
            .map(|(i, status)| serde_json::json!({"id":format!("ob-{i}"),"kind":"delegate","resource_id":format!("agent-{i}"),"status":status,"dispatch_state":"accepted"}))
            .collect::<Vec<_>>();
        serde_json::from_value(serde_json::json!({"task_id":"t","room_id":"r","agent_id":"a","prompt_id":"t","provider_run_id":"run","revision":1,"state":"working","reason":"","obligations":obligations,"wait":null,"last_progress_at_ms":1,"correction_used":true,"pending_prompt_id":"task-correction-t"})).unwrap()
    }
    #[test]
    fn r16_task_notice_uses_the_agent_name_without_protocol_details() {
        let mut task = correction_task(&["open"]);
        task.reason = "Evaluating original goal objective".into();
        assert_eq!(
            task_status_notice(&task, "Researcher"),
            "Researcher: Working."
        );
        task.state = ExecutionState::Done;
        assert_eq!(
            task_status_notice(&task, "Researcher"),
            "Researcher: completed."
        );
    }
    #[test]
    fn task_correction_text_cases() {
        {
            eprintln!("case: correction_with_no_open_obligation_asks_only_for_the_final_answer");
            let text = task_correction_text(&correction_task(&["satisfied", "cancelled"]));
            assert!(text.contains("final"), "{text}");
            assert!(
                !text.contains("yield") && !text.contains("blocked") && !text.contains("ob-0"),
                "{text}"
            );
            // MP-08 / MP-10 / MP-11: a real parent was blocked with a reply obligation
            // stuck settling after its child answered; the correction must name the ack.
        }
        {
            eprintln!("case: correction_tells_a_settling_obligation_to_acknowledge_its_receipt");
            let text = task_correction_text(&correction_task(&["satisfied", "settling"]));
            assert!(text.contains("ob-1") && !text.contains("ob-0"), "{text}");
            assert!(
                text.contains("chariox.events.inbox") && text.contains("chariox.events.ack"),
                "{text}"
            );
            assert!(!text.contains("chariox.events.yield"), "{text}");
            // MP-08 / MP-10 / MP-11: live Codex read the reply while the child
            // was still confirming completion, then ended its sole correction early.
        }
        {
            eprintln!("case: r16_running_source_correction_covers_the_later_completion_receipt");
            let text = task_correction_text(&correction_task(&["open"]));
            assert!(text.contains("provider Idle") && text.contains("registrations are live"));
            assert!(text.contains("source_completed") && text.contains("chariox.events.inbox"));
            assert!(text.contains("chariox.events.ack with handled:true"));
        }
        {
            eprintln!(
                "case: correction_lists_only_unresolved_obligations_and_names_the_wait_route"
            );
            let text = task_correction_text(&correction_task(&["satisfied", "open"]));
            assert!(text.contains("ob-1") && !text.contains("ob-0"), "{text}");
            assert!(
                text.contains("chariox.events.yield") && text.contains("registration"),
                "{text}"
            );
        }
    }
    #[test]
    fn a02_public_answer_survives_steering_without_borrowing_later_tasks() {
        let entry = |kind: &str, key: Option<&str>, run: Option<&str>, text: &str| {
            serde_json::from_value(serde_json::json!({"session_id":"room", "kind":kind,
                "merge_key":key,"provider_run_id":run,"text":text,"timestamp_ms":1}))
            .unwrap()
        };
        let entries = vec![
            entry("user_prompt", Some("prompt:current"), None, "task"),
            entry(
                "provider_output",
                None,
                Some("run"),
                "answer before steering",
            ),
            entry(
                "user_prompt",
                Some("steering-prompt:urgent"),
                None,
                "urgent",
            ),
            entry(
                "provider_output",
                None,
                Some("foreign-run"),
                "foreign answer",
            ),
            entry("user_prompt", Some("prompt:later"), None, "later task"),
            entry("provider_output", None, Some("run"), "later answer"),
        ];
        assert_eq!(
            task_public_outputs(&entries, "current", Some("run")),
            vec!["answer before steering"]
        );
        assert!(task_public_outputs(&entries, "absent", Some("run")).is_empty());
        assert!(task_public_outputs(&entries, "current", None).is_empty());
    }
    // MP-08 / MP-09 / MP-10 / MP-11 A12-S02: live d4 check contamination.
    #[test]
    fn a12_native_check_excludes_imported_replay_but_keeps_native_tui_answers() {
        let entry = |kind: &str, key: &str, text: &str, observed: bool| {
            serde_json::from_value(serde_json::json!({
                "session_id":"room", "kind":kind, "merge_key":key,
                "provider_run_id":"provider-run-2", "text":text,"timestamp_ms":1,
                "source":if observed {Some("external_provider_observed")} else {None},
            }))
            .unwrap()
        };
        let entries = vec![
            entry("user_prompt", "prompt:old", "original work", false),
            entry("provider_output", "msg_old", "preceding answer", false),
            entry("user_prompt", "prompt:check", "native assessment", false),
            entry(
                "provider_output",
                "external:codex:thread:msg_old",
                "preceding answer",
                true,
            ),
            entry(
                "provider_output",
                "msg_check",
                r#"{"status":"achieved"}"#,
                false,
            ),
            entry(
                "provider_output",
                "external:codex:thread:msg_check",
                r#"{"status":"achieved"}"#,
                true,
            ),
            entry(
                "user_prompt",
                "prompt:native",
                "real native TUI prompt",
                true,
            ),
            entry(
                "provider_output",
                "external:codex:thread:msg_native",
                "native answer",
                true,
            ),
        ];
        assert_eq!(
            task_public_outputs(&entries, "check", Some("provider-run-2")).concat(),
            r#"{"status":"achieved"}"#
        );
        assert_eq!(
            task_public_outputs(&entries, "native", Some("provider-run-2")),
            vec!["native answer"]
        );
    }

    // MP-08/MP-10/MP-11 R947: persisted completion/sweep lookup uses the
    // task's old worker run even after another lease or turn becomes current.
    #[test]
    fn a10_public_answer_resolves_durable_worker_run_without_live_binding() {
        assert_eq!(
            task_answer_history_run(Some("leased:old-lease:old-run")),
            Some("old-run")
        );
        assert_eq!(
            task_answer_history_run(Some("leased:old-lease:worker:run")),
            Some("worker:run")
        );
        for run in ["local-run", "leased:", "leased::worker", "leased:lease:"] {
            assert_eq!(task_answer_history_run(Some(run)), Some(run));
        }
        assert_eq!(task_answer_history_run(None), None);
        let entry = |kind: &str, key: Option<&str>, run: Option<&str>, text: &str| {
            serde_json::from_value(serde_json::json!({"session_id":"room", "kind":kind,
                "merge_key":key,"provider_run_id":run,"text":text,"timestamp_ms":1}))
            .unwrap()
        };
        let entries = vec![
            entry("user_prompt", Some("prompt:completed"), None, "task"),
            entry(
                "provider_output",
                None,
                Some("old-run"),
                "verified worker answer",
            ),
            entry(
                "provider_output",
                None,
                Some("current-run"),
                "foreign answer",
            ),
            entry("user_prompt", Some("prompt:later"), None, "later task"),
            entry("provider_output", None, Some("old-run"), "later answer"),
        ];
        assert_eq!(
            task_public_outputs(
                &entries,
                "completed",
                task_answer_history_run(Some("leased:old-lease:old-run"))
            ),
            vec!["verified worker answer"]
        );
    }

    // A leased turn's home history may carry the projected run id the task binds; the answer
    // must be found under it too, or every leased turn ends Blocked "Repeated invalid turn end".
    #[test]
    fn leased_answer_is_found_under_the_projected_run_id() {
        let projected = "leased:old-lease:old-run";
        let entry = |kind: &str, key: Option<&str>, run: Option<&str>, text: &str| {
            serde_json::from_value(serde_json::json!({"session_id":"room", "kind":kind,
                "merge_key":key,"provider_run_id":run,"text":text,"timestamp_ms":1}))
            .unwrap()
        };
        let entries = vec![
            entry("user_prompt", Some("prompt:completed"), None, "task"),
            entry("provider_output", None, Some(projected), "projected answer"),
            entry("provider_output", None, Some("old-run"), "worker answer"),
            entry(
                "provider_output",
                None,
                Some("leased:other:other-run"),
                "foreign",
            ),
        ];
        for bound in [projected, "old-run"] {
            assert_eq!(
                task_public_outputs(&entries, "completed", Some(bound)),
                vec!["projected answer", "worker answer"]
            );
        }
    }

    #[test]
    fn a02_public_answer_keeps_streamed_conclusion() {
        let streamed = ["I", "’ll", " check.", " Done: all tools exist."].concat();
        assert_eq!(
            answer_tail(&streamed, 64),
            "I’ll check. Done: all tools exist."
        );
        let tail = answer_tail(&streamed, 12);
        assert_eq!(tail, "…ools exist.");
        assert_eq!(tail.chars().count(), 12);
    }

    fn said(kind: &str, key: Option<&str>, text: &str) -> crate::history::SessionHistoryEntry {
        serde_json::from_value(
            serde_json::json!({"session_id":"room","kind":kind,"merge_key":key,
            "provider_run_id":"run","text":text,"timestamp_ms":1}),
        )
        .unwrap()
    }

    #[test]
    fn only_a_closing_answer_can_follow_an_urgent_result() {
        let prompt = said("user_prompt", Some("prompt:p"), "task");
        let answer = said("provider_output", Some("last"), "done");
        for (middle, continued) in [
            (said("provider_output", Some("last"), "All "), false),
            (said("provider_output", Some("status"), "Checking"), true),
            (said("provider_reasoning", None, "One more step"), true),
            (said("provider_tool", None, r#"{"name":"read"}"#), true),
            (
                said(
                    "provider_tool",
                    None,
                    r#"{"name":"chariox.send_agent_message"}"#,
                ),
                false,
            ),
        ] {
            let entries = [prompt.clone(), middle, answer.clone()];
            assert_eq!(worked_after_message(&entries, "p", "run", 0), continued);
            assert!(!worked_after_message(&entries, "p", "run", 1));
            assert!(!worked_after_message(&entries, "p", "other", 0));
        }
    }

    #[test]
    fn row2044_the_answer_is_the_last_message_and_not_the_remarks_before_it() {
        let answer = format!("The number is 4711. {}", "word ".repeat(400));
        for keys in [[Some("m1"), Some("m2")], [None, None]] {
            let half = answer.len() / 2;
            let entries = vec![
                said("user_prompt", Some("prompt:p"), "task"),
                said("provider_output", keys[0], "I look into the file first."),
                said("provider_tool", Some("tool"), "{}"),
                said("provider_output", keys[1], &answer[..half]),
                said("provider_output", keys[1], &answer[half..]),
            ];
            assert_eq!(
                final_answer(&entries, "p", Some("run")),
                TurnAnswer {
                    before: String::new(),
                    last: answer.trim().to_owned()
                }
            );
        }
    }

    #[test]
    fn row2044_a_short_last_message_brings_the_answer_before_it() {
        let answer = format!("The number is 4711. {}", "word ".repeat(400));
        let entries = vec![
            said("user_prompt", Some("prompt:p"), "task"),
            said("provider_output", Some("m1"), "An early remark."),
            said("provider_tool", Some("tool"), "{}"),
            said("provider_output", Some("m2"), &answer),
            said("provider_tool", Some("ack"), "{}"),
            said("provider_output", Some("m3"), "Done."),
        ];
        assert_eq!(
            final_answer(&entries, "p", Some("run")),
            TurnAnswer {
                before: answer.trim().to_owned(),
                last: "Done.".into()
            }
        );
    }

    #[test]
    fn row2855_mid_turn_external_observed_prompt_keeps_managed_answer_and_excludes_native_reply() {
        let entry = |kind: &str, key: &str, text: &str, observed: bool| {
            serde_json::from_value(serde_json::json!({
                "session_id": "room",
                "kind": kind,
                "merge_key": key,
                "provider_run_id": "run-1",
                "text": text,
                "timestamp_ms": 1,
                "source": if observed { Some("external_provider_observed") } else { None },
            }))
            .unwrap()
        };
        let entries = vec![
            entry("user_prompt", "prompt:825445", "managed task", false),
            entry(
                "user_prompt",
                "steering-prompt:825446",
                "urgent steer",
                false,
            ),
            entry(
                "user_prompt",
                "external:antigravity:conv-1:step-2158",
                "spurious imported echo of handoff or steer",
                true,
            ),
            entry(
                "provider_output",
                "antigravity:run-1:msg-1",
                "Full managed answer stored before finish notice.",
                false,
            ),
            entry(
                "provider_output",
                "external:antigravity:conv-1:step-2160",
                "Native TUI reply that must not leak into managed turn.",
                true,
            ),
            entry("user_prompt", "prompt:next", "later managed task", false),
            entry("provider_output", "antigravity:run-1:msg-2", "later", false),
        ];
        assert_eq!(
            final_answer(&entries, "825445", Some("run-1")),
            TurnAnswer {
                before: String::new(),
                last: "Full managed answer stored before finish notice.".into(),
            }
        );
    }

    #[test]
    fn row2156_usable_machine_display_name_rejects_raw_ids_and_control_chars() {
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "kernel-81d9412d7ed0ce49".into(),
            worker_machine_id: "machine-studio-1".into(),
            execution_lease_id: "lease-1".into(),
            leased_agent_id: "leased-1".into(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: None,
            worker_worktree_id: None,
        };
        assert_eq!(
            usable_machine_display_name(Some("  Studio Mac  "), &binding).as_deref(),
            Some("Studio Mac")
        );
        assert_eq!(usable_machine_display_name(None, &binding), None);
        assert_eq!(usable_machine_display_name(Some("   "), &binding), None);
        assert_eq!(
            usable_machine_display_name(Some("kernel-81d9412d7ed0ce49"), &binding),
            None
        );
        assert_eq!(
            usable_machine_display_name(Some("machine-studio-1"), &binding),
            None
        );
        assert_eq!(
            usable_machine_display_name(Some("Studio\nMac"), &binding),
            None
        );
    }
}
